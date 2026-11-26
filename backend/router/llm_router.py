"""Routeur IA hybride Local (Ollama) / Cloud (LiteLLM) avec garde-fou de confidentialité.

Invariant de sécurité : une requête SENSITIVE n'atteint JAMAIS un modèle cloud en clair
sans `cloud_mode="raw"` explicite (obtenu après feu vert humain). La sensibilité vaut
SENSITIVE par défaut (fail-closed) : l'appelant doit déclarer STANDARD explicitement.
"""
from __future__ import annotations

import ipaddress
import json
import logging
import re
from dataclasses import dataclass, field
from enum import StrEnum
from typing import Any, Literal, TypeVar
from urllib.parse import urlparse

import httpx
import litellm
from pydantic import BaseModel

from config import Settings
from domain import Sensitivity
from router.anonymizer import Anonymizer

log = logging.getLogger("akastan.router")
audit = logging.getLogger("akastan.audit")

T = TypeVar("T", bound=BaseModel)
CloudMode = Literal["raw", "anonymize"]
_THINK = re.compile(r"<think>.*?</think>", re.S)


class Tier(StrEnum):
    LOCAL = "local"
    CLOUD = "cloud"
    AUTO = "auto"


class PrivacyBlocked(Exception):
    """Envoi cloud refusé : données SENSITIVE sans consentement."""

    def __init__(self, purpose: str):
        super().__init__(
            f"Envoi bloqué : '{purpose}' contient des données SENSITIVE destinées à un modèle cloud "
            "sans anonymisation. Feu vert requis (raw) ou passage par le filtre local (anonymize)."
        )
        self.purpose = purpose


@dataclass
class LLMResult:
    content: str
    model: str
    tier: Tier
    anonymized: bool = False
    tool_calls: list[dict[str, Any]] = field(default_factory=list)
    raw_message: dict[str, Any] | None = None
    note: str = ""


class _Entities(BaseModel):
    class Entity(BaseModel):
        text: str
        type: Literal["PERSON", "ORG", "ADDRESS"]
    entities: list[Entity]


def is_local_endpoint(model: str, api_base: str | None) -> bool:
    if not (model.startswith("ollama") or model.startswith("hosted_vllm") or model.startswith("openai/")):
        return False
    host = urlparse(api_base or "").hostname or ""
    try:
        ip = ipaddress.ip_address(host)
        return ip.is_private or ip.is_loopback
    except ValueError:
        return host in {"localhost", "ollama", "vllm", "host.docker.internal"} or host.endswith(".local")


