"""Chaîne de traitement : capteurs -> delta -> (règles | Vigile) -> anti-spam -> heures calmes -> sorties."""
from __future__ import annotations

import logging
from datetime import datetime
from typing import Protocol
from zoneinfo import ZoneInfo

from config import Settings
from domain import Alert, Event, Level, utcnow
from watcher import finance
from watcher.memory import Memory
from watcher.vigile import Vigile, level_of

log = logging.getLogger("akastan.pipeline")


class Dispatcher(Protocol):
    async def dispatch(self, alert: Alert) -> None: ...


class Pipeline:
    def __init__(self, memory: Memory, vigile: Vigile, hub: Dispatcher, settings: Settings):
        self.memory = memory
        self.vigile = vigile
        self.hub = hub
        self.s = settings
        self.tz = ZoneInfo(settings.timezone)

    async def ingest(self, events: list[Event]) -> list[Alert]:
        new = await self.memory.filter_new(events)
        if not new:
            return []
        # Les événements à niveau imposé (règles des connecteurs) ne coûtent aucun token.
        forced = [e for e in new if "force_level" in e.data]
        to_judge = [e for e in new if "force_level" not in e.data]
        decisions = await self.vigile.decide(to_judge, await self.memory.context()) if to_judge else {}

        forced_fp = {e.fingerprint for e in forced}
        emitted: list[Alert] = []
        for e in forced + to_judge:
            if e.fingerprint in forced_fp:
                level, reason = Level[e.data["force_level"]], e.data.get("force_reason", "rule:connector")
            else:
                d = decisions[e.fingerprint]
                level, reason = level_of(d), d.reason
            # le titre reste l'objet réel (mail, PR...) : le LLM ne décide que du niveau
            alert = Alert(topic=e.topic_key, level=level, title=e.title, body=e.body[:2000],
                          source=e.source, sensitivity=e.sensitivity, reason=reason,
                          public_title=e.data.get("public_title"))
            if await self.emit(alert) > Level.SILENCE:
                emitted.append(alert)
        return emitted

    async def emit(self, alert: Alert) -> Level:
        level = await self.memory.gate(alert)
        level = self._quiet_hours(level)
        if level > Level.SILENCE:
            final = alert.model_copy(update={"level": level})
            try:
                await self.hub.dispatch(final)
            except Exception:
                log.exception("échec de diffusion de %s", alert.topic)
        return level

    async def run_treasury(self, projections: list[finance.Projection]) -> None:
        today = datetime.now(self.tz).date()
        for p in projections:
            alert = finance.treasury_alert(p, today, self.s.currency)
            if alert is None:
                await self.memory.resolve(f"bank:treasury:{p.account_id}")
            else:
                await self.emit(alert)

    def _quiet_hours(self, level: Level, now: datetime | None = None) -> Level:
        start, end = self.s.quiet_hours
        hour = (now or utcnow()).astimezone(self.tz).hour
        quiet = (start <= hour or hour < end) if start > end else (start <= hour < end)
        if quiet and level == Level.NOTIFY:
            return Level.DASHBOARD
        return level
