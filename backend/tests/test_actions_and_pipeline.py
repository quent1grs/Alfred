import asyncio
import hashlib
import hmac

from actions.registry import ActionRegistry, ActionSpec, Policy
from actions.service import ActionService
from connectors.github import verify_signature
from domain import Alert, Event, Level, Sensitivity
from watcher.memory import Memory
from watcher.pipeline import Pipeline
from watcher.vigile import ItemDecision, Vigile


def make_service(db):
    calls = []

    async def handler(p):
        calls.append(p)
        await asyncio.sleep(0.01)
        return {"done": True}

    reg = ActionRegistry()
    reg.register(ActionSpec("mail.draft", "", handler, Policy.AUTONOMOUS))
    reg.register(ActionSpec("mail.send", "", handler, Policy.APPROVAL))
    reg.register(ActionSpec("cal.move", "", handler, lambda p: Policy.APPROVAL if p.get("attendees") else Policy.AUTONOMOUS))
    return ActionService(db, reg), calls


async def test_autonomous_executes_immediately(db):
    svc, calls = make_service(db)
    res = await svc.request("mail.draft", {"to": "x"})
    assert res["status"] == "executed" and len(calls) == 1


async def test_approval_waits_then_executes_once(db):
    svc, calls = make_service(db)
    res = await svc.request("mail.send", {"to": "x"})
    assert res["status"] == "pending" and calls == []
    # Discord, WhatsApp et l'UI cliquent en même temps : une seule exécution
    results = await asyncio.gather(*(svc.approve(res["id"], via=v) for v in ("discord", "whatsapp", "ui")))
    assert sorted(r["status"] for r in results) == ["executed", "noop", "noop"]
    assert len(calls) == 1


async def test_rejected_action_never_runs(db):
    svc, calls = make_service(db)
    res = await svc.request("mail.send", {"to": "x"})
    await svc.reject(res["id"], via="ui")
    assert (await svc.approve(res["id"], via="ui"))["status"] == "noop" and calls == []


async def test_dynamic_policy(db):
    svc, calls = make_service(db)
    assert (await svc.request("cal.move", {}))["status"] == "executed"
    assert (await svc.request("cal.move", {"attendees": ["a@b.c"]}))["status"] == "pending"


async def test_unknown_action_is_rejected(db):
    svc, _ = make_service(db)
    try:
        await svc.request("rm.rf", {})
    except KeyError:
        return
    raise AssertionError("une action inconnue doit lever une erreur")


class FakeVigile:
    def __init__(self, level):
        self.level, self.seen = level, []

    async def decide(self, events, ctx):
        self.seen += events
        return {e.fingerprint: ItemDecision(id="x", level=self.level, reason="r") for e in events}


class FakeHub:
    def __init__(self):
        self.sent: list[Alert] = []

    async def dispatch(self, alert):
        self.sent.append(alert)


async def test_pipeline_delta_forced_levels_and_dedup(db, settings):
    vigile, hub = FakeVigile("NOTIFY"), FakeHub()
    p = Pipeline(Memory(db, settings), vigile, hub, settings)
    events = [Event(source="gmail", kind="email", external_id="1", title="Facture"),
              Event(source="calendar", kind="conflict", external_id="c", title="Conflit",
                    data={"force_level": "DASHBOARD"})]
    await p.ingest(events)
    assert [e.external_id for e in vigile.seen] == ["1"]            # le conflit n'a coûté aucun token
    assert {a.level for a in hub.sent} == {Level.NOTIFY, Level.DASHBOARD}
    await p.ingest(events)                                            # rien de nouveau
    assert len(hub.sent) == 2 and len(vigile.seen) == 1


async def test_vigile_cannot_call_without_deadline(settings):
    class R:
        async def structured(self, messages, schema, **kw):
            return schema(decisions=[ItemDecision(id="e0", level="CALL", reason="panique")])

    v = Vigile(R(), "ollama_chat/x")
    e = Event(source="gmail", kind="email", external_id="1", title="URGENT!!!")
    d = await v.decide([e], [])
    assert d[e.fingerprint].level == "NOTIFY"


async def test_vigile_falls_back_to_dashboard_on_failure(settings):
    class R:
        async def structured(self, *a, **kw):
            raise TimeoutError

    e = Event(source="gmail", kind="email", external_id="1", title="x", sensitivity=Sensitivity.SENSITIVE)
    d = await Vigile(R(), "ollama_chat/x").decide([e], [])
    assert d[e.fingerprint].level == "DASHBOARD"


def test_github_signature():
    body = b'{"a":1}'
    sig = "sha256=" + hmac.new(b"s3cret", body, hashlib.sha256).hexdigest()
    assert verify_signature("s3cret", body, sig)
    assert not verify_signature("s3cret", body + b" ", sig)
    assert not verify_signature("s3cret", body, None)


async def test_bulk_mail_is_capped_at_dashboard(settings):
    class R:
        async def structured(self, messages, schema, **kw):
            return schema(decisions=[ItemDecision(id="e0", level="NOTIFY", reason="offre expire")])

    e = Event(source="gmail", kind="email", external_id="1", title="-50% jusqu'à minuit !", data={"bulk": True})
    d = await Vigile(R(), "ollama_chat/x").decide([e], [])
    assert d[e.fingerprint].level == "DASHBOARD"


async def test_suspicious_is_never_pinged(settings):
    class R:
        async def structured(self, messages, schema, **kw):
            return schema(decisions=[ItemDecision(id="e0", level="NOTIFY", reason="vérif", suspicious=True)])

    e = Event(source="gmail", kind="email", external_id="1", title="Votre compte sera suspendu")
    d = await Vigile(R(), "ollama_chat/x").decide([e], [])
    assert d[e.fingerprint].level == "DASHBOARD" and d[e.fingerprint].reason.startswith("⚠ suspect")
