"""Assemblage des dépendances (un seul endroit où tout est câblé)."""
from __future__ import annotations

import asyncio
import logging
from datetime import datetime
from typing import Any

from sqlalchemy import select

from actions.registry import ActionRegistry, ActionSpec, Policy
from actions.service import ActionService
from assistant import Assistant
from briefing import Briefing
from config import Settings
from connectors.base import Connector
from connectors.calendar import CalendarConnector
from connectors.calendar_ics import ICSCalendarConnector
from connectors.github import GitHubConnector
from connectors.gmail import GmailConnector
from connectors.gmail_imap import GmailIMAPConnector
from connectors.gocardless import GoCardlessConnector
from connectors.google_auth import GoogleAuth
from connectors.mcp_bridge import load_mcp_connectors
from db import Database, FeedItem, Task
from domain import Alert, Level, Sensitivity, utcnow
from outputs.desktop_ui import DesktopUI
from outputs.discord_bot import DiscordNotifier
from outputs.hub import OutputHub
from outputs.hud import Hud
from voice.caller import VoiceCaller
from outputs.whatsapp import WhatsAppNotifier
from router.llm_router import LLMRouter, PrivacyBlocked, Tier
from watcher.memory import Memory
from watcher.pipeline import Pipeline
from watcher.vigile import Vigile

log = logging.getLogger("akastan")


