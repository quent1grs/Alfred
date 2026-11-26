"""Escalade multi-canal.

DASHBOARD -> feed + WebSocket
NOTIFY    -> + Discord / WhatsApp (ordre de `notify_channels`, repli sur le suivant si échec)
CALL      -> + appel vocal SIP (si personne n'est joint : NOTIFY sur tous les canaux) + réveil de l'app desktop

Les données SENSITIVE ne partent pas en clair vers des services tiers (Discord, Meta)
quand `redact_external` est actif : seul un titre générique est envoyé, les détails restent sur le dashboard.
"""
from __future__ import annotations

import asyncio
import hashlib
import logging
from typing import TYPE_CHECKING

from sqlalchemy import select

from config import Settings
from db import AlertState, Database, FeedItem, PendingAction
from domain import Alert, Level, Sensitivity, utcnow
from outputs.desktop_ui import DesktopUI
from outputs.discord_bot import DiscordNotifier
from outputs.whatsapp import WhatsAppNotifier

if TYPE_CHECKING:
    from actions.service import ActionService
    from voice.caller import VoiceCaller
    from watcher.memory import Memory

log = logging.getLogger("akastan.hub")
SNOOZE_S = 15 * 60


class OutputHub:
    def __init__(self, settings: Settings, db: Database, ui: DesktopUI, discord: DiscordNotifier,
                 whatsapp: WhatsAppNotifier, voice: "VoiceCaller"):
        self.s = settings
        self.db = db
        self.ui = ui
        self.discord = discord
        self.whatsapp = whatsapp
        self.voice = voice
        self.memory: Memory | None = None
        self.actions: ActionService | None = None
        self._last: dict[str, Alert] = {}
        discord.on_button = lambda verb, arg: self.handle_button(verb, arg, via="discord")

    # ------------------------------------------------------------ alertes
    async def dispatch(self, alert: Alert) -> None:
        self._last[alert.topic] = alert
        item = await self._feed_upsert(alert)
        await self.ui.send("alert", item=feed_dict(item))

        if alert.level == Level.NOTIFY:
            await self._notify_external(alert)
        elif alert.level == Level.CALL:
            await self.ui.wake(alert.title)
            # l'appel (sonnerie + conversation) dure : il ne bloque pas le reste du pipeline
            asyncio.create_task(self._call_or_notify(alert))

    async def _call_or_notify(self, alert: Alert, prefix_missed: str = "📞 Appel manqué — ") -> None:
        # à la maison : Alfred le dit sur le Mac (et le montre sur le HUD) au lieu d'appeler
        presence, local = getattr(self, "presence", None), getattr(self, "local_voice", None)
        if presence and local and await presence.is_home():
            if await local.start(alert=alert):
                return
        answered = False
        if self.voice.enabled:
            try:
                answered = await self.voice.call(alert)
            except Exception:
                log.exception("appel vocal impossible")
        if not answered:
            await self._notify_external(alert, all_channels=True,
                                        prefix=prefix_missed if self.voice.enabled else "⚠️ ")

    async def snooze_call(self, topic: str, minutes: int) -> None:
        """« Rappelle-moi dans X minutes » : nouvel appel si l'alerte n'a toujours pas été acquittée."""
        async def later() -> None:
            await asyncio.sleep(minutes * 60)
            alert = self._last.get(topic)
            async with self.db.session() as s:
                st = await s.get(AlertState, topic)
            if alert and (st is None or not st.acked_level):
                await self._call_or_notify(alert)
        asyncio.create_task(later())

    def _external_text(self, alert: Alert) -> tuple[str, str]:
        if alert.sensitivity == Sensitivity.SENSITIVE and self.s.redact_external:
            return alert.public_title or f"Élément important ({alert.source})", "Détails sur le dashboard Akastan."
        return alert.title, alert.body[:1500]

    async def _ref(self, topic: str) -> str:
        """Identifiant court pour les boutons (Discord limite custom_id à 100 caractères)."""
        ref = hashlib.sha1(topic.encode()).hexdigest()[:16]
        await self.db.kv_set(f"topic_ref:{ref}", {"topic": topic})
        return ref

    async def _notify_external(self, alert: Alert, all_channels: bool = False, prefix: str = "") -> None:
        title, body = self._external_text(alert)
        ref = await self._ref(alert.topic)
        buttons = [("Compris", f"ack:{ref}", "success"), ("Rappelle-moi", f"snooze:{ref}", "secondary")]
        await self._send_channels(prefix + title, body, buttons, all_channels)

    async def _send_channels(self, title: str, body: str, buttons: list[tuple[str, str, str]],
                             all_channels: bool = False) -> bool:
        sent = False
        for channel in self.s.notify_channels:
            try:
                if channel == "discord" and self.discord.enabled:
                    await self.discord.send(title, body, buttons)
                elif channel == "whatsapp" and self.whatsapp.enabled:
                    await self.whatsapp.send(title, body, [(label, cid) for label, cid, _ in buttons])
                else:
                    continue
                sent = True
                if not all_channels:
                    return True
            except Exception:
                log.exception("canal %s en échec", channel)
        if not sent:
            log.warning("aucun canal externe disponible pour : %s", title)
        return sent

    # ---------------------------------------------------- Human-in-the-loop
    async def ask_approval(self, pending: PendingAction) -> None:
        await self.ui.send("approval", action=action_dict(pending))
        first_line = pending.summary.splitlines()[0] if pending.summary else pending.name
        body = (first_line if self.s.redact_external else pending.summary[:1500]) + "\n\nDétails sur le dashboard."
        if pending.name == "llm.cloud_consent":
            buttons = [("Anonymiser puis envoyer", f"anon:{pending.id}", "primary"),
                       ("Envoyer en clair", f"approve:{pending.id}", "danger"),
                       ("Annuler", f"reject:{pending.id}", "secondary")]
            title = "🔒 Données sensibles → cloud : feu vert requis"
        else:
            buttons = [("Valider", f"approve:{pending.id}", "success"), ("Refuser", f"reject:{pending.id}", "danger")]
            title = "Validation requise"
        await self._send_channels(title, body, buttons)

    async def action_done(self, pending: PendingAction) -> None:
        await self.ui.send("action_result", action=action_dict(pending))

    async def handle_button(self, verb: str, arg: str, via: str) -> str:
        assert self.memory is not None and self.actions is not None
        if verb in ("ack", "snooze"):
            topic = (await self.db.kv_get(f"topic_ref:{arg}")).get("topic", arg)
            if verb == "ack":
                await self.memory.ack(topic)
                await self.ui.send("acked", topic=topic)
                return "✅ Acquitté. Je ne te relance que si ça s'aggrave."
            asyncio.create_task(self._resend_later(topic))
            return "⏰ Je te relance dans 15 minutes."
        if verb == "approve":
            res = await self.actions.approve(arg, via=via)
        elif verb == "anon":
            res = await self.actions.approve(arg, via=via, option="anonymize")
        elif verb == "reject":
            res = await self.actions.reject(arg, via=via)
        else:
            return "Commande inconnue."
        return {"executed": "✅ Fait.", "failed": f"❌ Échec : {res.get('error', '')}",
                "rejected": "🚫 Annulé.", "noop": "Déjà traité ou expiré."}.get(res["status"], res["status"])

    async def _resend_later(self, topic: str) -> None:
        await asyncio.sleep(SNOOZE_S)
        alert = self._last.get(topic)
        if alert and self.memory:
            async with self.db.session() as s:
                st = await s.get(AlertState, topic)
            if st is None or not st.acked_level:
                await self._notify_external(alert, prefix="🔁 ")

    # ------------------------------------------------------------- feed
    async def _feed_upsert(self, alert: Alert) -> FeedItem:
        async with self.db.session() as s:
            item = (await s.scalars(select(FeedItem).where(FeedItem.topic == alert.topic,
                                                           FeedItem.dismissed.is_(False)))).first()
            if item is None:
                item = FeedItem(topic=alert.topic, level=int(alert.level), source=alert.source, title=alert.title,
                                body=alert.body, reason=alert.reason)
                s.add(item)
            else:
                item.level, item.title, item.body, item.reason = int(alert.level), alert.title, alert.body, alert.reason
                item.created_at = utcnow()
            await s.commit()
            return item


def feed_dict(i: FeedItem) -> dict:
    return {"id": i.id, "topic": i.topic, "level": Level(i.level).name, "source": i.source, "title": i.title,
            "body": i.body, "reason": i.reason, "created_at": i.created_at}


def action_dict(a: PendingAction) -> dict:
    params = {k: v for k, v in a.params.items() if k != "messages"}
    return {"id": a.id, "name": a.name, "summary": a.summary, "status": a.status, "params": params,
            "origin": a.origin, "created_at": a.created_at, "expires_at": a.expires_at, "result": a.result}

