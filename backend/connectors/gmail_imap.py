"""Gmail via IMAP/SMTP + mot de passe d'application (aucun projet Google Cloud requis).

Prérequis : validation en deux étapes activée, puis https://myaccount.google.com/apppasswords.
Extensions Gmail utilisées : X-GM-RAW (syntaxe de recherche Gmail), X-GM-MSGID / X-GM-THRID
(identifiants stables), X-GM-LABELS (labels). Les dossiers spéciaux (Tous les messages, Brouillons)
sont trouvés par leurs attributs SPECIAL-USE : indépendant de la langue du compte.
Lecture en BODY.PEEK : le capteur ne marque jamais un mail comme lu.
"""
from __future__ import annotations

import asyncio
import email
import imaplib
import re
import smtplib
import time
from email.message import EmailMessage
from email.policy import default as default_policy
from email.utils import make_msgid, parseaddr, parsedate_to_datetime
from html import unescape
from typing import Any

from actions.registry import ActionRegistry, ActionSpec, Policy
from config import Settings
from connectors.base import Connector
from domain import Event, Sensitivity

IMAP_HOST, SMTP_HOST = "imap.gmail.com", "smtp.gmail.com"
QUERY = "in:inbox is:unread newer_than:2d -category:promotions -category:social"
PEEK_BYTES = 65536

_LIST_RE = re.compile(rb'\((?P<flags>[^)]*)\) "(?P<delim>[^"]*)" (?P<name>.+)$')
_META_RE = {k: re.compile(p) for k, p in {
    "uid": rb"UID (\d+)", "msgid": rb"X-GM-MSGID (\d+)", "thrid": rb"X-GM-THRID (\d+)",
    "labels": rb"X-GM-LABELS \(([^)]*)\)"}.items()}
_TAGS = re.compile(r"<(script|style)[^>]*>.*?</\1>|<[^>]+>", re.S | re.I)


def _quote(s: str) -> str:
    return '"' + s.replace("\\", "\\\\").replace('"', '\\"') + '"'


def parse_special_folders(lines: list[bytes]) -> dict[str, str]:
    out = {}
    for line in lines:
        m = _LIST_RE.match(line or b"")
        if not m:
            continue
        flags = m["flags"].decode()
        name = m["name"].decode().strip()
        for use in ("\\All", "\\Drafts", "\\Sent", "\\Trash"):
            if use in flags.split():
                out[use] = name if name.startswith('"') else _quote(name)
    return out


def text_of(msg: email.message.EmailMessage, limit: int = 1500) -> str:
    part, content = None, ""
    try:
        part = msg.get_body(preferencelist=("plain", "html"))
        content = part.get_content() if part else ""
    except (KeyError, LookupError, ValueError):
        pass
    if part is not None and part.get_content_type() == "text/html":
        content = unescape(_TAGS.sub(" ", content))
    return " ".join(content.split())[:limit]


def parse_fetch(data: list[Any]) -> list[dict[str, Any]]:
    """Réponse imaplib d'un UID FETCH (méta + BODY.PEEK[]<0>) -> dicts."""
    out = []
    for item in data:
        if not isinstance(item, tuple):
            continue
        meta, raw = item
        found = {k: (r.search(meta).group(1) if r.search(meta) else b"") for k, r in _META_RE.items()}
        msg = email.message_from_bytes(raw, policy=default_policy)
        try:
            date = parsedate_to_datetime(msg["Date"]) if msg["Date"] else None
        except (TypeError, ValueError):
            date = None
        out.append({
            "uid": found["uid"].decode(), "id": found["msgid"].decode(), "thread_id": found["thrid"].decode(),
            "labels": found["labels"].decode(), "from": str(msg["From"] or ""),
            "subject": str(msg["Subject"] or "(sans objet)"), "date": date,
            "message_id_header": str(msg["Message-ID"] or ""), "references": str(msg["References"] or ""),
            "snippet": text_of(msg),
            # envoi de masse (newsletter, promo, notification automatique) : signal fiable, 0 token
            "bulk": bool(msg["List-Unsubscribe"] or msg["List-Id"]
                         or str(msg["Precedence"] or "").lower() in ("bulk", "list", "junk")),
        })
    return out


