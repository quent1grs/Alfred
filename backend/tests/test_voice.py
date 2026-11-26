from config import Settings
from voice.passphrase import MAX_TRIES, PassphraseCheck, matches
from voice.phone_audio import FRAME_BYTES, attenuate, frames_20ms


def test_passphrase_tolerates_transcription_noise():
    secret = "Le hibou chante à minuit"
    assert matches("le hibou chante a minuit", secret)
    assert matches("Euh… le hibou chante à minuit !", secret)          # mots autour, ponctuation
    assert matches("le hiboux chante à minuit", secret)                # petite erreur de Whisper
    assert not matches("le chat dort à midi", secret)
    assert not matches("", secret) and not matches("le hibou", secret)


def test_passphrase_locks_and_ignores_hello():
    p = PassphraseCheck("le hibou chante à minuit")
    assert p.hear("Allô ?") == "ignore" and p.tries == 0
    results = [p.hear("je ne sais plus du tout") for _ in range(MAX_TRIES)]
    assert results == ["bad"] * (MAX_TRIES - 1) + ["locked"] and not p.unlocked
    q = PassphraseCheck("le hibou chante à minuit")
    assert q.hear("le hibou chante à minuit") == "ok" and q.unlocked
    assert PassphraseCheck(None).hear("n'importe quoi") == "no_secret"


def test_voice_confirmation_phrases():
    from voice.agent import CANCEL_RE, CONFIRM_RE
    assert CONFIRM_RE.search("Oui, je confirme.") and CONFIRM_RE.search("je le confirme")
    assert not CONFIRM_RE.search("je ne sais pas, attendez")
    assert CANCEL_RE.search("Non, annulez") and not CANCEL_RE.search("oui allez-y")


def test_line_audio_gain_and_framing():
    import numpy as np
    loud = np.array([32767, -32768, 1000], np.int16).tobytes()
    out = np.frombuffer(attenuate(loud, 0.6), np.int16)
    assert list(out) == [19660, -19661, 600]
    assert all(len(f) == FRAME_BYTES == 320 for f in frames_20ms(b"\x01" * 700))


def test_lines_order_and_targets_come_from_config_only():
    from voice.sip_call import lines
    s = Settings(sip_to="moi@sip.linphone.org", ovh_sip_login="0033972000000", ovh_sip_password="x",
                 ovh_sip_domain="sip-domain.io", ovh_sip_proxy="p.sip-proxy.io", phone_to="+33 6 12 34 56 78")
    ls = lines(s)
    assert [x.name for x in ls] == ["linphone", "ovh"]
    assert ls[0].target == "sip:moi@sip.linphone.org;transport=tcp" and ls[0].out_sample_rate == 24000
    assert ls[1].target == "sip:0612345678@sip-domain.io" and ls[1].out_sample_rate == 8000
    assert lines(Settings(sip_to=None, phone_to=None)) == []


def test_spoken_french_keeps_the_minus_sign():
    from voice.speech_fr import to_spoken
    assert to_spoken("Solde projeté à -142 € le 27/11") == \
        "Solde projeté à moins cent quarante-deux euros le 27 novembre"
    assert to_spoken("Free 34,99 € le 1/12") == "Free trente-quatre euros quatre-vingt-dix-neuf le premier décembre"
    assert to_spoken("solde : −1 250,5 €") == "solde : moins mille deux cent cinquante euros cinquante"
    assert to_spoken("il fait -3 degrés, voir le dashboard") == "il fait moins 3 degrés, voir le tableau de bord"
    assert to_spoken("le 31/02 et 12/30") == "le 31/02 et 12/30"     # dates impossibles laissées telles quelles


def test_ack_phrases():
    from voice.agent import ACK_RE
    assert ACK_RE.search("Merci, c'est compris, je m'en occupe. Au revoir.")
    assert ACK_RE.search("ok je gère")
    assert not ACK_RE.search("Rappelez-moi dans une heure")


def test_goodbye_phrases_do_not_fire_on_greetings():
    from voice.agent import BYE_RE
    assert BYE_RE.search("Merci, au revoir")
    assert BYE_RE.search("Bonne soirée Akastan")
    assert not BYE_RE.search("Salut, c'est quoi le problème ?")
    assert not BYE_RE.search("Rappelle-moi à plus tard")


def test_fillers_only_for_slow_tools():
    from voice.agent import filler_for
    from voice.agent import _FILLERS
    assert filler_for("meteo") in _FILLERS["meteo"]
    assert filler_for("mcp__akastan__gmail__search") in _FILLERS["gmail"]
    assert filler_for("raccrocher") is None and filler_for("mcp__akastan__acquitter") is None


