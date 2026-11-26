"""Google Calendar : capteur des événements à venir, détection de conflits (0 token), création/déplacement."""
from __future__ import annotations

from datetime import datetime, timedelta
from typing import Any

import httpx

from actions.registry import ActionRegistry, ActionSpec, Policy
from config import Settings
from connectors.base import Connector
from connectors.google_auth import GoogleAuth
from domain import Event, Sensitivity, utcnow

API = "https://www.googleapis.com/calendar/v3/calendars/primary"


def _start(ev: dict) -> datetime | None:
    v = ev.get("start", {}).get("dateTime")
    return datetime.fromisoformat(v) if v else None   # les journées entières n'entrent pas en conflit


def _end(ev: dict) -> datetime | None:
    v = ev.get("end", {}).get("dateTime")
    return datetime.fromisoformat(v) if v else None


def find_conflicts(events: list[dict]) -> list[tuple[dict, dict]]:
    timed = sorted((e for e in events if _start(e) and _end(e) and e.get("transparency") != "transparent"
                    and not _declined(e)), key=_start)
    conflicts = []
    for i, a in enumerate(timed):
        for b in timed[i + 1:]:
            if _start(b) >= _end(a):
                break
            conflicts.append((a, b))
    return conflicts


def _declined(ev: dict) -> bool:
    return any(a.get("self") and a.get("responseStatus") == "declined" for a in ev.get("attendees", []))


def _has_third_parties(ev: dict) -> bool:
    return any(not a.get("self") and not a.get("resource") for a in ev.get("attendees", []))


class CalendarConnector(Connector):
    name = "calendar"

    def __init__(self, settings: Settings, auth: GoogleAuth):
        self.s = settings
        self.auth = auth
        self.poll_minutes = settings.poll_calendar_min
        self.http = httpx.AsyncClient(base_url=API, timeout=30)
        self._upcoming: list[dict] = []

    @property
    def enabled(self) -> bool:
        return self.auth.available

    async def _req(self, method: str, path: str, **kw: Any) -> dict:
        r = await self.http.request(method, path, headers=await self.auth.headers(), **kw)
        r.raise_for_status()
        return r.json() if r.content else {}

    async def list_events(self, start: datetime, end: datetime) -> list[dict]:
        data = await self._req("GET", "/events", params={
            "timeMin": start.isoformat(), "timeMax": end.isoformat(), "singleEvents": "true",
            "orderBy": "startTime", "maxResults": 100})
        return [e for e in data.get("items", []) if e.get("status") != "cancelled"]

    async def poll(self) -> list[Event]:
        now = utcnow()
        items = await self.list_events(now, now + timedelta(days=3))
        self._upcoming = items
        events = []
        for e in items:
            start = _start(e)
            events.append(Event(
                source="calendar", kind="event", external_id=e["id"], revision=e.get("updated", ""),
                title=e.get("summary", "(sans titre)"), body=(e.get("description") or "")[:500],
                deadline=start, sensitivity=Sensitivity.SENSITIVE, topic=f"calendar:event:{e['id']}",
                data={"attendees": len(e.get("attendees", [])), "organizer": e.get("organizer", {}).get("email"),
                      "public_title": "Changement dans l'agenda"}))
        for a, b in find_conflicts(items):
            soon = _start(b) - now < timedelta(hours=24)
            events.append(Event(
                source="calendar", kind="conflict", external_id=f"{a['id']}|{b['id']}",
                revision=f"{a.get('updated')}|{b.get('updated')}",
                title=f"Conflit : « {a.get('summary')} » et « {b.get('summary')} » ({_start(b):%d/%m %H:%M})",
                deadline=_start(a), sensitivity=Sensitivity.SENSITIVE,
                data={"force_level": "NOTIFY" if soon else "DASHBOARD", "public_title": "Conflit d'agenda"}))
        return events

    async def snapshot(self) -> dict[str, Any]:
        return {"upcoming": [
            {"id": e["id"], "title": e.get("summary"), "start": e.get("start"), "end": e.get("end"),
             "location": e.get("location"), "link": e.get("hangoutLink") or e.get("htmlLink"),
             "attendees": len(e.get("attendees", []))}
            for e in self._upcoming]}

    def register_actions(self, registry: ActionRegistry) -> None:
        async def create(p: dict) -> dict:
            body = {"summary": p["title"], "start": {"dateTime": p["start"]}, "end": {"dateTime": p["end"]},
                    "description": p.get("description", ""),
                    "attendees": [{"email": a} for a in p.get("attendees", [])]}
            return await self._req("POST", "/events", json=body,
                                   params={"sendUpdates": "all" if p.get("attendees") else "none"})

        def create_policy(p: dict) -> Policy:
            return Policy.APPROVAL if p.get("attendees") else Policy.AUTONOMOUS

        async def move(p: dict) -> dict:
            ev = await self._req("GET", f"/events/{p['event_id']}")
            return await self._req("PATCH", f"/events/{p['event_id']}",
                                   json={"start": {"dateTime": p["start"]}, "end": {"dateTime": p["end"]}},
                                   params={"sendUpdates": "all" if _has_third_parties(ev) else "none"})

        async def move_policy(p: dict) -> Policy:
            ev = await self._req("GET", f"/events/{p['event_id']}")
            return Policy.APPROVAL if _has_third_parties(ev) else Policy.AUTONOMOUS

        async def list_range(p: dict) -> list[dict]:
            return await self.list_events(datetime.fromisoformat(p["start"]), datetime.fromisoformat(p["end"]))

        rng = {"type": "object", "required": ["start", "end"],
               "properties": {"start": {"type": "string", "description": "ISO 8601 avec fuseau"},
                              "end": {"type": "string", "description": "ISO 8601 avec fuseau"}}}
        registry.register(ActionSpec("calendar.list", "Lister les événements d'une période.", list_range,
                                     Policy.AUTONOMOUS, rng))
        registry.register(ActionSpec(
            "calendar.create", "Créer un événement (validation si invités).", create, create_policy,
            {"type": "object", "required": ["title", "start", "end"], "properties": {
                **rng["properties"], "title": {"type": "string"}, "description": {"type": "string"},
                "attendees": {"type": "array", "items": {"type": "string"}}}},
            lambda p: f"Créer « {p['title']} » {p['start']} → {p['end']}"
                      + (f" avec {', '.join(p['attendees'])}" if p.get("attendees") else "")))
        registry.register(ActionSpec(
            "calendar.move", "Déplacer un événement (validation si des tiers sont invités).", move, move_policy,
            {"type": "object", "required": ["event_id", "start", "end"],
             "properties": {**rng["properties"], "event_id": {"type": "string"}}},
            lambda p: f"Déplacer l'événement {p['event_id']} à {p['start']} → {p['end']}"))

    async def aclose(self) -> None:
        await self.http.aclose()
