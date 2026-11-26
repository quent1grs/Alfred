"""Synthèse vocale locale via un serveur compatible OpenAI /v1/audio/speech (Kokoro-FastAPI, Piper...).
En cas d'échec, l'UI se rabat sur la synthèse vocale du système (Web Speech API)."""
from __future__ import annotations

import logging
import uuid
from pathlib import Path

import httpx

log = logging.getLogger("akastan.tts")
AUDIO_DIR = Path("./data/audio")


async def synthesize(text: str, url: str | None, voice: str) -> str | None:
    """Retourne le nom du fichier mp3 servi sous /audio/, ou None."""
    if not url:
        return None
    try:
        async with httpx.AsyncClient(timeout=120) as http:
            r = await http.post(url, json={"model": "kokoro", "input": text, "voice": voice,
                                           "response_format": "mp3"})
            r.raise_for_status()
    except httpx.HTTPError:
        log.warning("TTS indisponible, repli sur la voix système")
        return None
    AUDIO_DIR.mkdir(parents=True, exist_ok=True)
    name = f"{uuid.uuid4().hex}.mp3"
    (AUDIO_DIR / name).write_bytes(r.content)
    return name