def test_gate_answers_once_per_utterance_before_passphrase():
    import asyncio
    from pipecat.frames.frames import TTSSpeakFrame
    from voice.agent import CallDeps, Gate

    async def run():
        async def noop(*a): pass
        from types import SimpleNamespace
        alert = SimpleNamespace(topic="t", title="x", reason="", body="", public_title="Alerte test", source="test")
        d = CallDeps(alert=alert, passphrase="le hibou chante à minuit", actions=None, registry=None, ack=noop, snooze=noop)
        g, said = Gate(d, []), []

        async def push(frame, direction=None):
            if isinstance(frame, TTSSpeakFrame):
                said.append(frame.text)
        g.push_frame = push
        await g._passphrase("je voudrais savoir ce qui se passe")
        await g._passphrase("avec mon compte en banque")          # même prise de parole, coupée en deux
        assert len(said) == 1 and g.check.tries == 1
        await g._passphrase("le hibou chante à minuit")            # la phrase secrète passe même juste après
        assert g.check.unlocked
    asyncio.run(run())


def test_whisper_ghost_phrases_are_filtered():
    from voice.agent import GHOST_RE
    for ghost in ["Sous-titrage ST' 501", "Sous-titres réalisés par la communauté d'Amara.org", "Merci.", " Musique "]:
        assert GHOST_RE.search(ghost), ghost
    for real in ["Merci, au revoir", "Quelle est la météo de demain ?", "Rappelez-moi dans une heure"]:
        assert not GHOST_RE.search(real), real


def test_stage_directions_are_never_spoken():
    from voice.speech_fr import to_spoken
    assert to_spoken("À votre service. *raccrocher*").strip() == "À votre service."
    assert to_spoken("Un instant [pause] je regarde.") == "Un instant  je regarde."


def test_greeting_is_drawn_once_per_call_and_only_public():
    from types import SimpleNamespace
    from voice.agent import CallDeps, greeting_text
    async def noop(*a): pass
    alert = SimpleNamespace(topic="t", title="Solde -142 € (secret)", public_title="Alerte banque", source="banque")
    d = CallDeps(alert=alert, passphrase="x", actions=None, registry=None, ack=noop, snooze=noop)
    g = greeting_text(d)
    assert g == greeting_text(d) and "Alerte banque" in g and "142" not in g and "phrase secrète" in g


def test_cloud_transcription_sends_nothing_before_passphrase():
    import asyncio
    from config import Settings
    from voice.services import make_cloud_stt

    stt = make_cloud_stt(Settings(elevenlabs_api_key="test", voice_stt_after_unlock="elevenlabs"))
    sent = []

    class FakeSocket:
        state = __import__("websockets").protocol.State.OPEN
        async def send(self, msg): sent.append(msg)

    stt._websocket = FakeSocket()

    async def run():
        async for _ in stt.run_stt(b"\x01\x00" * 1600):     # verrouillé : la voix de Monsieur ne part pas
            pass
        assert sent == []
        stt.active = True
        async for _ in stt.run_stt(b"\x01\x00" * 1600):
            pass
        assert len(sent) == 1
    asyncio.run(run())
    assert make_cloud_stt(Settings(elevenlabs_api_key="test", voice_stt_after_unlock="local")) is None


def test_passphrase_transcript_is_rewritten_never_forwarded():
    import asyncio
    from types import SimpleNamespace
    from pipecat.frames.frames import TranscriptionFrame
    from voice.agent import NOTE_PREFIX, CallDeps, Gate

    async def run():
        async def noop(*a): pass
        alert = SimpleNamespace(topic="t", title="Solde", reason="r", body="b", public_title="Alerte", source="banque")
        d = CallDeps(alert=alert, passphrase="le hibou chante à minuit", actions=None, registry=None, ack=noop, snooze=noop)
        g, out = Gate(d, []), []

        async def push(frame, direction=None):
            out.append(frame)
        g.push_frame = push
        f = TranscriptionFrame("le hibou chante à minuit", "u", "2026")
        await g._passphrase(f.text, f)
        texts = [x.text for x in out if isinstance(x, TranscriptionFrame)]
        assert d.unlocked.is_set() and len(texts) == 1
        assert texts[0].startswith(NOTE_PREFIX) and "hibou" not in texts[0]     # le tour se referme, sans la phrase
    asyncio.run(run())


