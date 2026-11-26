"""Persistance : SQLite par défaut, PostgreSQL via AKASTAN_DATABASE_URL."""
from __future__ import annotations

import uuid
from datetime import datetime
from typing import Any

from sqlalchemy import JSON, DateTime, Integer, String, Text
from sqlalchemy.ext.asyncio import AsyncSession, async_sessionmaker, create_async_engine
from sqlalchemy.orm import DeclarativeBase, Mapped, mapped_column

from domain import utcnow


class Base(DeclarativeBase):
    type_annotation_map = {dict[str, Any]: JSON, datetime: DateTime(timezone=True)}


def _uuid() -> str:
    return uuid.uuid4().hex


class SeenEvent(Base):
    """Empreintes des événements déjà traités -> calcul du delta."""
    __tablename__ = "seen_events"
    fingerprint: Mapped[str] = mapped_column(String(32), primary_key=True)
    source: Mapped[str] = mapped_column(String(64), index=True)
    topic: Mapped[str] = mapped_column(String(256))
    first_seen: Mapped[datetime] = mapped_column(default=utcnow)


class AlertState(Base):
    """État anti-spam par sujet."""
    __tablename__ = "alert_state"
    topic: Mapped[str] = mapped_column(String(256), primary_key=True)
    last_level: Mapped[int] = mapped_column(Integer, default=0)
    last_notified_at: Mapped[datetime | None] = mapped_column(nullable=True)
    acked_level: Mapped[int] = mapped_column(Integer, default=0)  # 0 = jamais acquitté
    acked_at: Mapped[datetime | None] = mapped_column(nullable=True)
    count: Mapped[int] = mapped_column(Integer, default=0)
    title: Mapped[str] = mapped_column(Text, default="")


class FeedItem(Base):
    """Éléments affichés sur le dashboard."""
    __tablename__ = "feed"
    id: Mapped[str] = mapped_column(String(32), primary_key=True, default=_uuid)
    topic: Mapped[str] = mapped_column(String(256), index=True)
    level: Mapped[int] = mapped_column(Integer)
    source: Mapped[str] = mapped_column(String(64))
    title: Mapped[str] = mapped_column(Text)
    body: Mapped[str] = mapped_column(Text, default="")
    reason: Mapped[str] = mapped_column(Text, default="")
    created_at: Mapped[datetime] = mapped_column(default=utcnow, index=True)
    dismissed: Mapped[bool] = mapped_column(default=False)


class PendingAction(Base):
    """File Human-in-the-loop (actions à valider, demandes de consentement cloud)."""
    __tablename__ = "pending_actions"
    id: Mapped[str] = mapped_column(String(32), primary_key=True, default=_uuid)
    name: Mapped[str] = mapped_column(String(128), index=True)
    params: Mapped[dict[str, Any]] = mapped_column(default=dict)
    summary: Mapped[str] = mapped_column(Text, default="")
    status: Mapped[str] = mapped_column(String(16), default="pending", index=True)
    # pending | approved | rejected | executed | failed | expired | auto
    origin: Mapped[str] = mapped_column(String(64), default="assistant")
    created_at: Mapped[datetime] = mapped_column(default=utcnow)
    expires_at: Mapped[datetime | None] = mapped_column(nullable=True)
    decided_at: Mapped[datetime | None] = mapped_column(nullable=True)
    decided_via: Mapped[str | None] = mapped_column(String(32), nullable=True)
    result: Mapped[dict[str, Any] | None] = mapped_column(nullable=True)


class Task(Base):
    """Tâches locales (action autonome)."""
    __tablename__ = "tasks"
    id: Mapped[str] = mapped_column(String(32), primary_key=True, default=_uuid)
    title: Mapped[str] = mapped_column(Text)
    due: Mapped[datetime | None] = mapped_column(nullable=True)
    done: Mapped[bool] = mapped_column(default=False)
    created_at: Mapped[datetime] = mapped_column(default=utcnow)


class KV(Base):
    """Stockage clé/valeur : curseurs des capteurs, tokens, snapshots."""
    __tablename__ = "kv"
    key: Mapped[str] = mapped_column(String(128), primary_key=True)
    value: Mapped[dict[str, Any]] = mapped_column(default=dict)
    updated_at: Mapped[datetime] = mapped_column(default=utcnow, onupdate=utcnow)


class Database:
    def __init__(self, url: str):
        if url.startswith("sqlite"):
            from pathlib import Path
            path = url.split("///", 1)[-1]
            if path and path != ":memory:":
                Path(path).parent.mkdir(parents=True, exist_ok=True)
        self.engine = create_async_engine(url)
        self.session: async_sessionmaker[AsyncSession] = async_sessionmaker(self.engine, expire_on_commit=False)

    async def create_all(self) -> None:
        async with self.engine.begin() as conn:
            await conn.run_sync(Base.metadata.create_all)

    async def kv_get(self, key: str, default: dict | None = None) -> dict:
        async with self.session() as s:
            row = await s.get(KV, key)
            return dict(row.value) if row else (default or {})

    async def kv_set(self, key: str, value: dict) -> None:
        async with self.session() as s:
            row = await s.get(KV, key)
            if row:
                row.value = value
            else:
                s.add(KV(key=key, value=value))
            await s.commit()
