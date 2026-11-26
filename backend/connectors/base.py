"""Contrat commun des connecteurs (capteurs + actions)."""
from __future__ import annotations

from abc import ABC, abstractmethod
from typing import Any

from actions.registry import ActionRegistry
from domain import Event


class ConnectorError(Exception):
    pass


class Connector(ABC):
    name: str = "base"
    poll_minutes: int = 15

    @property
    @abstractmethod
    def enabled(self) -> bool: ...

    @abstractmethod
    async def poll(self) -> list[Event]:
        """Capteur léger : renvoie l'état récent ; la mémoire se charge du delta."""

    async def snapshot(self) -> dict[str, Any]:
        """Vue synthétique pour le dashboard et le briefing (sans LLM)."""
        return {}

    def register_actions(self, registry: ActionRegistry) -> None:
        """Déclare les actions (lecture/écriture) que l'assistant peut utiliser."""

    async def aclose(self) -> None:
        pass