def test_debrief_never_claims_an_empty_day_when_agenda_is_missing():
    from voice.debrief import _body
    base = {"maintenant": "mercredi 25 novembre, 19:30", "aujourd_hui": [], "demain": [], "taches": [], "meteo_demain": None}
    assert "pas encore relié" in _body({**base, "agenda_non_connecte": True})
    assert "aucun rendez-vous" not in _body({**base, "agenda_non_connecte": True})
    assert "pas pu être lu" in _body({**base, "agenda_indisponible": True})
    full = _body({**base, "demain": ["9 h : Dentiste, à Lyon"]})
    assert "Demain : 9 h : Dentiste" in full and "Aujourd'hui : aucun rendez-vous." in full


def test_debrief_titles_drop_links_and_long_tails():
    from voice.debrief import _clean
    t = "Impact & RSE M1 - Lyon | CSINFRA MAST1 - Activités Moodle : https://moodle.learn.ynov.com/course/view.php?id=1 - E-learning"
    out = _clean(t)
    assert "http" not in out and len(out) <= 71 and out.startswith("Impact & RSE M1")


def test_hud_edit_only_touches_declared_fields_and_goes_through_actions():
    import asyncio
    from outputs.hud import Hud

    class UI:
        connected = True
        sent = []
        async def send(self, t, **p): self.sent.append(p)

    class Actions:
        calls = []
        async def request(self, name, payload, origin):
            self.calls.append((name, payload, origin)); return {"status": "done"}

    async def run():
        h, acts = Hud(UI()), Actions()
        cid = await h.card("Tâche", kind="tache", fields=[{"key": "title", "value": "Appeler la banque"}],
                           action="tasks.update", params={"id": "t1"})
        await h.apply_edit(cid, {"title": "Appeler la banque à 9 h", "id": "pirate", "done": True}, acts)
        assert acts.calls == [("tasks.update", {"id": "t1", "title": "Appeler la banque à 9 h"}, "hud")]
        assert (await h.apply_edit("inconnue", {}, acts))["status"] == "failed"
    asyncio.run(run())


def test_hud_tools_only_when_alfred_speaks_on_the_mac():
    from types import SimpleNamespace
    from voice.agent import CallDeps, call_tools
    async def noop(*a): pass
    alert = SimpleNamespace(topic="t", public_title="x", source="s")
    phone = CallDeps(alert=alert, passphrase="x", actions=None, registry=None, ack=noop, snooze=noop)
    assert not any(t.name.startswith("hud_") for t in call_tools(phone, with_akastan=False))
    home = CallDeps(alert=alert, passphrase=None, actions=None, registry=None, ack=noop, snooze=noop, hud=object())
    assert {"hud_afficher", "hud_afficher_tache", "hud_fermer"} <= {t.name for t in call_tools(home, with_akastan=False)}


def test_presence_defaults_to_away_and_persists():
    import asyncio
    from presence import Presence

    class DB:
        store = {}
        async def kv_get(self, k, default=None): return self.store.get(k, default)
        async def kv_set(self, k, v): self.store[k] = v

    async def run():
        db = DB()
        assert await Presence(db).is_home() is False          # dans le doute : on appelle
        await Presence(db).set(True)
        assert await Presence(db).is_home() is True            # relu depuis la base
    asyncio.run(run())


def test_wake_word_detection_and_request():
    from voice.wake import wake_request
    assert wake_request("Alfred, quel temps fera-t-il demain ?") == "quel temps fera-t-il demain ?"
    assert wake_request("alfred") == ""
    assert wake_request("Al fred, ajoute une tâche") is not None
    assert wake_request("Dis Alfrède, tu es là ?") is not None          # petite erreur de Whisper
    assert wake_request("J'ai parlé à Frédéric ce matin") is None
    assert wake_request("Sous-titrage ST' 501") is None


def test_settings_store_writes_env_and_keeps_secrets_out_of_mcp_json(tmp_path):
    import json
    from types import SimpleNamespace
    import settings_store as st
    env, mcp = tmp_path / ".env", tmp_path / "mcp.json"
    env.write_text("# commentaire\nAKASTAN_VOICE_BRAIN=local\nAUTRE=1\n")
    s = SimpleNamespace(voice_brain="local", voice_wake_word=False)
    st.ENV_PATH = env
    try:
        st.save_setting(s, "voice_brain", "claude")
        st.save_setting(s, "voice_wake_word", True)
        text = env.read_text()
        assert "AKASTAN_VOICE_BRAIN=claude" in text and "AKASTAN_VOICE_WAKE_WORD=true" in text
        assert "# commentaire" in text and "AUTRE=1" in text and s.voice_brain == "claude"
        import pytest
        with pytest.raises(KeyError):
            st.save_setting(s, "voice_passphrase", "x")                 # hors liste blanche
        with pytest.raises(ValueError):
            st.save_setting(s, "voice_brain", "inconnu")
        st.add_mcp(mcp, "notion", "npx", ["-y", "srv"], {"NOTION_TOKEN": "secret-123"}, ["search"], True, env)
        assert "secret-123" not in mcp.read_text() and "secret-123" in env.read_text()
        conf = json.loads(mcp.read_text())["servers"]["notion"]
        assert st.resolve_env(conf["env"], env) == {"NOTION_TOKEN": "secret-123"}
        assert st.mcp_public(mcp)[0]["env_keys"] == ["NOTION_TOKEN"]
    finally:
        st.ENV_PATH = st.Path(".env")


