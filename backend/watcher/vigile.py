"""Le Vigile : décide, avec un modèle LOCAL uniquement, s'il faut interrompre l'utilisateur.

Entrée : le delta (événements nouveaux) + un résumé mémoire. Sortie : JSON strict validé par Pydantic.
Garde-fous appliqués après le LLM (le modèle ne peut pas déclencher un appel téléphonique sur un coup de tête) :
- CALL proposé par le LLM n'est retenu que si l'événement a une échéance < CALL_WINDOW ou est marqué critique ;
  sinon il est rétrogradé en NOTIFY. Les règles déterministes (trésorerie) peuvent, elles, appeler.
- En cas de panne ou de sortie invalide : repli heuristique en DASHBOARD (rien n'est perdu, personne n'est dérangé).
"""
from __future__ import annotations

import json
import re
import logging
from datetime import timedelta
from typing import Literal

from pydantic import BaseModel, Field

from domain import Event, Level, utcnow
from router.llm_router import LLMRouter

log = logging.getLogger("akastan.vigile")

CALL_WINDOW = timedelta(hours=6)
# le petit modèle écrit parfois « suspect » dans reason sans cocher suspicious : on se fie aux deux
_SUSPECT = re.compile(r"suspect|hame[çc]onnage|phishing|arnaque|frauduleu|scam", re.I)
BATCH = 8   # ~5 s/élément avec qwen3:8b sur Apple Silicon

SYSTEM = """Tu es le Vigile d'un assistant personnel. Pour chaque élément NOUVEAU, choisis un niveau :
- SILENCE : bruit, newsletters, promotions, releases de projets suivis, notifications automatiques sans action requise.
- DASHBOARD : utile à voir dans la journée, aucune action requise.
- NOTIFY : l'utilisateur doit agir sous 48 h : document à signer ou à renvoyer, réponse attendue par une personne réelle, review demandée, conflit d'agenda proche, CI cassée sur sa branche, opération bancaire inhabituelle.
- CALL : uniquement si un dommage réel et vérifiable survient dans les prochaines heures sans action immédiate.

Règles impératives :
1. Promotions, offres, réductions, Black Friday, « dernière chance » : SILENCE, même si l'offre expire bientôt.
2. Une échéance proche qui exige une action de l'utilisateur (document, réponse à une personne, paiement dû) = NOTIFY.
3. Le mot « urgent » écrit par l'expéditeur ne prouve rien : juge les faits.
4. suspicious=true si le message ressemble à de l'hameçonnage (expéditeur ou domaine étrange, demande de clic,
   de paiement ou d'identifiants, ton alarmiste). Sinon suspicious=false.
5. Ne ré-alerte pas un sujet déjà présent dans la mémoire, sauf aggravation.
Réponds UNIQUEMENT en JSON conforme au schéma, une décision par élément (id identique).
reason : une phrase courte en français, sans emoji."""


class ItemDecision(BaseModel):
    id: str
    level: Literal["SILENCE", "DASHBOARD", "NOTIFY", "CALL"]
    reason: str = Field(max_length=300)
    suspicious: bool = False


class VigileOutput(BaseModel):
    decisions: list[ItemDecision]


class Vigile:
    def __init__(self, router: LLMRouter, model: str):
        self.router = router
        self.model = model

    async def decide(self, events: list[Event], memory_ctx: list[dict]) -> dict[str, ItemDecision]:
        out: dict[str, ItemDecision] = {}
        for i in range(0, len(events), BATCH):
            out.update(await self._decide_batch(events[i:i + BATCH], memory_ctx))
        return out

    async def _decide_batch(self, events: list[Event], memory_ctx: list[dict]) -> dict[str, ItemDecision]:
        now = utcnow()
        ids = {f"e{i}": e for i, e in enumerate(events)}
        items = [
            {"id": k, "source": e.source, "kind": e.kind, "title": e.title[:200], "body": e.body[:500],
             "deadline_in_hours": round((e.deadline - now).total_seconds() / 3600, 1) if e.deadline else None,
             **{k2: v for k2, v in e.data.items() if k2 in ("from", "repo", "reason", "amount", "attendees", "bulk")}}
            for k, e in ids.items()
        ]
        messages = [
            {"role": "system", "content": SYSTEM},
            {"role": "user", "content": json.dumps(
                {"now": now.isoformat(timespec="minutes"), "memory": memory_ctx, "items": items},
                ensure_ascii=False, default=str)},
        ]
        try:
            result = await self.router.structured(messages, VigileOutput, purpose="vigile", model=self.model)
            by_id = {d.id: d for d in result.decisions}
        except Exception:
            log.exception("Vigile indisponible -> repli DASHBOARD")
            by_id = {}

        decisions: dict[str, ItemDecision] = {}
        for k, e in ids.items():
            d = by_id.get(k) or ItemDecision(id=k, level="DASHBOARD", reason="repli (vigile indisponible)")
            if (d.suspicious or _SUSPECT.search(d.reason)) and d.level != "SILENCE":   # visible pour vérification, jamais de ping
                d = d.model_copy(update={"level": "DASHBOARD", "reason": f"⚠ suspect — {d.reason}"})
            if e.data.get("bulk") and d.level in ("NOTIFY", "CALL"):
                d = d.model_copy(update={"level": "DASHBOARD", "reason": f"{d.reason} [envoi de masse plafonné]"})
            if d.level == "CALL" and not self._call_allowed(e):
                d = d.model_copy(update={"level": "NOTIFY", "reason": f"{d.reason} [CALL rétrogradé]"})
            decisions[e.fingerprint] = d
        return decisions

    @staticmethod
    def _call_allowed(e: Event) -> bool:
        if e.data.get("critical"):
            return True
        return e.deadline is not None and e.deadline - utcnow() <= CALL_WINDOW


def level_of(d: ItemDecision) -> Level:
    return Level[d.level]
