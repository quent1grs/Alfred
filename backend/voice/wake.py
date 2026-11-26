"""Mot d'éveil « Alfred » : écoute locale du micro du Mac, seulement à la maison et si activée.

Tout reste sur le Mac : une détection de voix (Silero) découpe les prises de parole ; seules les courtes
phrases sont transcrites par un petit Whisper local ; rien n'est enregistré ni envoyé. Si la phrase contient
« Alfred », la conversation sur le Mac démarre avec la suite de la phrase comme première demande.
L'écoute se met en pause pendant une conversation (le micro est alors à elle) et quand Monsieur est absent.
"""
from __future__ import annotations

import asyncio
import logging
import re
import threading
import unicodedata
from difflib import SequenceMatcher
from typing import Awaitable, Callable

import numpy as np

log = logging.getLogger("akastan.wake")
RATE = 16000
CHUNK = 512                       # 32 ms, la taille attendue par Silero
MAX_PHRASE_SECS = 4.0             # une phrase d'éveil est courte : au-delà, on ne transcrit pas
WAKE = "alfred"
# Amorce donnée à Whisper. Elle ne doit pas être le seul mot « Alfred, » : le modèle le considère alors
# comme déjà transcrit et l'avale (vérifié : « Alfred, quelle heure… » -> « quelle heure… »).
WAKE_PROMPT = "Alfred, Akastan, Lyon, météo, rappelez-moi, je confirme"


def _norm(text: str) -> str:
    text = unicodedata.normalize("NFKD", text.lower())
    return "".join(c for c in text if not unicodedata.combining(c))


def wake_request(transcript: str) -> str | None:
    """None si « Alfred » n'a pas été dit ; sinon la suite de la phrase (éventuellement vide)."""
    words = re.findall(r"[a-z']+", _norm(transcript))
    for i, w in enumerate(words):
        if w == WAKE or SequenceMatcher(None, w, WAKE).ratio() >= 0.8 or (w == "al" and i + 1 < len(words)
                                                                         and words[i + 1].startswith("fred")):
            rest = re.split(r"(?i)\b(al ?fred\w*|alfrede?)\b[\s,.!?…:-]*", transcript, maxsplit=1)
            return rest[-1].strip() if len(rest) > 1 else ""
    return None


def trim_silence(audio: np.ndarray, floor: float = 0.006) -> np.ndarray:
    """Retire les blancs en tête et en queue : Whisper transcrit mieux une prise resserrée sur la parole.

    Le seuil est volontairement bas : dehors, le fond sonore est élevé et couperait sinon la voix.
    """
    if not len(audio):
        return audio
    above = np.flatnonzero(np.abs(audio) > floor)
    if not len(above):
        return audio
    return audio[max(0, above[0] - RATE // 10):min(len(audio), above[-1] + RATE // 10)]


class WakeListener:
    def __init__(self, model: str, on_wake: Callable[[str], Awaitable[None]]):
        self.model = model
        self.on_wake = on_wake
        self._thread: threading.Thread | None = None
        self._run = threading.Event()
        self._loop: asyncio.AbstractEventLoop | None = None

    @property
    def listening(self) -> bool:
        return self._run.is_set()

    def start(self) -> None:
        if self.listening:
            return
        self._loop = asyncio.get_running_loop()
        self._run.set()
        self._thread = threading.Thread(target=self._listen, name="akastan-wake", daemon=True)
        self._thread.start()
        log.info("écoute du mot « Alfred » activée")

    def stop(self) -> None:
        if self.listening:
            self._run.clear()
            log.info("écoute du mot « Alfred » en pause")

    def _listen(self) -> None:
        import mlx_whisper
        import pyaudio
        from pipecat.audio.vad.silero import SileroVADAnalyzer
        from pipecat.audio.vad.vad_analyzer import VADParams, VADState

        vad = SileroVADAnalyzer(sample_rate=RATE, params=VADParams(confidence=0.7, start_secs=0.2, stop_secs=0.5))
        vad.set_sample_rate(RATE)
        vloop = asyncio.new_event_loop()           # l'analyse de Pipecat est asynchrone : boucle propre au fil
        pa = pyaudio.PyAudio()
        stream = pa.open(format=pyaudio.paInt16, channels=1, rate=RATE, input=True, frames_per_buffer=CHUNK)
        phrase: list[bytes] = []
        speaking = False
        try:
            while self._run.is_set():
                chunk = stream.read(CHUNK, exception_on_overflow=False)
                state = vloop.run_until_complete(vad.analyze_audio(chunk))
                if state in (VADState.STARTING, VADState.SPEAKING):
                    speaking = True
                    phrase.append(chunk)
                    if len(phrase) * CHUNK / RATE > MAX_PHRASE_SECS:
                        # Prise de parole trop longue pour être une phrase d'éveil : on ne jette pas tout,
                        # « Alfred » est dans les premiers mots. On transcrit le début, puis on repart.
                        audio = np.frombuffer(b"".join(phrase), np.int16).astype(np.float32) / 32768
                        phrase, speaking = [], False
                        if self._heard(audio):
                            return
                elif speaking:                                           # fin de la prise de parole
                    audio = np.frombuffer(b"".join(phrase), np.int16).astype(np.float32) / 32768
                    phrase, speaking = [], False
                    if len(audio) < RATE * 0.3:
                        continue
                    if self._heard(audio):
                        return
        except Exception:
            log.exception("écoute du mot « Alfred » interrompue")
            self._run.clear()
        finally:
            stream.stop_stream()
            stream.close()
            pa.terminate()
            vloop.close()

    def _heard(self, audio: np.ndarray) -> bool:
        """Transcrit une prise de parole ; True si « Alfred » y était (la conversation est lancée)."""
        import mlx_whisper

        audio = trim_silence(audio)
        if len(audio) < RATE * 0.3:
            return False
        text = mlx_whisper.transcribe(audio, path_or_hf_repo=self.model, language="fr",
                                      temperature=0.0, initial_prompt=WAKE_PROMPT).get("text", "")
        request = wake_request(text)
        if request is None or not self._loop:
            return False
        log.info("mot « Alfred » entendu")
        self._run.clear()                               # le micro passe à la conversation
        asyncio.run_coroutine_threadsafe(self.on_wake(request), self._loop)
        return True
