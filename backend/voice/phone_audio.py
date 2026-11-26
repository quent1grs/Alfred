"""Réglages audio de la ligne téléphonique (OVH, G.711 A-law 8 kHz).

Mesuré sur la ligne OVH : la réponse SDP d'OVH ne propose que PCMA (G.711 A-law, 8 kHz) et
telephone-event. Aucun G.722 n'est négocié vers un mobile. On produit donc directement du
PCM 8 kHz chez ElevenLabs (pas de MP3, pas de rééchantillonnage) et on laisse de la marge
avant l'encodage A-law.
"""
from __future__ import annotations

import numpy as np

SAMPLE_RATE = 8000                       # PCMA/8000 : format imposé par la ligne
AUDIO_CODECS = ("PCMA",)                 # A-law seul (norme France / OVH) ; G.722 absent de baresip et d'OVH
ELEVENLABS_OUTPUT_FORMAT = "pcm_8000"    # PCM 16 bits LE 8 kHz natif : aucun transcodage côté Akastan
ELEVENLABS_MODEL = "eleven_flash_v2_5"   # le plus rapide (premier son ~0,4-0,7 s)
# stabilité 0,7 : à 0,55, Flash déraillait parfois sur l'intonation
ELEVENLABS_VOICE_SETTINGS = {"stability": 0.7, "similarity_boost": 0.75, "style": 0.0,
                             "use_speaker_boost": True}
LINE_GAIN = 0.6                          # ≈ -4,4 dB de marge avant A-law
FRAME_BYTES = SAMPLE_RATE * 2 * 20 // 1000   # 20 ms = 320 octets en PCM 16 bits 8 kHz


def attenuate(pcm: bytes, gain: float = LINE_GAIN) -> bytes:
    """Applique le gain aux échantillons PCM 16 bits, avec écrêtage propre."""
    x = np.frombuffer(pcm, np.int16).astype(np.float32) * gain
    return np.clip(np.rint(x), -32768, 32767).astype(np.int16).tobytes()


def frames_20ms(pcm: bytes) -> list[bytes]:
    """Découpe en trames régulières de 20 ms (la dernière est complétée par du silence)."""
    if rem := len(pcm) % FRAME_BYTES:
        pcm += b"\x00" * (FRAME_BYTES - rem)
    return [pcm[i:i + FRAME_BYTES] for i in range(0, len(pcm), FRAME_BYTES)]
