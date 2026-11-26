"""Mémoire du Vigile : calcul du delta + anti-spam / cooldown / acquittement.

Règles :
- Un événement (fingerprint) n'est traité qu'une fois -> le LLM ne voit que les nouveautés.
- Un sujet acquitté à un niveau N ne ré-alerte plus tant que le niveau ne dépasse pas N
  (ex. trésorerie acquittée en NOTIFY, puis devient critique -> CALL passe).
- Même niveau dans la fenêtre de cooldown -> rétrogradé en DASHBOARD (visible, sans ping).
"""
from __future__ import annotations

from datetime import datetime, timedelta, timezone

from sqlalchemy import delete, select

from config import Settings
from db import AlertState, Database, SeenEvent
from domain import Alert, Event, Level, utcnow


def _aware(dt: datetime | None) -> datetime | None:
    if dt is not None and dt.tzinfo is None:  # SQLite renvoie des datetimes naïfs
        return dt.replace(tzinfo=timezone.utc)
    return dt


class Memory:
    def __init__(self, db: Database, settings: Settings):
        self.db = db
        self.settings = settings

    async def filter_new(self, events: list[Event]) -> list[Event]:
        """Retourne uniquement les événements jamais vus et les marque comme vus."""
        if not events:
            return []
        unique = {e.fingerprint: e for e in events}
        async with self.db.session() as s:
            known = set(
                (await s.scalars(select(SeenEvent.fingerprint).where(SeenEvent.fingerprint.in_(unique)))).all()
            )
            new = [e for fp, e in unique.items() if fp not in known]
            for e in new:
                s.add(SeenEvent(fingerprint=e.fingerprint, source=e.source, topic=e.topic_key))
            await s.commit()
        return new

    def _cooldown(self, level: Level) -> timedelta:
        if level >= Level.CALL:
            return timedelta(minutes=self.settings.call_cooldown_min)
        return timedelta(minutes=self.settings.notify_cooldown_min)

    async def gate(self, alert: Alert, now: datetime | None = None) -> Level:
        """Niveau effectif après anti-spam ; met à jour l'état du sujet."""
        now = now or utcnow()
        level = alert.level
        if level == Level.SILENCE:
            return level
        async with self.db.session() as s:
            st = await s.get(AlertState, alert.topic)
            if st is None:
                st = AlertState(topic=alert.topic, last_level=0, acked_level=0, count=0)
                s.add(st)

            if st.acked_level and level <= st.acked_level:
                await s.commit()
                return Level.SILENCE

            last_at = _aware(st.last_notified_at)
            recent = last_at is not None and now - last_at < self._cooldown(level)
            if level >= Level.NOTIFY and recent and st.last_level >= level:
                effective = Level.DASHBOARD
            else:
                effective = level

            if effective >= Level.NOTIFY:
                st.last_notified_at = now
            st.last_level = max(st.last_level, int(effective)) if recent else int(effective)
            st.count += 1
            st.title = alert.title
            await s.commit()
            return effective

    async def ack(self, topic: str) -> bool:
        async with self.db.session() as s:
            st = await s.get(AlertState, topic)
            if st is None:
                return False
            st.acked_level = max(st.last_level, st.acked_level, int(Level.DASHBOARD))
            st.acked_at = utcnow()
            await s.commit()
            return True

    async def resolve(self, topic: str) -> None:
        """La situation est revenue à la normale : on oublie l'état (une prochaine dégradation ré-alertera)."""
        async with self.db.session() as s:
            await s.execute(delete(AlertState).where(AlertState.topic == topic))
            await s.commit()

    async def context(self, limit: int = 15) -> list[dict]:
        """Résumé compact des sujets actifs, fourni au Vigile pour éviter les doublons sémantiques."""
        async with self.db.session() as s:
            rows = (
                await s.scalars(select(AlertState).order_by(AlertState.last_notified_at.desc().nulls_last()).limit(limit))
            ).all()
        return [
            {"topic": r.topic, "title": r.title[:120], "level": Level(r.last_level).name,
             "acknowledged": bool(r.acked_level)}
            for r in rows
        ]
