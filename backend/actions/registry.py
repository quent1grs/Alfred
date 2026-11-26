"""Matrice d'autorisation des actions.

Chaque action déclare sa politique : AUTONOMOUS (exécutée directement) ou APPROVAL (mise en file,
exécutée seulement après un OK humain). La politique peut dépendre des paramètres
(ex. déplacer un RDV sans invité = autonome, avec des tiers = validation).
"""
from __future__ import annotations

import inspect
from collections.abc import Awaitable, Callable
from dataclasses import dataclass, field
from enum import StrEnum
from typing import Any


class Policy(StrEnum):
    AUTONOMOUS = "autonomous"
    APPROVAL = "approval"


Handler = Callable[[dict[str, Any]], Awaitable[Any]]
PolicyFn = Callable[[dict[str, Any]], Policy | Awaitable[Policy]]


@dataclass
class ActionSpec:
    name: str
    description: str
    handler: Handler
    policy: Policy | PolicyFn = Policy.APPROVAL      # fail-closed
    parameters: dict[str, Any] = field(default_factory=lambda: {"type": "object", "properties": {}})
    summarize: Callable[[dict[str, Any]], str] | None = None
    expose_to_llm: bool = True

    async def resolve_policy(self, params: dict[str, Any]) -> Policy:
        if isinstance(self.policy, Policy):
            return self.policy
        res = self.policy(params)
        return await res if inspect.isawaitable(res) else res

    def describe(self, params: dict[str, Any]) -> str:
        if self.summarize:
            return self.summarize(params)
        return f"{self.name}({', '.join(f'{k}={str(v)[:60]}' for k, v in params.items())})"


class ActionRegistry:
    def __init__(self) -> None:
        self._specs: dict[str, ActionSpec] = {}

    def register(self, spec: ActionSpec) -> None:
        if spec.name in self._specs:
            raise ValueError(f"action déjà enregistrée : {spec.name}")
        self._specs[spec.name] = spec

    def get(self, name: str) -> ActionSpec:
        try:
            return self._specs[name]
        except KeyError:
            raise KeyError(f"action inconnue : {name}") from None

    def names(self) -> list[str]:
        return sorted(self._specs)

    def tool_schemas(self) -> list[dict[str, Any]]:
        """Format OpenAI/LiteLLM tools. Les noms avec '.' sont encodés en '__'."""
        return [
            {"type": "function",
             "function": {"name": s.name.replace(".", "__"), "description": s.description,
                          "parameters": s.parameters}}
            for s in self._specs.values() if s.expose_to_llm
        ]

    @staticmethod
    def decode_tool_name(name: str) -> str:
        return name.replace("__", ".")