class App:
    def __init__(self, settings: Settings):
        s = self.settings = settings
        self.db = Database(s.database_url)
        self.registry = ActionRegistry()
        self.actions = ActionService(self.db, self.registry)
        self.router = LLMRouter(s)
        self.memory = Memory(self.db, s)
        self.ui = DesktopUI()
        self.hud = Hud(self.ui)
        from presence import Presence
        self.presence = Presence(self.db)
        self.discord = DiscordNotifier(s.discord_bot_token, s.discord_user_id)
        self.whatsapp = WhatsAppNotifier(s.whatsapp_token, s.whatsapp_phone_number_id, s.whatsapp_to,
                                         s.whatsapp_app_secret)
        self.voice = VoiceCaller(s, self._call_deps)
        from voice.local import LocalVoice
        from voice.wake import WakeListener
        self.local_voice = LocalVoice(s, self._call_deps, self.hud)
        self.wake = WakeListener(s.voice_wake_model, self._on_wake)
        self.local_voice.before_start = self.wake.stop          # le micro passe à la conversation
        self.local_voice.on_end = self.update_wake
        self.hub = OutputHub(s, self.db, self.ui, self.discord, self.whatsapp, self.voice)
        self.hub.memory, self.hub.actions = self.memory, self.actions
        self.hub.presence, self.hub.local_voice = self.presence, self.local_voice
        self.actions.notifier = self.hub
        self.vigile = Vigile(self.router, s.vigile_model)
        self.pipeline = Pipeline(self.memory, self.vigile, self.hub, s)

        google = GoogleAuth(s.google_token_file)
        self.bank = GoCardlessConnector(s, self.db)
        self.github = GitHubConnector(s)
        # Compte perso (mot de passe d'application / iCal) en priorité ; OAuth Google Cloud en option.
        mail = GmailIMAPConnector(s) if s.gmail_app_password else GmailConnector(s, google)
        from connectors.calendar_mac import MacCalendarConnector
        mac = MacCalendarConnector(s)
        if s.calendar_source == "mac" or (s.calendar_source == "auto" and mac.enabled):
            cal = mac                      # Calendrier du Mac (EventKit) : tous les comptes, rien ne sort
        elif s.calendar_source in ("auto", "ics") and s.calendar_ics_url:
            cal = ICSCalendarConnector(s)
        else:
            cal = CalendarConnector(s, google)
        self.connectors: dict[str, Connector] = {c.name: c for c in (self.bank, mail, cal, self.github)}
        self._poll_locks: dict[str, asyncio.Lock] = {}
        self.poll_status: dict[str, dict] = {}      # dernier relevé par connecteur, pour le dashboard
        self.assistant = Assistant(s, self.router, self.registry, self.actions)
        self.briefing = Briefing(s, self.db, self.router, self.ui, self.connectors)

    async def start(self) -> None:
        await self.db.create_all()
        for c in await load_mcp_connectors(self.settings.mcp_servers_file):
            self.connectors[c.name] = c
        for c in self.connectors.values():
            c.register_actions(self.registry)
        self._register_core_actions()
        self.discord.start()
        enabled = [n for n, c in self.connectors.items() if c.enabled]
        log.info("Akastan démarré — connecteurs actifs : %s ; actions : %d", enabled or "aucun",
                 len(self.registry.names()))

    async def stop(self) -> None:
        await self.discord.stop()
        for c in self.connectors.values():
            await c.aclose()
        await self.db.engine.dispose()

    async def poll(self, name: str) -> int:
        """Un battement de cœur pour un connecteur : capteur -> pipeline (+ règles)."""
        c = self.connectors[name]
        lock = self._poll_locks.setdefault(name, asyncio.Lock())   # relevé manuel + planifié en même temps
        async with lock:
            try:
                events = await c.poll()
                alerts = await self.pipeline.ingest(events)
                if c is self.bank:
                    await self.pipeline.run_treasury(self.bank.projections)
            except Exception as exc:
                self.poll_status[name] = {"at": utcnow().isoformat(), "ok": False, "error": str(exc)[:200]}
                raise
            self.poll_status[name] = {"at": utcnow().isoformat(), "ok": True, "events": len(events),
                                      "alerts": len(alerts)}
        await self.ui.send("snapshot", source=name, data=await c.snapshot())
        return len(alerts)

    def _call_deps(self, alert: Alert):
        from voice.agent import CallDeps
        s = self.settings
        weather = None
        if s.home_city:
            from connectors.weather import forecast

            def fetch(day: int) -> asyncio.Task:
                return asyncio.create_task(asyncio.to_thread(forecast, s.home_city, day, s.timezone))

            # aujourd'hui et demain sont chargés pendant la sonnerie : l'outil répond sans attendre Open-Meteo
            cache = {0: fetch(0), 1: fetch(1)}

            async def weather(day_offset: int) -> dict:
                day = max(0, min(int(day_offset), 6))
                if day not in cache or (cache[day].done() and cache[day].exception()):
                    cache[day] = fetch(day)
                return await cache[day]
        return CallDeps(alert=alert, passphrase=s.voice_passphrase, actions=self.actions, registry=self.registry,
                        ack=self.memory.ack, snooze=self.hub.snooze_call, weather=weather, timezone=s.timezone)

    async def update_wake(self) -> None:
        """Écoute du mot « Alfred » : seulement si activée, à la maison, et hors conversation."""
        if (self.settings.voice_wake_word and await self.presence.is_home() and not self.local_voice.active):
            self.wake.start()
        else:
            self.wake.stop()

    async def _on_wake(self, request: str) -> None:
        """Monsieur a dit « Alfred » : le HUD revient et Alfred répond « Oui, Monsieur ? ».

        S'il a enchaîné une demande (« Alfred, mets une tâche »), elle est traitée tout de suite.
        """
        await self.hud.status("listening", "oui, Monsieur ?")
        context = (f"Monsieur vient de vous appeler par votre nom et a enchaîné : « {request} ». Répondez à sa demande."
                   if request else
                   "Monsieur vient de vous appeler par votre nom, sans autre demande. Répondez exactement "
                   "« Oui, Monsieur ? » (rien d'autre), puis attendez ce qu'il souhaite.")
        await self.local_voice.start(context)

    async def on_hud_request(self, kind: str, msg: dict) -> None:
        """Geste sur le HUD : « détails » sur un panneau ou clic sur la pastille d'Alfred.

        Lance (ou arrête) la conversation d'Alfred sur le Mac.
        """
        if kind == "hud_listen":                       # clic sur la pastille / raccourci : parler à Alfred
            await self.local_voice.toggle()
        elif kind == "hud_ask":                        # « plus de détails » sur un panneau
            title = str(msg.get("title") or "ce panneau")[:80]
            await self.local_voice.start(f"Monsieur a cliqué sur le panneau « {title} » affiché sur son écran : "
                                         "donnez-lui les détails utiles en deux phrases.")

    async def call_debrief(self) -> bool:
        """Le débrief du soir : sur le Mac si Monsieur est à la maison, sinon par téléphone."""
        from voice import debrief
        alert = await debrief.build(self)
        if await self.presence.is_home():
            return await self.local_voice.start(alert=alert)
        if not self.voice.enabled or self.voice.busy:
            return False
        return await self.voice.call(alert)

    async def cloud_or_consent(self, messages: list[dict], purpose: str) -> str | None:
        """Pour les traitements de fond : tente le cloud ; si bloqué, met une demande de consentement en file."""
        try:
            return (await self.router.complete(messages, purpose=purpose, tier=Tier.CLOUD)).content
        except PrivacyBlocked:
            await self.actions.request("llm.cloud_consent", {"purpose": purpose, "messages": messages},
                                       origin="background")
            return None

    def _register_core_actions(self) -> None:
        async def cloud_consent(p: dict) -> dict:
            mode = "anonymize" if p.get("_option") == "anonymize" else "raw"
            res = await self.router.complete(p["messages"], purpose=p["purpose"], tier=Tier.CLOUD, cloud_mode=mode)
            await self.hub.dispatch(Alert(topic=f"cloud:{p['purpose']}:{hash(res.content) & 0xffff}",
                                          level=Level.DASHBOARD, title=f"Résultat cloud : {p['purpose']}",
                                          body=res.content, source="assistant", sensitivity=Sensitivity.SENSITIVE,
                                          reason=f"cloud ({mode})"))
            return {"mode": mode, "chars": len(res.content)}

        self.registry.register(ActionSpec(
            "llm.cloud_consent", "Envoi de données sensibles vers un modèle cloud.", cloud_consent, Policy.APPROVAL,
            summarize=lambda p: f"Envoyer « {p['purpose']} » (données SENSITIVE) au modèle cloud "
                                f"{self.settings.cloud_model}", expose_to_llm=False))

        async def add_task(p: dict) -> dict:
            async with self.db.session() as s:
                t = Task(title=p["title"], due=datetime.fromisoformat(p["due"]) if p.get("due") else None)
                s.add(t)
                await s.commit()
            await self.ui.send("tasks_changed")
            return {"id": t.id}

        async def list_tasks(_: dict) -> list[dict[str, Any]]:
            async with self.db.session() as s:
                rows = (await s.scalars(select(Task).where(Task.done.is_(False)))).all()
            return [{"id": t.id, "title": t.title, "due": t.due} for t in rows]

        async def dashboard_feed(_: dict) -> list[dict[str, Any]]:
            async with self.db.session() as s:
                rows = (await s.scalars(select(FeedItem).where(FeedItem.dismissed.is_(False))
                                        .order_by(FeedItem.created_at.desc()).limit(30))).all()
            return [{"level": Level(f.level).name, "source": f.source, "title": f.title} for f in rows]

        self.registry.register(ActionSpec(
            "tasks.add", "Ajouter une tâche locale.", add_task, Policy.AUTONOMOUS,
            {"type": "object", "required": ["title"], "properties": {
                "title": {"type": "string"}, "due": {"type": "string", "description": "ISO 8601"}}}))
        self.registry.register(ActionSpec("tasks.list", "Lister les tâches ouvertes.", list_tasks, Policy.AUTONOMOUS))

        async def update_task(p: dict) -> dict:
            async with self.db.session() as s:
                t = await s.get(Task, p["id"])
                if t is None:
                    return {"ok": False, "error": "tâche introuvable"}
                if p.get("title"):
                    t.title = p["title"]
                if "due" in p:
                    t.due = datetime.fromisoformat(p["due"]) if p["due"] else None
                if "done" in p:
                    t.done = bool(p["done"])
                await s.commit()
            await self.ui.send("tasks_changed")
            return {"ok": True, "id": p["id"]}

        self.registry.register(ActionSpec(
            "tasks.update", "Modifier une tâche (titre, échéance) ou la marquer faite.", update_task, Policy.AUTONOMOUS,
            {"type": "object", "required": ["id"], "properties": {
                "id": {"type": "string"}, "title": {"type": "string"},
                "due": {"type": "string", "description": "ISO 8601, vide pour retirer l'échéance"},
                "done": {"type": "boolean"}}}))
        self.registry.register(ActionSpec("alerts.recent", "Alertes récentes du dashboard.", dashboard_feed,
                                          Policy.AUTONOMOUS))
