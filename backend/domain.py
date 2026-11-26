"""Modèles du domaine partagés par tous les modules (pas de dépendance DB)."""
from __future__ import annotations

import hashlib
from datetime import datetime, timezone
from enum import IntEnum, StrEnum
from typing import Any

from pydantic import BaseModel, Field


class Sensitivity(StrEnum):
    STANDARD = "STANDARD"
    SENSITIVE = "SENSITIVE"


class Level(IntEnum):
    """Niveaux d'escalade, ordonnés : on peut comparer level > autre."""
    SILENCE = 0
    DASHBOARD = 1
    NOTIFY = 2
    CALL = 3


def utcnow() -> datetime:
    return datetime.now(timezone.utc)


class Event(BaseModel):
    """Un fait brut remonté par un capteur. Aucun token LLM n'est consommé à ce stade."""
    source: str                      # bank | gmail | calendar | github | mcp:<name>
    kind: str                        # transaction | email | event | notification | conflict ...
    external_id: str
    revision: str = ""               # change quand l'objet est modifié (ex: updated_at)
    title: str
    body: str = ""
    occurred_at: datetime = Field(default_factory=utcnow)
    deadline: datetime | None = None
    sensitivity: Sensitivity = Sensitivity.SENSITIVE  # fail-closed
    topic: str | None = None         # clé anti-spam ; défaut = fingerprint
    data: dict[str, Any] = Field(default_factory=dict)

    @property
    def fingerprint(self) -> str:
        raw = f"{self.source}|{self.kind}|{self.external_id}|{self.revision}"
        return hashlib.sha256(raw.encode()).hexdigest()[:32]

    @property
    def topic_key(self) -> str:
        return self.topic or f"{self.source}:{self.kind}:{self.external_id}"


class Alert(BaseModel):
    """Décision finale à diffuser."""
    topic: str
    level: Level
    title: str
    body: str
    source: str
    sensitivity: Sensitivity
    reason: str = ""
    public_title: str | None = None                    # version sans détail pour les canaux externes
    actions: list[str] = Field(default_factory=list)  # ids d'actions en attente liées
    origin: str = "vigile"                             # vigile | rule:<name>
