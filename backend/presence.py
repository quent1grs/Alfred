"""Présence de Monsieur : « maison » (Alfred parle sur le Mac et le HUD) ou « absent » (Alfred appelle).

Pour l'instant un interrupteur (barre de menu, API) ; la localisation iPhone et l'activité du Mac viendront
s'y ajouter. Par défaut « absent » : dans le doute, mieux vaut un appel qu'une alerte dite à une pièce vide.
"""
from __future__ import annotations

import logging

from db import Database
from domain import utcnow

log = logging.getLogger("akastan.presence")
KEY = "presence"


class Presence:
    def __init__(self, db: Database):
        self.db = db
        self._home: bool | None = None

    async def is_home(self) -> bool:
        if self._home is None:
            self._home = bool((await self.db.kv_get(KEY, {"home": False})).get("home"))
        return self._home

    async def set(self, home: bool, source: str = "manuel") -> None:
        self._home = home
        await self.db.kv_set(KEY, {"home": home, "source": source, "at": utcnow().isoformat()})
        log.info("présence : %s (%s)", "maison" if home else "absent", source)
