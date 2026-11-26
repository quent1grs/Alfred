"""Assistant conversationnel avec appel d'outils.

Toutes les actions proposées par le LLM passent par ActionService : la matrice d'autorisation
s'applique quel que soit le modèle (local ou cloud). Les données lues par les outils sont
SENSITIVE -> une conversation cloud exige un consentement (raw) ou l'anonymisation.
"""
from __future__ import annotations

import json
from datetime import datetime
from typing import Any
from zoneinfo import ZoneInfo

from actions.registry import ActionRegistry
from actions.service import ActionService
from config import Settings
from domain import Sensitivity
from router.llm_router import CloudMode, LLMRouter, Tier

MAX_STEPS = 6


class Assistant:
    def __init__(self, settings: Settings, router: LLMRouter, registry: ActionRegistry, actions: ActionService):
        self.s = settings
        self.router = router
        self.registry = registry
        self.actions = actions

    def _system(self) -> str:
        now = datetime.now(ZoneInfo(self.s.timezone))
        return (f"Tu es Akastan, l'assistant personnel de {self.s.user_name}. Nous sommes le {now:%A %d %B %Y, %H:%M} "
                f"({self.s.timezone}). Réponds en français, de façon concise. Utilise les outils pour lire ou agir. "
                "Certaines actions nécessitent une validation humaine : dans ce cas l'outil renvoie status=pending, "
                "dis-le clairement et n'insiste pas.")

    async def chat(self, history: list[dict[str, Any]], *, tier: Tier = Tier.LOCAL,
                   cloud_mode: CloudMode | None = None) -> dict[str, Any]:
        messages = [{"role": "system", "content": self._system()}, *history]
        tools = self.registry.tool_schemas()
        performed: list[dict] = []
        res = None
        for _ in range(MAX_STEPS):
            res = await self.router.complete(messages, purpose="assistant.chat", sensitivity=Sensitivity.SENSITIVE,
                                             tier=tier, cloud_mode=cloud_mode, tools=tools)
            if not res.tool_calls:
                break
            messages.append(res.raw_message)
            for tc in res.tool_calls:
                name = self.registry.decode_tool_name(tc["function"]["name"])
                try:
                    args = json.loads(tc["function"]["arguments"] or "{}")
                    out = await self.actions.request(name, args, origin="assistant")
                except Exception as exc:  # outil inconnu, JSON invalide, erreur d'API
                    out = {"status": "error", "error": str(exc)[:300]}
                performed.append({"tool": name, "status": out.get("status"), "id": out.get("id")})
                messages.append({"role": "tool", "tool_call_id": tc["id"],
                                 "content": json.dumps(out, ensure_ascii=False, default=str)[:8000]})
        assert res is not None
        return {"reply": res.content, "model": res.model, "tier": res.tier, "anonymized": res.anonymized,
                "note": res.note, "actions": performed}
