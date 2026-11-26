"""Briefing du matin : agrège les snapshots (0 token), rédige le texte en LOCAL, synthétise la voix."""
from __future__ import annotations

import json
import logging
from datetime import datetime
from typing import Any
from zoneinfo import ZoneInfo

from sqlalchemy import select

from config import Settings
from connectors.base import Connector
from db import Database, FeedItem, Task
from domain import Level
from outputs import tts
from outputs.desktop_ui import DesktopUI
from router.llm_router import LLMRouter

log = logging.getLogger("akastan.briefing")


class Briefing:
    def __init__(self, settings: Settings, db: Database, router: LLMRouter, ui: DesktopUI,
                 connectors: dict[str, Connector]):
        self.s, self.db, self.router, self.ui, self.connectors = settings, db, router, ui, connectors
        self.tz = ZoneInfo(settings.timezone)

    async def collect(self) -> dict[str, Any]:
        today = datetime.now(self.tz).date()
        data: dict[str, Any] = {"date": today.isoformat()}
        for name, c in self.connectors.items():
            try:
                data[name] = await c.snapshot()
            except Exception:
                log.exception("snapshot %s", name)
        if "calendar" in data:
            data["calendar"]["today"] = [
                e for e in data["calendar"].get("upcoming", [])
                if (e["start"].get("dateTime") or e["start"].get("date", ""))[:10] == today.isoformat()]
        async with self.db.session() as s:
            data["tasks"] = [{"title": t.title, "due": t.due} for t in
                             (await s.scalars(select(Task).where(Task.done.is_(False)).limit(20))).all()]
            data["alerts"] = [{"level": Level(f.level).name, "title": f.title} for f in
                              (await s.scalars(select(FeedItem).where(FeedItem.dismissed.is_(False),
                                                                      FeedItem.level >= Level.NOTIFY)
                                               .order_by(FeedItem.created_at.desc()).limit(10))).all()]
        return data

    async def compose(self, data: dict[str, Any]) -> str:
        compact = {
            "agenda": [{"titre": e["title"], "debut": e["start"]} for e in data.get("calendar", {}).get("today", [])],
            "mails_non_lus": [u["subject"] for u in data.get("gmail", {}).get("unread", [])[:8]],
            "finances": [{"solde": a["balance"], "projete": a["projected"], "seuil": a["threshold"]}
                         for a in data.get("bank", {}).get("accounts", [])],
            "github": [n["title"] for n in data.get("github", {}).get("notifications", [])[:6]],
            "taches": [t["title"] for t in data.get("tasks", [])],
            "alertes": data.get("alerts", []),
        }
        try:
            res = await self.router.complete([
                {"role": "system", "content": f"Tu es Akastan. Rédige le briefing vocal du matin de {self.s.user_name}, "
                 "en français parlé, 120 mots maximum, chaleureux et direct. Commence par « Réveille-toi "
                 f"{self.s.user_name}, voici ton programme ». Priorise : urgences, agenda, finances, le reste. "
                 "Pas de listes à puces, pas d'emoji, montants arrondis."},
                {"role": "user", "content": json.dumps(compact, ensure_ascii=False, default=str)}],
                purpose="briefing")  # SENSITIVE + LOCAL par défaut
            return res.content
        except Exception:
            log.exception("LLM local indisponible -> briefing gabarit")
            parts = [f"Réveille-toi {self.s.user_name}, voici ton programme."]
            if compact["agenda"]:
                parts.append(f"Tu as {len(compact['agenda'])} rendez-vous aujourd'hui, le premier : "
                             f"{compact['agenda'][0]['titre']}.")
            if compact["mails_non_lus"]:
                parts.append(f"{len(compact['mails_non_lus'])} mails non lus.")
            for f in compact["finances"]:
                parts.append(f"Solde {f['solde']:.0f} euros, projeté {f['projete']:.0f}.")
            return " ".join(parts)

    async def run(self, force: bool = False) -> dict[str, Any]:
        today = datetime.now(self.tz).date().isoformat()
        cached = await self.db.kv_get(f"briefing:{today}")
        if cached and not force:
            return cached
        data = await self.collect()
        text = await self.compose(data)
        audio = await tts.synthesize(text, self.s.tts_url, self.s.tts_voice)
        out = {"date": today, "text": text, "audio": f"/audio/{audio}" if audio else None, "data": data}
        await self.db.kv_set(f"briefing:{today}", json.loads(json.dumps(out, default=str)))
        return out

    async def deliver(self, force: bool = False) -> dict[str, Any]:
        b = await self.run(force)
        await self.ui.wake("briefing")
        await self.ui.send("briefing", briefing=b)
        return b
