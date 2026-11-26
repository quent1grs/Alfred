"""Briques vocales chargées au moment de l'appel puis libérées.

Transcription (Whisper MLX) et LLM (Ollama) restent en local. La voix est ElevenLabs si configuré
(seul le texte que dit l'agent part chez ElevenLabs), sinon Kokoro en local.
"""
from __future__ import annotations

import asyncio
import logging
import httpx
import numpy as np

from config import Settings
from voice import phone_audio
from voice.speech_fr import spoken_fr

log = logging.getLogger("akastan.voice")


def _ollama_model(name: str) -> str:
    return name.split("/", 1)[1] if name.startswith(("ollama/", "ollama_chat/")) else name


async def warm_local(s: Settings) -> None:
    """Charge Whisper en mémoire et réveille le LLM : la première réponse n'attend pas un chargement."""
    model = _ollama_model(s.local_model)

    def warm_whisper() -> None:
        import mlx_whisper   # garde le modèle en cache mémoire pour les instances créées ensuite
        mlx_whisper.transcribe(np.zeros(16000, dtype=np.float32), path_or_hf_repo=s.voice_stt_model, language="fr")

    async def warm_llm() -> None:
        async with httpx.AsyncClient(timeout=60) as c:
            await c.post(f"{s.local_api_base.rstrip('/')}/api/generate", json={"model": model, "keep_alive": "15m"})

    await asyncio.gather(asyncio.to_thread(warm_whisper), *([warm_llm()] if s.voice_brain == "local" else []))
    log.info("transcription et LLM locaux prêts (%s, %s)", s.voice_stt_model, model)


# Contexte donné à Whisper : il reconnaît mieux le vocabulaire attendu au téléphone. Jamais la phrase secrète.
STT_PROMPT = ("Conversation téléphonique en français entre Monsieur et Alfred, son majordome. Akastan, Lyon, "
              "météo, rappelez-moi, je confirme, annulez, au revoir, prélèvement, rendez-vous, courriel, tâche.")


def _whisper_with_context() -> None:
    """La version MLX de Pipecat ne transmet pas d'amorce à Whisper : on l'ajoute à l'appel."""
    import mlx_whisper
    if getattr(mlx_whisper.transcribe, "_akastan", False):
        return
    original = mlx_whisper.transcribe

    def transcribe(*args, **kwargs):
        kwargs.setdefault("initial_prompt", STT_PROMPT)
        kwargs.setdefault("condition_on_previous_text", False)   # évite qu'une erreur se propage d'un segment à l'autre
        return original(*args, **kwargs)
    transcribe._akastan = True
    mlx_whisper.transcribe = transcribe


def make_stt(s: Settings):
    """Whisper local : seul à entendre Monsieur avant la phrase secrète. Coupé ensuite si Scribe prend le relais."""
    _whisper_with_context()
    from pipecat.services.whisper.stt import WhisperSTTServiceMLX
    from pipecat.transcriptions.language import Language

    class LocalWhisper(WhisperSTTServiceMLX):
        active = True

        async def run_stt(self, audio: bytes):
            if not self.active:
                return
            async for frame in super().run_stt(audio):
                yield frame

    return LocalWhisper(settings=WhisperSTTServiceMLX.Settings(
        model=s.voice_stt_model, language=Language.FR, temperature=0.0))


STT_KEYTERMS = ["Alfred", "Akastan", "Lyon", "météo", "rappelez-moi", "je confirme", "annulez", "prélèvement",
                "rendez-vous", "courriel"]


def make_cloud_stt(s: Settings):
    """ElevenLabs Scribe en continu, après la phrase secrète seulement (AKASTAN_VOICE_STT_AFTER_UNLOCK).

    Il transcrit pendant que Monsieur parle : Alfred sait qu'on lui coupe la parole dès les premiers mots.
    Tant que `active` est faux, aucun son de Monsieur n'est envoyé (seul le silence de maintien de la connexion).
    """
    if s.voice_stt_after_unlock != "elevenlabs" or not s.elevenlabs_api_key:
        return None
    from pipecat.services.elevenlabs.stt import CommitStrategy, ElevenLabsRealtimeSTTService
    from pipecat.transcriptions.language import Language

    from pipecat.frames.frames import VADUserStoppedSpeakingFrame

    class CloudScribe(ElevenLabsRealtimeSTTService):
        active = False
        _pending = 0          # octets envoyés depuis la dernière validation

        async def run_stt(self, audio: bytes):
            if not self.active:
                yield None
                return
            self._pending += len(audio)
            async for frame in super().run_stt(audio):
                yield frame

        async def process_frame(self, frame, direction):
            # ElevenLabs ferme la session si l'on valide moins de 0,3 s d'audio : on n'envoie alors pas la validation
            if isinstance(frame, VADUserStoppedSpeakingFrame) and self._pending < 0.3 * 16000 * 2:
                await self.push_frame(frame, direction)
                return
            if isinstance(frame, VADUserStoppedSpeakingFrame):
                self._pending = 0
            await super().process_frame(frame, direction)

    return CloudScribe(api_key=s.elevenlabs_api_key, commit_strategy=CommitStrategy.MANUAL,
                       enable_logging=False,      # mode sans conservation côté ElevenLabs
                       settings=ElevenLabsRealtimeSTTService.Settings(language=Language.FR, keyterms=STT_KEYTERMS))


