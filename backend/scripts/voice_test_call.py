"""Vrai appel de test (Linphone puis OVH), base temporaire.

  uv run python -m scripts.voice_test_call             # débrief de la journée (vrai agenda, météo)
  uv run python -m scripts.voice_test_call --alerte    # alerte bancaire fictive
  uv run python -m scripts.voice_test_call --apercu    # affiche le débrief sans appeler

La boîte mail n'est pas lue ; les tâches créées vont dans une base jetable.
À la fin : phrase secrète donnée ou non, alerte acquittée ou non, tâches créées. Rien ne reste lancé.
"""
import asyncio
import logging
import sys
import os
import tempfile
import time

os.environ["AKASTAN_DATABASE_URL"] = f"sqlite+aiosqlite:///{tempfile.mkdtemp()}/test_call.db"
os.environ["AKASTAN_GMAIL_APP_PASSWORD"] = ""          # pas de vraie boîte mail pendant le test

from sqlalchemy import select  # noqa: E402

from config import get_settings  # noqa: E402
from container import App  # noqa: E402
from db import AlertState, Task  # noqa: E402
from domain import Alert, Level, Sensitivity  # noqa: E402

logging.basicConfig(level=logging.INFO, format="%(asctime)s %(levelname)s %(name)s: %(message)s")
for noisy in ("httpx", "pipecat", "baresip"):
    logging.getLogger(noisy).setLevel(logging.WARNING)


async def main() -> None:
    s = get_settings()
    app = App(s)
    await app.start()
    if not app.voice.enabled:
        raise SystemExit("aucune ligne configurée (AKASTAN_SIP_TO ou AKASTAN_OVH_* + AKASTAN_PHONE_TO)")
    if "--alerte" not in sys.argv:
        from voice import debrief
        alert = await debrief.build(app)
        if "--apercu" in sys.argv:
            print(alert.body)
            await app.stop()
            return
    else:
        alert = Alert(topic="voice:test", level=Level.CALL, source="banque", sensitivity=Sensitivity.SENSITIVE,
                      title="Solde projeté négatif (test)", public_title="Alerte banque (test)",
                      reason="le solde passera sous zéro avant la prochaine paie",
                      body="Compte courant : solde actuel 58 €, prélèvement EDF de 200 € le 27/11, "
                           "solde projeté -142 € jusqu'au 1/12. Ceci est une alerte fictive de test.")
    await app.memory.gate(alert)
    t0 = time.perf_counter()
    try:
        reached = await app.voice.call(alert)
        print(f"\nMonsieur identifié : {reached} ({time.perf_counter() - t0:.0f} s après le lancement)")
        while app.voice.busy:                 # la conversation continue jusqu'au raccrochage
            await asyncio.sleep(1)
        async with app.db.session() as sess:
            tasks = (await sess.scalars(select(Task))).all()
            st = await sess.get(AlertState, alert.topic)
        print("tâches créées :", [(t.title, t.due) for t in tasks] or "aucune")
        print("alerte acquittée :", bool(st and st.acked_level))
    finally:
        await app.stop()


if __name__ == "__main__":
    asyncio.run(main())
