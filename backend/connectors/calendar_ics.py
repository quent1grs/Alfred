"""Agenda en lecture seule via une adresse iCal (aucun projet Google Cloud requis).

Google Agenda > Paramètres > [ton agenda] > Intégrer l'agenda > « Adresse secrète au format iCal ».
Apple Calendrier (iCloud) > partager le calendrier > « Calendrier public » : lien webcal:// accepté tel quel.
Limites : lecture seule (pas de création/déplacement) et Google rafraîchit ce flux avec du retard
(de quelques minutes à quelques heures). Les événements sont convertis au format de l'API Google
pour réutiliser la détection de conflits et le snapshot de CalendarConnector.
"""
from __future__ import annotations

from datetime import date, datetime, timedelta
from typing import Any
from zoneinfo import ZoneInfo

import httpx
import icalendar
import recurring_ical_events

from actions.registry import ActionRegistry, ActionSpec, Policy
from config import Settings
from connectors.calendar import CalendarConnector


def _iso(value: date | datetime, tz: ZoneInfo) -> dict[str, str]:
    if isinstance(value, datetime):
        if value.tzinfo is None:      # heure "flottante" -> fuseau de l'utilisateur
            value = value.replace(tzinfo=tz)
        return {"dateTime": value.isoformat()}
    return {"date": value.isoformat()}


def _email(addr: Any) -> str:
    return str(addr).lower().removeprefix("mailto:")


def ics_to_events(raw: bytes, start: datetime, end: datetime, tz: ZoneInfo, me: str | None) -> list[dict]:
    cal = icalendar.Calendar.from_ical(raw)
    out = []
    for ev in recurring_ical_events.of(cal).between(start, end):
        if str(ev.get("STATUS", "")).upper() == "CANCELLED":
            continue
        dtstart = ev.decoded("DTSTART")
        dtend = ev.decoded("DTEND") if ev.get("DTEND") else dtstart + (
            ev.decoded("DURATION") if ev.get("DURATION") else timedelta(hours=1 if isinstance(dtstart, datetime) else 24))
        attendees = ev.get("ATTENDEE", [])
        attendees = attendees if isinstance(attendees, list) else [attendees]
        recurrence = ev.get("RECURRENCE-ID")
        uid = str(ev.get("UID"))
        out.append({
            # une occurrence d'une série = id distinct (uid + date)
            "id": f"{uid}@{dtstart.isoformat()}" if ev.get("RRULE") or recurrence else uid,
            "summary": str(ev.get("SUMMARY", "(sans titre)")),
            "description": str(ev.get("DESCRIPTION", "")),
            "location": str(ev.get("LOCATION", "")) or None,
            "start": _iso(dtstart, tz),
            "end": _iso(dtend, tz),
            "updated": str(ev.get("LAST-MODIFIED").dt.isoformat()) if ev.get("LAST-MODIFIED") else "",
            "transparency": "transparent" if str(ev.get("TRANSP", "")).upper() == "TRANSPARENT" else "opaque",
            "organizer": {"email": _email(ev.get("ORGANIZER", ""))},
            "attendees": [{
                "email": _email(a),
                "self": bool(me) and _email(a) == me.lower(),
                "responseStatus": {"ACCEPTED": "accepted", "DECLINED": "declined", "TENTATIVE": "tentative"}.get(
                    str(a.params.get("PARTSTAT", "")).upper(), "needsAction"),
            } for a in attendees],
        })
    return sorted(out, key=lambda e: e["start"].get("dateTime") or e["start"].get("date", ""))


class ICSCalendarConnector(CalendarConnector):
    name = "calendar"

    def __init__(self, settings: Settings):
        self.s = settings
        self.poll_minutes = settings.poll_calendar_min
        self.http = httpx.AsyncClient(timeout=30, follow_redirects=True)
        self._upcoming: list[dict] = []
        self.tz = ZoneInfo(settings.timezone)

    @property
    def enabled(self) -> bool:
        return bool(self.s.calendar_ics_url)

    async def list_events(self, start: datetime, end: datetime) -> list[dict]:
        url = self.s.calendar_ics_url.strip()
        if url.startswith("webcal://"):              # lien de partage Apple / iCloud
            url = "https://" + url.removeprefix("webcal://")
        r = await self.http.get(url, follow_redirects=True)
        r.raise_for_status()
        return ics_to_events(r.content, start, end, self.tz, self.s.gmail_address)

    def register_actions(self, registry: ActionRegistry) -> None:
        async def list_range(p: dict) -> list[dict]:
            return await self.list_events(datetime.fromisoformat(p["start"]), datetime.fromisoformat(p["end"]))

        registry.register(ActionSpec(
            "calendar.list", "Lister les événements d'une période (agenda en lecture seule).", list_range,
            Policy.AUTONOMOUS, {"type": "object", "required": ["start", "end"], "properties": {
                "start": {"type": "string", "description": "ISO 8601 avec fuseau"},
                "end": {"type": "string", "description": "ISO 8601 avec fuseau"}}}))
