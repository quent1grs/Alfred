"""WhatsApp Cloud API : messages interactifs à boutons + vérification du webhook.

⚠️ Hors de la fenêtre de 24 h suivant ton dernier message, Meta n'autorise que des messages "template"
pré-approuvés. On tente le message interactif, puis on se rabat sur le template `template_name`
(à créer dans le Business Manager, avec 1 paramètre texte).
"""
from __future__ import annotations

import hashlib
import hmac
import logging

import httpx

log = logging.getLogger("akastan.whatsapp")
GRAPH = "https://graph.facebook.com/v21.0"


class WhatsAppNotifier:
    def __init__(self, token: str | None, phone_number_id: str | None, to: str | None,
                 app_secret: str | None, template_name: str = "akastan_alert"):
        self.token, self.phone_id, self.to = token, phone_number_id, to
        self.app_secret = app_secret
        self.template_name = template_name

    @property
    def enabled(self) -> bool:
        return bool(self.token and self.phone_id and self.to)

    async def _post(self, payload: dict) -> httpx.Response:
        async with httpx.AsyncClient(timeout=20) as http:
            return await http.post(f"{GRAPH}/{self.phone_id}/messages", json=payload,
                                   headers={"Authorization": f"Bearer {self.token}"})

    async def send(self, title: str, body: str, buttons: list[tuple[str, str]]) -> None:
        """buttons : [(label ≤ 20 car., id)] — 3 boutons maximum (limite Meta)."""
        text = f"*{title}*\n{body}"[:1024]
        if buttons:
            payload = {"messaging_product": "whatsapp", "to": self.to, "type": "interactive", "interactive": {
                "type": "button", "body": {"text": text},
                "action": {"buttons": [{"type": "reply", "reply": {"id": bid[:256], "title": label[:20]}}
                                       for label, bid in buttons[:3]]}}}
        else:
            payload = {"messaging_product": "whatsapp", "to": self.to, "type": "text", "text": {"body": text}}
        r = await self._post(payload)
        if r.status_code >= 400:
            log.warning("WhatsApp interactif refusé (%s), repli template", r.status_code)
            r = await self._post({"messaging_product": "whatsapp", "to": self.to, "type": "template",
                                  "template": {"name": self.template_name, "language": {"code": "fr"},
                                               "components": [{"type": "body", "parameters": [
                                                   {"type": "text", "text": title[:200]}]}]}})
            r.raise_for_status()

    def verify_signature(self, body: bytes, header: str | None) -> bool:
        if not self.app_secret or not header or not header.startswith("sha256="):
            return False
        expected = hmac.new(self.app_secret.encode(), body, hashlib.sha256).hexdigest()
        return hmac.compare_digest(expected, header.removeprefix("sha256="))

    def parse_button_replies(self, payload: dict) -> list[str]:
        """Retourne les ids de boutons cliqués par le destinataire autorisé uniquement."""
        ids = []
        for entry in payload.get("entry", []):
            for change in entry.get("changes", []):
                for msg in change.get("value", {}).get("messages", []):
                    if msg.get("from") != (self.to or "").lstrip("+"):
                        continue
                    reply = msg.get("interactive", {}).get("button_reply") or msg.get("button", {})
                    if reply.get("id") or reply.get("payload"):
                        ids.append(reply.get("id") or reply.get("payload"))
        return ids
