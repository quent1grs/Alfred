"""Gmail (API REST) : capteur des mails non lus + actions label / brouillon / envoi."""
from __future__ import annotations

import base64
from email.message import EmailMessage
from email.utils import parseaddr, parsedate_to_datetime
from typing import Any

import httpx

from actions.registry import ActionRegistry, ActionSpec, Policy
from config import Settings
from connectors.base import Connector
from connectors.google_auth import GoogleAuth
from domain import Event, Sensitivity

API = "https://gmail.googleapis.com/gmail/v1/users/me"
QUERY = "is:unread in:inbox newer_than:2d -category:promotions -category:social"


class GmailConnector(Connector):
    name = "gmail"

    def __init__(self, settings: Settings, auth: GoogleAuth):
        self.s = settings
        self.auth = auth
        self.poll_minutes = settings.poll_mail_min
        self.http = httpx.AsyncClient(base_url=API, timeout=30)
        self._labels: dict[str, str] = {}
        self._unread: list[dict] = []

    @property
    def enabled(self) -> bool:
        return self.auth.available

    async def _req(self, method: str, path: str, **kw: Any) -> dict:
        r = await self.http.request(method, path, headers=await self.auth.headers(), **kw)
        r.raise_for_status()
        return r.json() if r.content else {}

    async def poll(self) -> list[Event]:
        listing = await self._req("GET", "/messages", params={"q": QUERY, "maxResults": 25})
        events, unread = [], []
        for ref in listing.get("messages", []):
            m = await self._req("GET", f"/messages/{ref['id']}", params={
                "format": "metadata", "metadataHeaders": ["From", "Subject", "Date"]})
            h = {x["name"].lower(): x["value"] for x in m.get("payload", {}).get("headers", [])}
            sender = parseaddr(h.get("from", ""))[1].lower()
            sensitivity = Sensitivity.STANDARD if sender in self.s.gmail_standard_senders else Sensitivity.SENSITIVE
            item = {"id": m["id"], "thread_id": m["threadId"], "from": h.get("from", ""),
                    "subject": h.get("subject", "(sans objet)"), "snippet": m.get("snippet", "")}
            unread.append(item)
            try:
                occurred = parsedate_to_datetime(h["date"])
            except (KeyError, TypeError, ValueError):
                occurred = None
            events.append(Event(
                source="gmail", kind="email", external_id=m["id"], title=item["subject"],
                body=item["snippet"], sensitivity=sensitivity, topic=f"gmail:thread:{m['threadId']}",
                **({"occurred_at": occurred} if occurred else {}),
                data={"from": item["from"], "labels": m.get("labelIds", []),
                      "public_title": "Nouveau mail important"}))
        self._unread = unread
        return events

    async def snapshot(self) -> dict[str, Any]:
        return {"unread": [{k: v for k, v in u.items() if k != "snippet"} for u in self._unread[:15]]}

    # ---------------------------------------------------------------- actions
    async def _label_id(self, name: str) -> str:
        if not self._labels:
            data = await self._req("GET", "/labels")
            self._labels = {lb["name"]: lb["id"] for lb in data.get("labels", [])}
        if name not in self._labels:
            created = await self._req("POST", "/labels", json={"name": name})
            self._labels[name] = created["id"]
        return self._labels[name]

    @staticmethod
    def _raw(to: str, subject: str, body: str, thread_headers: dict | None = None) -> str:
        msg = EmailMessage()
        msg["To"], msg["Subject"] = to, subject
        for k, v in (thread_headers or {}).items():
            msg[k] = v
        msg.set_content(body)
        return base64.urlsafe_b64encode(msg.as_bytes()).decode()

    def register_actions(self, registry: ActionRegistry) -> None:
        mail_params = {"type": "object", "required": ["to", "subject", "body"], "properties": {
            "to": {"type": "string"}, "subject": {"type": "string"}, "body": {"type": "string"},
            "thread_id": {"type": "string", "description": "pour répondre dans un fil existant"}}}

        async def label(p: dict) -> dict:
            add = [await self._label_id(p["label"])]
            body: dict[str, Any] = {"addLabelIds": add}
            if p.get("archive"):
                body["removeLabelIds"] = ["INBOX"]
            return await self._req("POST", f"/messages/{p['message_id']}/modify", json=body)

        async def draft(p: dict) -> dict:
            message: dict[str, Any] = {"raw": self._raw(p["to"], p["subject"], p["body"])}
            if p.get("thread_id"):
                message["threadId"] = p["thread_id"]
            return await self._req("POST", "/drafts", json={"message": message})

        async def send(p: dict) -> dict:
            message: dict[str, Any] = {"raw": self._raw(p["to"], p["subject"], p["body"])}
            if p.get("thread_id"):
                message["threadId"] = p["thread_id"]
            return await self._req("POST", "/messages/send", json=message)

        async def search(p: dict) -> list[dict]:
            data = await self._req("GET", "/messages", params={"q": p["query"], "maxResults": 10})
            out = []
            for ref in data.get("messages", []):
                m = await self._req("GET", f"/messages/{ref['id']}", params={
                    "format": "metadata", "metadataHeaders": ["From", "Subject", "Date"]})
                h = {x["name"]: x["value"] for x in m["payload"].get("headers", [])}
                out.append({"id": m["id"], "thread_id": m["threadId"], **h, "snippet": m.get("snippet")})
            return out

        registry.register(ActionSpec("gmail.search", "Chercher des mails (syntaxe de recherche Gmail).", search,
                                     Policy.AUTONOMOUS, {"type": "object", "required": ["query"],
                                                         "properties": {"query": {"type": "string"}}}))
        registry.register(ActionSpec("gmail.label", "Appliquer un label (et archiver si demandé).", label,
                                     Policy.AUTONOMOUS, {"type": "object", "required": ["message_id", "label"],
                                                         "properties": {"message_id": {"type": "string"},
                                                                        "label": {"type": "string"},
                                                                        "archive": {"type": "boolean"}}}))
        registry.register(ActionSpec("gmail.draft", "Créer un brouillon (non envoyé).", draft, Policy.AUTONOMOUS,
                                     mail_params, lambda p: f"Brouillon à {p['to']} : {p['subject']}"))
        registry.register(ActionSpec("gmail.send", "Envoyer un mail (validation humaine requise).", send,
                                     Policy.APPROVAL, mail_params,
                                     lambda p: f"Envoyer à {p['to']} : « {p['subject']} »\n\n{p['body'][:500]}"))

    async def aclose(self) -> None:
        await self.http.aclose()
