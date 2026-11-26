from datetime import timedelta

from domain import Alert, Event, Level, Sensitivity, utcnow
from watcher.memory import Memory


def alert(level: Level, topic: str = "bank:treasury:A") -> Alert:
    return Alert(topic=topic, level=level, title="t", body="", source="bank", sensitivity=Sensitivity.SENSITIVE)


async def test_delta_only_returns_unseen(db, settings):
    m = Memory(db, settings)
    e1 = Event(source="gmail", kind="email", external_id="1", title="a")
    e2 = Event(source="gmail", kind="email", external_id="2", title="b")
    assert len(await m.filter_new([e1, e2])) == 2
    assert await m.filter_new([e1, e2]) == []
    # une révision différente = un nouvel événement
    assert len(await m.filter_new([e1.model_copy(update={"revision": "v2"})])) == 1


async def test_cooldown_downgrades_repeat_to_dashboard(db, settings):
    m = Memory(db, settings)
    now = utcnow()
    assert await m.gate(alert(Level.NOTIFY), now) == Level.NOTIFY
    assert await m.gate(alert(Level.NOTIFY), now + timedelta(minutes=5)) == Level.DASHBOARD
    after = now + timedelta(minutes=settings.notify_cooldown_min + 1)
    assert await m.gate(alert(Level.NOTIFY), after) == Level.NOTIFY


async def test_ack_silences_until_escalation(db, settings):
    m = Memory(db, settings)
    now = utcnow()
    assert await m.gate(alert(Level.NOTIFY), now) == Level.NOTIFY
    await m.ack("bank:treasury:A")
    later = now + timedelta(days=1)
    assert await m.gate(alert(Level.NOTIFY), later) == Level.SILENCE
    assert await m.gate(alert(Level.DASHBOARD), later) == Level.SILENCE
    # l'échéance devient critique -> on ré-alerte malgré l'acquittement
    assert await m.gate(alert(Level.CALL), later) == Level.CALL


async def test_escalation_bypasses_cooldown(db, settings):
    m = Memory(db, settings)
    now = utcnow()
    assert await m.gate(alert(Level.NOTIFY), now) == Level.NOTIFY
    assert await m.gate(alert(Level.CALL), now + timedelta(minutes=1)) == Level.CALL


async def test_resolve_resets_state(db, settings):
    m = Memory(db, settings)
    await m.gate(alert(Level.NOTIFY))
    await m.ack("bank:treasury:A")
    await m.resolve("bank:treasury:A")
    assert await m.gate(alert(Level.NOTIFY)) == Level.NOTIFY
