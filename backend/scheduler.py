"""Heartbeat (polling par connecteur) + cron du briefing + maintenance."""
from __future__ import annotations

import logging
from datetime import datetime, timedelta

from apscheduler.schedulers.asyncio import AsyncIOScheduler
from apscheduler.triggers.cron import CronTrigger
from apscheduler.triggers.interval import IntervalTrigger

from container import App

log = logging.getLogger("akastan.scheduler")


async def build_scheduler(app: App) -> AsyncIOScheduler:
    sched = AsyncIOScheduler(timezone=app.settings.timezone,
                             job_defaults={"coalesce": True, "max_instances": 1, "misfire_grace_time": 300})

    async def heartbeat(name: str) -> None:
        try:
            n = await app.poll(name)
            log.info("heartbeat %s : %d alerte(s)", name, n)
        except Exception:
            log.exception("heartbeat %s en échec", name)

    now = datetime.now(sched.timezone)
    for i, (name, c) in enumerate(app.connectors.items()):
        if not c.enabled:
            continue
        first = now + timedelta(seconds=10 + 15 * i)
        if name == "bank":  # quota DSP2 : on reprend le rythme du dernier appel au lieu de re-poller au démarrage
            polled_at = (await app.db.kv_get("bank:snapshot")).get("polled_at")
            if polled_at:
                first = max(first, datetime.fromtimestamp(polled_at, sched.timezone)
                            + timedelta(minutes=c.poll_minutes))
        sched.add_job(heartbeat, IntervalTrigger(minutes=c.poll_minutes), args=[name], id=f"poll:{name}",
                      next_run_time=first)

    s = app.settings
    sched.add_job(app.briefing.deliver, CronTrigger(hour=s.briefing_hour, minute=s.briefing_minute), id="briefing")
    sched.add_job(app.actions.expire_stale, IntervalTrigger(minutes=10), id="expire_actions")
    if s.voice_debrief_time and app.voice.enabled:
        hour, _, minute = s.voice_debrief_time.partition(":")
        sched.add_job(app.call_debrief, CronTrigger(hour=int(hour), minute=int(minute or 0)), id="voice_debrief")
        log.info("débrief vocal programmé chaque jour à %s", s.voice_debrief_time)
    return sched