class LLMRouter:
    AUTO_CLOUD_CHARS = 12_000  # au-delà, AUTO préfère le cloud (si les données le permettent)

    def __init__(self, settings: Settings):
        self.s = settings
        if not is_local_endpoint(settings.local_model, settings.local_api_base):
            raise ValueError("local_model doit pointer vers un endpoint local (Ollama/vLLM)")
        if not is_local_endpoint(settings.vigile_model, settings.local_api_base):
            raise ValueError("vigile_model doit pointer vers un endpoint local (Ollama/vLLM)")
        self.anonymizer = Anonymizer(ner=self._local_ner)

    # ------------------------------------------------------------------ API
    async def complete(
        self,
        messages: list[dict[str, Any]],
        *,
        purpose: str,
        sensitivity: Sensitivity = Sensitivity.SENSITIVE,
        tier: Tier = Tier.LOCAL,
        cloud_mode: CloudMode | None = None,
        tools: list[dict] | None = None,
        model: str | None = None,
        json_schema: dict | None = None,
    ) -> LLMResult:
        tier, note = self._resolve_tier(tier, messages, sensitivity, cloud_mode)

        if tier == Tier.LOCAL:
            return await self._call(model or self.s.local_model, messages, Tier.LOCAL, tools, json_schema)

        mode = cloud_mode
        if sensitivity == Sensitivity.SENSITIVE and mode is None:
            if self.s.sensitive_cloud_policy == "anonymize":
                mode = "anonymize"
            else:
                audit.warning("BLOCKED cloud purpose=%s", purpose)
                raise PrivacyBlocked(purpose)

        if sensitivity == Sensitivity.SENSITIVE and mode == "anonymize":
            msgs, mapping = await self._anonymize_messages(messages)
            audit.info("CLOUD anonymized purpose=%s tokens=%d", purpose, len(mapping))
            res = await self._call(self.s.cloud_model, msgs, Tier.CLOUD, tools, json_schema)
            res.content = Anonymizer.restore(res.content, mapping)
            for tc in res.tool_calls:
                tc["function"]["arguments"] = Anonymizer.restore(tc["function"]["arguments"], mapping)
            res.anonymized = True
            return res

        audit.info("CLOUD %s purpose=%s sensitivity=%s", "RAW-CONSENTED" if mode == "raw" else "clear",
                   purpose, sensitivity)
        res = await self._call(self.s.cloud_model, messages, Tier.CLOUD, tools, json_schema)
        res.note = note
        return res

    async def structured(self, messages: list[dict], schema: type[T], *, purpose: str,
                         model: str | None = None) -> T:
        """Sortie structurée validée par Pydantic — exclusivement locale (Vigile, NER, pré-tri)."""
        res = await self.complete(messages, purpose=purpose, tier=Tier.LOCAL, model=model,
                                  json_schema=schema.model_json_schema())
        return schema.model_validate_json(_extract_json(res.content))

    # ------------------------------------------------------------ internals
    def _resolve_tier(self, tier: Tier, messages: list[dict], sensitivity: Sensitivity,
                      cloud_mode: CloudMode | None) -> tuple[Tier, str]:
        if tier != Tier.AUTO:
            return tier, ""
        size = sum(len(str(m.get("content") or "")) for m in messages)
        if size < self.AUTO_CLOUD_CHARS:
            return Tier.LOCAL, ""
        if sensitivity == Sensitivity.SENSITIVE and cloud_mode is None:
            # AUTO ne déclenche jamais de blocage : il reste local et le signale.
            return Tier.LOCAL, "Traité en local : données sensibles sans consentement cloud."
        return Tier.CLOUD, ""

    async def _call(self, model: str, messages: list[dict], tier: Tier, tools: list[dict] | None,
                    json_schema: dict | None) -> LLMResult:
        kwargs: dict[str, Any] = {"model": model, "messages": messages, "timeout": self.s.llm_timeout_s}
        if tier == Tier.LOCAL:
            kwargs["api_base"] = self.s.local_api_base
        elif self.s.cloud_api_base:
            kwargs["api_base"] = self.s.cloud_api_base
        if tools:
            kwargs["tools"] = tools
        if json_schema:
            kwargs["response_format"] = {"type": "json_schema",
                                         "json_schema": {"name": "output", "schema": json_schema}}
        if tier == Tier.LOCAL and model.startswith("ollama"):
            return await self._ollama(model, messages, tools, json_schema)
        resp = await litellm.acompletion(**kwargs)
        msg = resp.choices[0].message
        tool_calls = [
            {"id": tc.id, "type": "function",
             "function": {"name": tc.function.name, "arguments": tc.function.arguments or "{}"}}
            for tc in (msg.tool_calls or [])
        ]
        content = _THINK.sub("", msg.content or "").strip()
        return LLMResult(content=content, model=model, tier=tier, tool_calls=tool_calls,
                         raw_message={"role": "assistant", "content": msg.content or "",
                                      **({"tool_calls": tool_calls} if tool_calls else {})})

    async def _ollama(self, model: str, messages: list[dict], tools: list[dict] | None,
                      json_schema: dict | None) -> LLMResult:
        """API native d'Ollama : seule à transmettre `think` (LiteLLM l'ignore) et à contraindre le JSON au schéma."""
        name = model.split("/", 1)[1]
        body: dict[str, Any] = {"model": name, "stream": False, "messages": [_to_ollama(m) for m in messages],
                                "think": self.s.local_think and json_schema is None,
                                "options": {"temperature": 0.2 if json_schema else 0.6}}
        if tools:
            body["tools"] = tools
        if json_schema:
            body["format"] = json_schema
        async with httpx.AsyncClient(base_url=self.s.local_api_base, timeout=self.s.llm_timeout_s) as http:
            r = await http.post("/api/chat", json=body)
            r.raise_for_status()
        msg = r.json()["message"]
        tool_calls = [
            {"id": f"call_{i}", "type": "function",
             "function": {"name": tc["function"]["name"],
                          "arguments": json.dumps(tc["function"].get("arguments") or {}, ensure_ascii=False)}}
            for i, tc in enumerate(msg.get("tool_calls") or [])
        ]
        content = _THINK.sub("", msg.get("content") or "").strip()
        return LLMResult(content=content, model=model, tier=Tier.LOCAL, tool_calls=tool_calls,
                         raw_message={"role": "assistant", "content": content,
                                      **({"tool_calls": tool_calls} if tool_calls else {})})

    async def _anonymize_messages(self, messages: list[dict]) -> tuple[list[dict], dict[str, str]]:
        idx = [i for i, m in enumerate(messages) if isinstance(m.get("content"), str) and m["content"]]
        texts, mapping = await self.anonymizer.anonymize([messages[i]["content"] for i in idx])
        out = [dict(m) for m in messages]
        for i, t in zip(idx, texts):
            out[i]["content"] = t
        return out, mapping

    async def _local_ner(self, text: str) -> list[tuple[str, str]]:
        if len(text) < 20:
            return []
        try:
            res = await self.structured(
                [{"role": "system", "content": "Extrais les noms de personnes (PERSON), organisations privées "
                  "(ORG) et adresses postales (ADDRESS) du texte. Ignore les jetons entre crochets. JSON uniquement."},
                 {"role": "user", "content": text[:6000]}],
                _Entities, purpose="anonymizer.ner")
            return [(e.text, e.type) for e in res.entities]
        except Exception:  # la NER est un bonus ; les regex restent appliquées
            log.exception("NER locale indisponible")
            return []


def _to_ollama(m: dict[str, Any]) -> dict[str, Any]:
    """Format OpenAI -> Ollama : arguments d'outils en objet, pas en chaîne."""
    out = {k: v for k, v in m.items() if k in ("role", "content", "tool_calls")}
    out["content"] = out.get("content") or ""
    if m.get("tool_calls"):
        out["tool_calls"] = [{"function": {"name": tc["function"]["name"],
                                           "arguments": json.loads(tc["function"]["arguments"] or "{}")}}
                             for tc in m["tool_calls"]]
    return out


def _extract_json(text: str) -> str:
    text = text.strip()
    if text.startswith("```"):
        text = text.strip("`").removeprefix("json").strip()
    start, end = text.find("{"), text.rfind("}")
    if start == -1 or end == -1:
        raise ValueError(f"pas de JSON dans la réponse : {text[:200]}")
    candidate = text[start:end + 1]
    json.loads(candidate)
    return candidate
