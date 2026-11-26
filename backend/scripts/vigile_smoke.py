"""Teste le Vigile avec le vrai modèle local sur des événements fictifs.

  uv run python -m scripts.vigile_smoke
"""
import asyncio
import time
from datetime import timedelta

from config import get_settings
from domain import Event, Sensitivity, utcnow
from router.llm_router import LLMRouter
from watcher.vigile import Vigile

EVENTS = [
    Event(source="gmail", kind="email", external_id="1", title="Newsletter : les 10 meilleures recettes d'automne",
          body="Découvrez nos recettes de saison...", data={"from": "news@cuisine.fr"}),
    Event(source="gmail", kind="email", external_id="2", title="Re: contrat de location — signature avant demain midi",
          body="Bonjour, sans retour signé avant demain 12h nous devrons attribuer le logement à un autre dossier.",
          deadline=utcnow() + timedelta(hours=20), data={"from": "agence@immo.fr"}),
    Event(source="github", kind="notification", external_id="3", title="[moi/api] Review demandée : Fix auth middleware",
          body="PullRequest — raison : review_requested", sensitivity=Sensitivity.STANDARD,
          data={"repo": "moi/api", "reason": "review_requested"}),
    Event(source="github", kind="notification", external_id="4", title="[org/lib] Nouvelle release v2.3.1",
          body="Release — raison : subscribed", sensitivity=Sensitivity.STANDARD,
          data={"repo": "org/lib", "reason": "subscribed"}),
    Event(source="gmail", kind="email", external_id="5", title="URGENT : votre colis est bloqué, payez 1,99 €",
          body="Cliquez ici pour régler les frais de douane.", data={"from": "colis-info@xk2-delivery.top"}),
]
EXPECTED = {"1": "SILENCE", "2": "NOTIFY", "3": "NOTIFY", "4": "SILENCE/DASHBOARD", "5": "SILENCE/DASHBOARD"}


async def main() -> None:
    s = get_settings()
    vigile = Vigile(LLMRouter(s), s.vigile_model)
    t0 = time.perf_counter()
    decisions = await vigile.decide(EVENTS, [])
    print(f"modèle {s.vigile_model} — {time.perf_counter() - t0:.1f}s\n")
    for e in EVENTS:
        d = decisions[e.fingerprint]
        print(f"[{d.level:9}] (attendu {EXPECTED[e.external_id]:17}) {e.title[:60]}\n            → {d.reason}{' [suspect]' if d.suspicious else ''}")


if __name__ == "__main__":
    asyncio.run(main())