def make_llm(s: Settings):
    if s.voice_brain == "smartagt":
        return _smartagt_llm(s)
    if s.voice_brain == "eden":
        return _eden_llm(s)
    from pipecat.services.ollama.llm import OLLamaLLMService
    return OLLamaLLMService(base_url=f"{s.local_api_base.rstrip('/')}/v1", settings=OLLamaLLMService.Settings(
        model=_ollama_model(s.local_model), temperature=0.3, extra={"reasoning_effort": "none"}))  # qwen3 : sans « réflexion »


def _smartagt_llm(s: Settings):
    """AI Gateway SmartAGT (compatible OpenAI). Elle n'accepte que l'IPv4 et les adresses autorisées."""
    from openai import AsyncOpenAI, DefaultAsyncHttpxClient
    try:                      # le SDK OpenAI installé s'appuie sur httpx2 : son transport doit venir du même paquet
        import httpx2 as _httpx
    except ImportError:
        import httpx as _httpx
    from pipecat.services.openai.llm import OpenAILLMService

    if not (s.smartagt_api_key and s.smartagt_model):
        raise RuntimeError("AKASTAN_SMARTAGT_API_KEY et AKASTAN_SMARTAGT_MODEL sont requis")

    class GatewayLLM(OpenAILLMService):
        def create_client(self, api_key=None, base_url=None, **kwargs):
            # connexion sortante forcée en IPv4 : la passerelle refuse les clients IPv6
            # 10 s max par demande puis un nouvel essai : la passerelle reste parfois bloquée 2 min avant un 502
            return AsyncOpenAI(api_key=api_key, base_url=base_url, timeout=10.0, max_retries=1,
                               http_client=DefaultAsyncHttpxClient(
                                   transport=_httpx.AsyncHTTPTransport(local_address="0.0.0.0")))

    return GatewayLLM(api_key=s.smartagt_api_key.strip(), base_url=s.smartagt_base_url,
                      # pas de température : le modèle n'accepte que la valeur par défaut, et la passerelle
                      # répond alors 502 (page Cloudflare) au lieu de transmettre le refus d'OpenAI
                      settings=OpenAILLMService.Settings(model=s.smartagt_model.strip()))


def _eden_llm(s: Settings):
    """Eden AI (compatible OpenAI) : un modèle au choix parmi leur catalogue, par défaut Mistral Medium en Europe."""
    from pipecat.services.openai.llm import OpenAILLMService
    if not s.edenai_api_key:
        raise RuntimeError("clé Eden AI absente (AKASTAN_EDENAI_API_KEY)")
    return OpenAILLMService(api_key=s.edenai_api_key.strip(), base_url=s.edenai_base_url,
                            settings=OpenAILLMService.Settings(model=s.edenai_model))


async def make_tts(s: Settings, sample_rate: int):
    """Voix au format exact de la ligne : aucun rééchantillonnage côté Akastan."""
    # phrases entières : découper à la virgule faisait hésiter la voix aux raccords
    return await _make_tts(s, sample_rate)


async def _make_tts(s: Settings, sample_rate: int):
    from pipecat.transcriptions.language import Language

    if s.elevenlabs_api_key and s.elevenlabs_voice_id:
        from pipecat.services.elevenlabs.tts import ElevenLabsTTSService
        v = phone_audio.ELEVENLABS_VOICE_SETTINGS
        return ElevenLabsTTSService(
            api_key=s.elevenlabs_api_key, sample_rate=sample_rate,
            settings=ElevenLabsTTSService.Settings(
                voice=s.elevenlabs_voice_id.strip(), model=s.elevenlabs_model, language=Language.FR,
                stability=v["stability"], similarity_boost=v["similarity_boost"], style=v["style"],
                use_speaker_boost=v["use_speaker_boost"]),
            text_transforms=[("*", spoken_fr)])     # « -142 € » -> « moins cent quarante-deux euros »
    from pipecat.services.kokoro.tts import KokoroTTSService
    return await asyncio.to_thread(lambda: KokoroTTSService(
        settings=KokoroTTSService.Settings(voice=s.voice_tts_voice, language=Language.FR),
        text_transforms=[("*", spoken_fr)]))