def test_local_conversation_never_shadows_the_opening_context():
    """Le texte d'amorce (« context ») est une chaîne : un LLMContext local du même nom l'écrasait et
    faisait planter tout démarrage de conversation sur le Mac (TypeError sur opening_note)."""
    import ast
    from pathlib import Path

    src = Path("voice/local.py").read_text()
    tree = ast.parse(src)
    fn = next(n for n in ast.walk(tree)
              if isinstance(n, ast.AsyncFunctionDef) and n.name == "_converse")
    params = {a.arg for a in fn.args.args} - {"self"}

    # noms réaffectés dans la portée de _converse elle-même (les fonctions/classes imbriquées ont la leur)
    nested = (ast.FunctionDef, ast.AsyncFunctionDef, ast.Lambda, ast.ClassDef)
    bound, stack = set(), list(fn.body)
    while stack:
        node = stack.pop()
        if isinstance(node, nested):
            continue                                   # portée séparée : ne peut pas écraser un paramètre
        if isinstance(node, ast.Name) and isinstance(node.ctx, ast.Store):
            bound.add(node.id)
        stack.extend(ast.iter_child_nodes(node))
    clashes = bound & params
    assert not clashes, f"_converse réaffecte ses paramètres : {clashes}"

    # et opening_note doit recevoir le contexte sous forme de chaîne
    assert "opening_note(context_hint(alert, context))" in src
    from voice.local import opening_note
    assert isinstance(opening_note("une amorce"), str)
    assert isinstance(opening_note(None), str)


def test_wake_never_drops_a_long_utterance_that_holds_the_name():
    """Une prise de parole de plus de 4 s était jetée en entier : « Alfred » y était pourtant.
    On transcrit désormais le début de la prise au lieu de tout perdre."""
    import ast
    from pathlib import Path

    src = Path("voice/wake.py").read_text()
    fn = next(n for n in ast.walk(ast.parse(src))
              if isinstance(n, ast.FunctionDef) and n.name == "_listen")

    # le dépassement de MAX_PHRASE_SECS doit passer par la transcription, plus par un simple abandon
    over = [n for n in ast.walk(fn)
            if isinstance(n, ast.If) and "MAX_PHRASE_SECS" in ast.unparse(n.test)]
    assert over, "le garde-fou de longueur a disparu"
    body = ast.unparse(over[0])
    assert "_heard" in body, f"la prise trop longue est encore jetée sans transcription : {body}"


