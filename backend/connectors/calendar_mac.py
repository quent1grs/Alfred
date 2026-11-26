"""Agenda lu directement dans l'app Calendrier du Mac (EventKit), en lecture seule.

Tous les calendriers configurés sur le Mac (iCloud, Google, abonnements…) sont lus localement par macOS :
ni lien public, ni mot de passe. La première lecture déclenche la demande d'autorisation macOS
(Réglages Système > Confidentialité > Calendriers), attribuée à l'application qui lance Akastan.
Les événements sont convertis au format de l'API Google pour réutiliser CalendarConnector.
"""
from __future__ import annotations

import asyncio
import sys
from datetime import datetime
from typing import Any
from zoneinfo import ZoneInfo

from actions.registry import ActionRegistry, ActionSpec, Policy
from config import Settings
from connectors.calendar import CalendarConnector

FULL_ACCESS = 3          # EKAuthorizationStatusFullAccess (macOS 14+) ; 3 = « Authorized » auparavant


def _nsdate(dt: datetime):
    from Foundation import NSDate
    return NSDate.dateWithTimeIntervalSince1970_(dt.timestamp())


def _py(nsdate) -> datetime:
    return datetime.fromtimestamp(nsdate.timeIntervalSince1970())


class MacCalendarConnector(CalendarConnector):
    name = "calendar"

    def __init__(self, settings: Settings):
        self.s = settings
        self.poll_minutes = settings.poll_calendar_min
        self._upcoming: list[dict] = []
        self.tz = ZoneInfo(settings.timezone)
        self._store = None

    @property
    def enabled(self) -> bool:
        if sys.platform != "darwin":
            return False
        try:
            import EventKit
        except ImportError:
            return False
        return EventKit.EKEventStore.authorizationStatusForEntityType_(EventKit.EKEntityTypeEvent) == FULL_ACCESS

    def _events(self, start: datetime, end: datetime) -> list[dict]:
        import EventKit
        if self._store is None:
            self._store = EventKit.EKEventStore.alloc().init()
        excluded = {x.strip().lower() for x in self.s.calendar_mac_exclude}
        cals = [c for c in self._store.calendarsForEntityType_(EventKit.EKEntityTypeEvent)
                if str(c.title()).lower() not in excluded]
        pred = self._store.predicateForEventsWithStartDate_endDate_calendars_(_nsdate(start), _nsdate(end), cals)
        out: list[dict[str, Any]] = []
        for ev in self._store.eventsMatchingPredicate_(pred) or []:
            if ev.status() == EventKit.EKEventStatusCanceled:
                continue
            s_dt, e_dt = _py(ev.startDate()).astimezone(self.tz), _py(ev.endDate()).astimezone(self.tz)
            if ev.isAllDay():
                start_d, end_d = {"date": s_dt.date().isoformat()}, {"date": e_dt.date().isoformat()}
            else:
                start_d, end_d = {"dateTime": s_dt.isoformat()}, {"dateTime": e_dt.isoformat()}
            attendees = [{"email": str(a.URL().resourceSpecifier() or "").lower(), "self": bool(a.isCurrentUser())}
                         for a in (ev.attendees() or [])]
            out.append({"id": str(ev.eventIdentifier()), "summary": str(ev.title() or ""), "start": start_d,
                        "end": end_d, "location": str(ev.location() or "") or None, "attendees": attendees,
                        "calendar": str(ev.calendar().title()), "status": "confirmed"})
        out.sort(key=lambda e: e["start"].get("dateTime") or e["start"].get("date") or "")
        return out

    async def list_events(self, start: datetime, end: datetime) -> list[dict]:
        return await asyncio.to_thread(self._events, start, end)

    async def aclose(self) -> None:
        """Rien à fermer : pas de connexion réseau, macOS fournit les données."""

    def register_actions(self, registry: ActionRegistry) -> None:
        async def list_range(p: dict) -> list[dict]:
            return await self.list_events(datetime.fromisoformat(p["start"]), datetime.fromisoformat(p["end"]))

        registry.register(ActionSpec(
            "calendar.list", "Lister les événements d'une période (agenda du Mac, lecture seule).", list_range,
            Policy.AUTONOMOUS, {"type": "object", "required": ["start", "end"], "properties": {
                "start": {"type": "string", "description": "ISO 8601 avec fuseau"},
                "end": {"type": "string", "description": "ISO 8601 avec fuseau"}}}))
