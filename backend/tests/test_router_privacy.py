import pytest

from domain import Sensitivity
from router.anonymizer import Anonymizer
from router.llm_router import LLMResult, LLMRouter, PrivacyBlocked, Tier, is_local_endpoint


class Recorder:
    def __init__(self):
        self.calls = []

    async def __call__(self, model, messages, tier, tools, json_schema):
        self.calls.append({"model": model, "messages": messages, "tier": tier})
        return LLMResult(content=f"vu: {messages[-1]['content']}", model=model, tier=tier)


@pytest.fixture
def router(settings, monkeypatch):
    r = LLMRouter(settings)
    rec = Recorder()
    monkeypatch.setattr(r, "_call", rec)
    monkeypatch.setattr(r.anonymizer, "ner", None)
    r.rec = rec
    return r


MSG = [{"role": "user", "content": "Mon IBAN FR76 3000 6000 0112 3456 7890 189, écris à jean.dupont@mail.fr"}]


async def test_sensitive_cloud_is_blocked_by_default(router):
    with pytest.raises(PrivacyBlocked):
        await router.complete(MSG, purpose="t", tier=Tier.CLOUD)
    assert router.rec.calls == []  # rien n'est parti


async def test_sensitivity_defaults_to_sensitive(router):
    with pytest.raises(PrivacyBlocked):
        await router.complete([{"role": "user", "content": "x"}], purpose="t", tier=Tier.CLOUD)


async def test_standard_goes_to_cloud(router):
    await router.complete([{"role": "user", "content": "x"}], purpose="t", tier=Tier.CLOUD,
                          sensitivity=Sensitivity.STANDARD)
    assert router.rec.calls[0]["tier"] == Tier.CLOUD


async def test_anonymize_mode_strips_then_restores(router):
    res = await router.complete(MSG, purpose="t", tier=Tier.CLOUD, cloud_mode="anonymize")
    sent = router.rec.calls[0]["messages"][-1]["content"]
    assert "FR76" not in sent and "jean.dupont" not in sent and "[IBAN_1]" in sent and "[EMAIL_1]" in sent
    assert "jean.dupont@mail.fr" in res.content and res.anonymized


async def test_raw_mode_requires_explicit_consent(router):
    await router.complete(MSG, purpose="t", tier=Tier.CLOUD, cloud_mode="raw")
    assert "FR76" in router.rec.calls[0]["messages"][-1]["content"]


async def test_auto_never_blocks_and_stays_local_for_sensitive(router):
    big = [{"role": "user", "content": "x" * (LLMRouter.AUTO_CLOUD_CHARS + 1)}]
    res = await router.complete(big, purpose="t", tier=Tier.AUTO)
    assert res.tier == Tier.LOCAL


def test_vigile_cannot_be_configured_on_cloud(settings):
    with pytest.raises(ValueError):
        LLMRouter(settings.model_copy(update={"vigile_model": "anthropic/claude-sonnet-5-5"}))
    assert is_local_endpoint("ollama_chat/qwen3:4b", "http://localhost:11434")
    assert not is_local_endpoint("ollama_chat/qwen3:4b", "https://api.example.com")


async def test_anonymizer_is_consistent():
    texts, mapping = await Anonymizer().anonymize(["a@b.fr et a@b.fr", "appelle le 06 12 34 56 78"])
    assert texts[0] == "[EMAIL_1] et [EMAIL_1]" and "[PHONE_1]" in texts[1]
    assert Anonymizer.restore(texts[1], mapping) == "appelle le 06 12 34 56 78"
