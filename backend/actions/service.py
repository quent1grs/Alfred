"""Exécution des actions + file de validation Human-in-the-loop.

Toute action, qu'elle vienne du chat, du Vigile ou d'un bouton, passe par `request()`.
L'approbation est atomique (UPDATE ... WHERE status='pending') : deux clics simultanés
(Discord + WhatsApp + voix) ne peuvent pas exécuter deux fois la même action.
"""
from __future__ import annotations

import logging
from datetime import timedelta
from typing import Any, Protocol

from sqlalchemy import select, update

from actions.registry import ActionRegistry, Policy
from db import Database, PendingAction
from domain import utcnow

log = logging.getLogger("akastan.actions")

DEFAULT_TTL = timedelta(hours=24)


class ApprovalNotifier(Protocol):
    async def ask_approval(self, pending: PendingAction) -> None: ...
    async def action_done(self, pending: PendingAction) -> None: ...


class ActionService:
    def __init__(self, db: Database, registry: ActionRegistry):
        self.db = db
        self.registry = registry
        self.notifier: ApprovalNotifier | None = None  # injecté après construction (hub)

    async def request(self, name: str, params: dict[str, Any], origin: str = "assistant",
                      ttl: timedelta = DEFAULT_TTL) -> dict[str, Any]:
        spec = self.registry.get(name)
        policy = await spec.resolve_policy(params)
        summary = spec.describe(params)

        if policy == Policy.AUTONOMOUS:
            async with self.db.session() as s:
                row = PendingAction(name=name, params=params, summary=summary, status="auto", origin=origin)
                s.add(row)
                await s.commit()
            return await self._execute(row.id)

        async with self.db.session() as s:
            row = PendingAction(name=name, params=params, summary=summary, origin=origin,
                                expires_at=utcnow() + ttl)
            s.add(row)
            await s.commit()
        log.info("action en attente de validation : %s (%s)", name, row.id)
        if self.notifier:
            await self.notifier.ask_approval(row)
        return {"status": "pending", "id": row.id, "summary": summary,
                "message": "Action préparée, en attente de validation humaine."}

    async def approve(self, action_id: str, via: str, option: str | None = None) -> dict[str, Any]:
        async with self.db.session() as s:
            res = await s.execute(
                update(PendingAction)
                .where(PendingAction.id == action_id, PendingAction.status == "pending",
                       (PendingAction.expires_at.is_(None)) | (PendingAction.expires_at > utcnow()))
                .values(status="approved", decided_at=utcnow(), decided_via=via)
            )
            await s.commit()
        if res.rowcount != 1:
            return {"status": "noop", "message": "Action introuvable, déjà traitée ou expirée."}
        return await self._execute(action_id, option)

    async def reject(self, action_id: str, via: str) -> dict[str, Any]:
        async with self.db.session() as s:
            res = await s.execute(
                update(PendingAction).where(PendingAction.id == action_id, PendingAction.status == "pending")
                .values(status="rejected", decided_at=utcnow(), decided_via=via)
            )
            await s.commit()
        return {"status": "rejected" if res.rowcount == 1 else "noop"}

    async def expire_stale(self) -> int:
        async with self.db.session() as s:
            res = await s.execute(
                update(PendingAction)
                .where(PendingAction.status == "pending", PendingAction.expires_at < utcnow())
                .values(status="expired")
            )
            await s.commit()
        return res.rowcount or 0

    async def list(self, status: str | None = "pending", limit: int = 50) -> list[PendingAction]:
        async with self.db.session() as s:
            q = select(PendingAction).order_by(PendingAction.created_at.desc()).limit(limit)
            if status:
                q = q.where(PendingAction.status == status)
            return list((await s.scalars(q)).all())

    async def _execute(self, action_id: str, option: str | None = None) -> dict[str, Any]:
        async with self.db.session() as s:
            row = await s.get(PendingAction, action_id)
            assert row is not None
            spec = self.registry.get(row.name)
            params = dict(row.params)
            if option is not None:
                params["_option"] = option
            try:
                result = await spec.handler(params)
                row.status = "executed"
                row.result = {"ok": True, "data": _jsonable(result)}
            except Exception as exc:
                log.exception("échec de l'action %s", row.name)
                row.status = "failed"
                row.result = {"ok": False, "error": str(exc)[:500]}
            await s.commit()
        if self.notifier and row.origin != "assistant":
            await self.notifier.action_done(row)
        return {"status": row.status, "id": row.id, "summary": row.summary, **(row.result or {})}


def _jsonable(value: Any) -> Any:
    if value is None or isinstance(value, (str, int, float, bool)):
        return value
    if isinstance(value, dict):
        return {str(k): _jsonable(v) for k, v in value.items()}
    if isinstance(value, (list, tuple)):
        return [_jsonable(v) for v in value]
    return str(value)