class GmailIMAPConnector(Connector):
    name = "gmail"

    def __init__(self, settings: Settings):
        self.s = settings
        self.poll_minutes = settings.poll_mail_min
        self._unread: list[dict] = []
        self._folders: dict[str, str] = {}
        self._lock = asyncio.Lock()   # une seule session IMAP à la fois

    @property
    def enabled(self) -> bool:
        return bool(self.s.gmail_address and self.s.gmail_app_password)

    # ----------------------------------------------------------- IMAP (thread)
    def _connect(self) -> imaplib.IMAP4_SSL:
        conn = imaplib.IMAP4_SSL(IMAP_HOST, timeout=30)
        conn.login(self.s.gmail_address, self.s.gmail_app_password.replace(" ", ""))
        if not self._folders:
            typ, lines = conn.list()
            self._folders = parse_special_folders(lines if typ == "OK" else [])
        return conn

    def _all_mail(self) -> str:
        return self._folders.get("\\All", '"[Gmail]/All Mail"')

    def _search(self, conn: imaplib.IMAP4_SSL, query: str, limit: int) -> list[dict]:
        typ, data = conn.uid("SEARCH", "X-GM-RAW", _quote(query))
        uids = data[0].split()[-limit:] if typ == "OK" and data and data[0] else []
        if not uids:
            return []
        typ, data = conn.uid("FETCH", b",".join(uids).decode(),
                             f"(UID X-GM-MSGID X-GM-THRID X-GM-LABELS BODY.PEEK[]<0.{PEEK_BYTES}>)")
        return sorted(parse_fetch(data if typ == "OK" else []), key=lambda m: int(m["uid"]), reverse=True)

    def _with_conn(self, fn, readonly: bool = True):
        conn = self._connect()
        try:
            conn.select(self._all_mail(), readonly=readonly)
            return fn(conn)
        finally:
            try:
                conn.logout()
            except Exception:
                pass

    async def _run(self, fn, readonly: bool = True):
        async with self._lock:
            return await asyncio.to_thread(self._with_conn, fn, readonly)

    def _uid_for(self, conn: imaplib.IMAP4_SSL, msgid: str) -> bytes:
        if not msgid.isdigit():
            raise ValueError("message_id invalide (attendu : identifiant Gmail numérique)")
        typ, data = conn.uid("SEARCH", "X-GM-MSGID", msgid)
        if typ != "OK" or not data or not data[0]:
            raise LookupError(f"message {msgid} introuvable")
        return data[0].split()[0]

    # ------------------------------------------------------------- capteur
    async def poll(self) -> list[Event]:
        msgs = await self._run(lambda c: self._search(c, QUERY, 25))
        self._unread = msgs
        events = []
        for m in msgs:
            sender = parseaddr(m["from"])[1].lower()
            events.append(Event(
                source="gmail", kind="email", external_id=m["id"], title=m["subject"], body=m["snippet"][:800],
                sensitivity=Sensitivity.STANDARD if sender in self.s.gmail_standard_senders else Sensitivity.SENSITIVE,
                topic=f"gmail:thread:{m['thread_id']}", **({"occurred_at": m["date"]} if m["date"] else {}),
                data={"from": m["from"], "bulk": m["bulk"], "public_title": "Nouveau mail important",
                      # envoi de masse non marqué « Important » par Gmail : silence sans consommer de token
                      **({"force_level": "SILENCE", "force_reason": "envoi de masse non important (Gmail)"}
                         if m["bulk"] and "Important" not in m["labels"] else {})}))
        return events

    async def snapshot(self) -> dict[str, Any]:
        return {"unread": [{"id": m["id"], "thread_id": m["thread_id"], "from": m["from"], "subject": m["subject"]}
                           for m in self._unread[:15]]}

    # ------------------------------------------------------------- actions
    def _build(self, p: dict, original: dict | None) -> EmailMessage:
        msg = EmailMessage()
        msg["From"], msg["To"], msg["Subject"] = self.s.gmail_address, p["to"], p["subject"]
        msg["Message-ID"] = make_msgid(domain=self.s.gmail_address.split("@")[-1])
        if original and original["message_id_header"]:
            msg["In-Reply-To"] = original["message_id_header"]
            msg["References"] = f"{original['references']} {original['message_id_header']}".strip()
        msg.set_content(p["body"])
        return msg

    async def _original(self, p: dict) -> dict | None:
        ref = p.get("reply_to_message_id")
        if not ref:
            return None

        def op(c: imaplib.IMAP4_SSL) -> dict | None:
            typ, data = c.uid("FETCH", self._uid_for(c, ref).decode(),
                              f"(UID X-GM-MSGID X-GM-THRID X-GM-LABELS BODY.PEEK[]<0.{PEEK_BYTES}>)")
            found = parse_fetch(data if typ == "OK" else [])
            return found[0] if found else None
        return await self._run(op)

    def register_actions(self, registry: ActionRegistry) -> None:
        mail_params = {"type": "object", "required": ["to", "subject", "body"], "properties": {
            "to": {"type": "string"}, "subject": {"type": "string"}, "body": {"type": "string"},
            "reply_to_message_id": {"type": "string", "description": "id Gmail du mail auquel on répond (même fil)"}}}

        async def search(p: dict) -> list[dict]:
            msgs = await self._run(lambda c: self._search(c, p["query"], 10))
            return [{k: m[k] for k in ("id", "thread_id", "from", "subject", "date", "snippet")} for m in msgs]

        async def label(p: dict) -> dict:
            def op(c: imaplib.IMAP4_SSL) -> dict:
                uid = self._uid_for(c, p["message_id"])
                c.uid("STORE", uid, "+X-GM-LABELS", f"({_quote(p['label'])})")
                if p.get("archive"):
                    c.uid("STORE", uid, "-X-GM-LABELS", r"(\Inbox)")
                return {"ok": True}
            return await self._run(op, readonly=False)

        async def mark_read(p: dict) -> dict:
            def op(c: imaplib.IMAP4_SSL) -> dict:
                c.uid("STORE", self._uid_for(c, p["message_id"]), "+FLAGS", r"(\Seen)")
                return {"ok": True}
            return await self._run(op, readonly=False)

        async def draft(p: dict) -> dict:
            msg = self._build(p, await self._original(p))

            def op(c: imaplib.IMAP4_SSL) -> dict:
                folder = self._folders.get("\\Drafts", '"[Gmail]/Drafts"')
                typ, _ = c.append(folder, r"(\Draft)", imaplib.Time2Internaldate(time.time()), msg.as_bytes())
                return {"ok": typ == "OK", "message_id": msg["Message-ID"]}
            return await self._run(op, readonly=False)

        async def send(p: dict) -> dict:
            msg = self._build(p, await self._original(p))

            def op() -> dict:
                with smtplib.SMTP_SSL(SMTP_HOST, 465, timeout=30) as smtp:
                    smtp.login(self.s.gmail_address, self.s.gmail_app_password.replace(" ", ""))
                    smtp.send_message(msg)   # Gmail range automatiquement une copie dans « Envoyés »
                return {"ok": True, "message_id": msg["Message-ID"]}
            return await asyncio.to_thread(op)

        msg_id = {"type": "object", "required": ["message_id"], "properties": {"message_id": {"type": "string"}}}
        registry.register(ActionSpec("gmail.search", "Chercher des mails (syntaxe de recherche Gmail).", search,
                                     Policy.AUTONOMOUS, {"type": "object", "required": ["query"],
                                                         "properties": {"query": {"type": "string"}}}))
        registry.register(ActionSpec("gmail.label", "Appliquer un label (et archiver si demandé).", label,
                                     Policy.AUTONOMOUS, {"type": "object", "required": ["message_id", "label"],
                                                         "properties": {"message_id": {"type": "string"},
                                                                        "label": {"type": "string"},
                                                                        "archive": {"type": "boolean"}}}))
        registry.register(ActionSpec("gmail.mark_read", "Marquer un mail comme lu.", mark_read, Policy.AUTONOMOUS,
                                     msg_id))
        registry.register(ActionSpec("gmail.draft", "Créer un brouillon (non envoyé).", draft, Policy.AUTONOMOUS,
                                     mail_params, lambda p: f"Brouillon à {p['to']} : {p['subject']}"))
        registry.register(ActionSpec("gmail.send", "Envoyer un mail (validation humaine requise).", send,
                                     Policy.APPROVAL, mail_params,
                                     lambda p: f"Envoyer à {p['to']} : « {p['subject']} »\n\n{p['body'][:500]}"))
