"""Débrief du soir par Alfred : journée écoulée, programme de demain, tâches en attente, météo de demain.

Les éléments sont rassemblés en local (agenda iCal, base de tâches, Open-Meteo) et placés dans une « alerte »
de type débrief : comme pour une alerte, rien n'est dit avant la phrase secrète, puis le cerveau reçoit ces
éléments pour en faire un récit oral.
"""
from __future__ import annotations

import asyncio
import logging
import re
from datetime import datetime, time, timedelta
from typing import Any
from zoneinfo import ZoneInfo

from sqlalchemy import select

from db import Task
from domain import Alert, Level, Sensitivity

log = logging.getLogger("akastan.voice")
JOURS = ["lundi", "mardi", "mercredi", "jeudi", "vendredi", "samedi", "dimanche"]
MOIS = ["janvier", "février", "mars", "avril", "mai", "juin", "juillet", "août", "septembre", "octobre",
        "novembre", "décembre"]


def _when(ev: dict, tz: ZoneInfo) -> tuple[str, str]:
    """(jour ISO, heure « 14 h 30 » ou « toute la journée »)."""
    start = ev.get("start") or {}
    if start.get("dateTime"):
        dt = datetime.fromisoformat(start["dateTime"]).astimezone(tz)
        return dt.date().isoformat(), f"{dt.hour} h {dt.minute:02d}" if dt.minute else f"{dt.hour} h"
    return (start.get("date") or "")[:10], "toute la journée"


_URL = re.compile(r"\s*(\S+://\S+|www\.\S+)")


def _clean(text: str, limit: int = 70) -> str:
    """Titre lisible : sans liens, sans fioritures d'export, raccourci."""
    text = _URL.sub("", text or "").strip(" -|:")
    text = re.sub(r"\s*[-|:]\s*$", "", re.sub(r"\s{2,}", " ", text))
    return text if len(text) <= limit else text[:limit].rsplit(" ", 1)[0] + "…"


def _fmt_events(events: list[dict], day: str, tz: ZoneInfo) -> list[str]:
    out = []
    for ev in events:
        d, hour = _when(ev, tz)
        if d == day:
            where = f", à {_clean(ev['location'], 40)}" if ev.get("location") and _clean(ev["location"], 40) else ""
            out.append(f"{hour} : {_clean(ev.get('summary')) or 'sans titre'}{where}")
    return out


async def collect(app: Any) -> dict[str, Any]:
    s = app.settings
    tz = ZoneInfo(s.timezone)
    now = datetime.now(tz)
    today, tomorrow = now.date(), now.date() + timedelta(days=1)
    data: dict[str, Any] = {"maintenant": f"{JOURS[now.weekday()]} {now.day} {MOIS[now.month - 1]}, {now:%H:%M}",
                            "aujourd_hui": [], "demain": [], "taches": [], "meteo_demain": None}
    cal = app.connectors.get("calendar")
    if not (cal and cal.enabled):
        data["agenda_non_connecte"] = True
    else:
        try:
            events = await cal.list_events(datetime.combine(today, time.min, tz),
                                           datetime.combine(tomorrow, time.max, tz))
            data["aujourd_hui"] = _fmt_events(events, today.isoformat(), tz)
            data["demain"] = _fmt_events(events, tomorrow.isoformat(), tz)
        except Exception:
            log.exception("agenda indisponible pour le débrief")
            data["agenda_indisponible"] = True
    async with app.db.session() as sess:
        data["taches"] = [f"{t.title}" + (f" (pour le {t.due:%d/%m})" if hasattr(t.due, "strftime") else "")
                          for t in (await sess.scalars(select(Task).where(Task.done.is_(False)).limit(10))).all()]
    if s.home_city:
        try:
            from connectors.weather import forecast
            data["meteo_demain"] = await asyncio.to_thread(forecast, s.home_city, 1, s.timezone)
        except Exception:
            log.exception("météo indisponible pour le débrief")
    return data


def _body(d: dict[str, Any]) -> str:
    lines = [f"Nous sommes {d['maintenant']}."]
    if d.get("agenda_non_connecte"):
        lines.append("L'agenda n'est pas encore relié à Akastan : ne présume rien de son emploi du temps.")
    elif d.get("agenda_indisponible"):
        lines.append("L'agenda n'a pas pu être lu ce soir : ne présume rien de son emploi du temps.")
    else:
        lines.append("Aujourd'hui : " + ("; ".join(d["aujourd_hui"]) if d["aujourd_hui"] else "aucun rendez-vous."))
        lines.append("Demain : " + ("; ".join(d["demain"]) if d["demain"] else "aucun rendez-vous."))
    lines.append("Tâches en attente : " + ("; ".join(d["taches"]) if d["taches"] else "aucune."))
    if m := d.get("meteo_demain"):
        lines.append(f"Météo de demain à {m['ville']} : {m['temps']}, {m['min_c']} à {m['max_c']} degrés, "
                     f"pluie {m['pluie_mm']} mm.")
    return "\n".join(lines)


async def build(app: Any) -> Alert:
    d = await collect(app)
    day = datetime.now(ZoneInfo(app.settings.timezone)).date().isoformat()
    return Alert(topic=f"debrief:{day}", level=Level.CALL, source="debrief", sensitivity=Sensitivity.SENSITIVE,
                 title=f"Débrief du {d['maintenant'].split(',')[0]}", public_title="votre débrief de la journée",
                 reason="débrief du soir", body=_body(d))