def test_trim_silence_keeps_speech_and_is_safe_outdoors():
    """Dehors le fond sonore est élevé : trim_silence doit couper les blancs sans manger la voix."""
    import numpy as np
    from voice.wake import trim_silence, RATE

    leading = np.zeros(RATE // 2, dtype=np.float32)                    # 0,5 s de blanc
    speech = (0.2 * np.sin(2 * np.pi * 200 * np.arange(RATE * 2) / RATE)).astype(np.float32)  # 2 s de voix
    trailing = np.zeros(RATE // 2, dtype=np.float32)
    out = trim_silence(np.concatenate([leading, speech, trailing]))

    assert len(out) >= RATE * 2, "la voix a été rognée"
    assert len(out) < len(leading) + len(speech) + len(trailing), "les blancs n'ont pas été retirés"

    # un fond sonore de rue (~0,01) ne doit pas être pris pour du silence à couper au milieu de la voix
    noisy = (speech + 0.01 * np.random.randn(len(speech)).astype(np.float32)).astype(np.float32)
    assert len(trim_silence(noisy)) >= RATE, "trop coupé sur un signal bruité"

    assert len(trim_silence(np.zeros(1000, dtype=np.float32))) == 1000   # silence total : renvoyé tel quel
    assert len(trim_silence(np.zeros(0, dtype=np.float32))) == 0


def test_wake_prompt_never_swallows_the_name():
    """Un initial_prompt réduit à « Alfred, » fait disparaître le mot de la transcription : Whisper le
    considère comme déjà dit. Vérifié sur whisper-small : « Alfred, quelle heure… » -> « quelle heure… ».
    L'amorce doit donc énumérer plusieurs repères, jamais le seul mot d'éveil."""
    from voice.wake import WAKE, WAKE_PROMPT, wake_request

    assert WAKE_PROMPT.strip().lower() != f"{WAKE},", "l'amorce est redevenue le seul mot d'éveil"
    assert len(WAKE_PROMPT.split(",")) >= 3, "l'amorce doit contenir plusieurs repères"
    assert wake_request(WAKE_PROMPT) is not None, "l'amorce doit elle-même garder le mot d'éveil"
    # et le module doit réellement s'en servir
    from pathlib import Path
    src = Path("voice/wake.py").read_text()
    assert "initial_prompt=WAKE_PROMPT" in src
    assert 'initial_prompt="Alfred,"' not in src


def test_local_voice_does_not_answer_noise_only_turns():
    """Un bruit (toux, rue) ouvre un tour sans transcription. Le défaut de Pipecat relance alors le LLM
    pour s'excuser : cela coupe la réponse en cours et Alfred ne dit jamais rien. On exige le silence."""
    import ast
    from pathlib import Path

    src = Path("voice/local.py").read_text()
    tree = ast.parse(src)
    call = next(n for n in ast.walk(tree)
                if isinstance(n, ast.Call) and getattr(n.func, "id", "") == "LLMUserAggregatorParams")
    kws = {k.arg: k.value for k in call.keywords}
    assert "empty_user_turn" in kws, "le bruit seul redeviendrait un tour adressé au LLM"

    cfg = kws["empty_user_turn"]
    assert getattr(cfg.func, "id", "") == "EmptyUserTurnConfig"
    for k in cfg.keywords:
        assert isinstance(k.value, ast.Constant) and k.value.value is None, \
            f"{k.arg} doit rester None (silence sur un tour sans transcription)"


def test_local_voice_does_not_let_noise_interrupt_alfred():
    """La stratégie par défaut de Pipecat démarre un tour dès une activité vocale : dehors, chaque bruit
    coupait Alfred en pleine phrase. Un tour ne doit commencer que sur une transcription d'au moins deux
    mots, et les transcriptions intermédiaires ne doivent pas compter."""
    import ast
    from pathlib import Path

    src = Path("voice/local.py").read_text()
    tree = ast.parse(src)
    call = next(n for n in ast.walk(tree)
                if isinstance(n, ast.Call) and getattr(n.func, "id", "") == "LLMUserAggregatorParams")
    kws = {k.arg: k.value for k in call.keywords}
    assert "user_turn_strategies" in kws, "les stratégies de tour par défaut sont revenues (VAD seul)"

    uts = kws["user_turn_strategies"]
    assert getattr(uts.func, "id", "") == "UserTurnStrategies"
    start = next(k.value for k in uts.keywords if k.arg == "start")
    if isinstance(start, ast.Name):
        # « start » est une variable intermédiaire : on retrouve son affectation dans la même fonction
        assign = next(n for n in ast.walk(tree) if isinstance(n, ast.Assign)
                      and any(getattr(t, "id", "") == start.id for t in n.targets))
        start = assign.value
    strat = start.elts[0]
    assert getattr(strat.func, "id", "") == "MinWordsUserTurnStartStrategy"
    opts = {k.arg: k.value.value for k in strat.keywords}
    assert opts["min_words"] >= 2, "un seul mot (un bruit transcrit) suffirait à interrompre"
    assert opts["use_interim"] is False, "les transcriptions partielles ne doivent pas interrompre"

    # Monsieur doit pouvoir couper Alfred : pas de mute permanent pendant qu'il parle. Seule la première
    # phrase (le bonjour) est protégée, sinon les haut-parleurs du Mac le coupent lui-même.
    hook = next(n for n in ast.walk(tree)
                if isinstance(n, (ast.FunctionDef, ast.AsyncFunctionDef)) and n.name == "_converse")
    mute_assign = next(n for n in ast.walk(hook) if isinstance(n, ast.Assign)
                       and any(getattr(t, "id", "") == "mute" for t in n.targets))
    used = ast.unparse(mute_assign)
    assert "AlwaysUserMuteStrategy" not in used, "le micro est muet pendant tout le discours : Monsieur ne peut plus couper"
    assert "MuteUntilFirstBotCompleteUserMuteStrategy" in used
