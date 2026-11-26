"""Lignes d'appel SIP (baresip via Pipecat), ouvertes le temps d'un appel seulement.

- « linphone » : appel direct vers le compte Linphone (AKASTAN_SIP_TO), audio HD Opus 48 kHz chiffré en SRTP.
  Signalisation en TCP : le baresip embarqué ne sait pas suivre les routes « sips: » que sip.linphone.org
  impose en TLS. Par défaut (AKASTAN_SIP_MEDIA_ENC=sdes), les clés SRTP voyagent dans le SIP, donc en clair
  jusqu'au serveur Linphone. « dtls » garde les clés hors du SIP, mais n'est pas fiable aujourd'hui :
  sans ICE la box bloque la poignée de main, avec ICE baresip répond mal à la renégociation de Linphone
  (setup:actpass dans une réponse) et coupe le son sortant après quelques secondes.
- « ovh » : ligne OVH enregistrée le temps de l'appel, vers le portable (AKASTAN_PHONE_TO) ; G.711 A-law
  8 kHz (seul codec proposé par OVH vers un mobile), sans chiffrement possible côté réseau téléphonique.
"""
from __future__ import annotations

from dataclasses import dataclass

import baresip.call

from config import Settings
from voice import phone_audio

STUN = "stun:stun.l.google.com:19302"


def _patch_resampler_reset() -> None:
    """Le rééchantillonneur de sortie (24 -> 48 kHz) peut rester bloqué si une interruption l'arrête en
    pleine conversion : il avale alors toute la voix suivante sans erreur. On le recrée à chaque interruption."""
    from pipecat.frames.frames import InterruptionFrame
    from pipecat.transports.sip import transport as sip_t
    out = sip_t.SIPOutputTransport
    if getattr(out, "_akastan_patched", False):
        return
    original = out.process_frame

    async def process_frame(self, frame, direction):
        await original(self, frame, direction)
        if isinstance(frame, InterruptionFrame):
            self._resampler = sip_t.create_stream_resampler(quality=sip_t._RESAMPLER_QUALITY)

    out.process_frame = process_frame
    out._akastan_patched = True


@dataclass
class Line:
    name: str
    target: str            # URI appelée : vient de la configuration, jamais du LLM
    out_sample_rate: int   # sortie de la voix (ElevenLabs produit directement ce format)
    gain: float


def _linphone_media(mode: str) -> tuple[str, ...]:
    if mode == "dtls":
        return ("mediaenc=dtls_srtp", "medianat=ice", f"stunserver={STUN}")
    return ("mediaenc=srtp-mand", "medianat=stun", f"stunserver={STUN}")


def lines(s: Settings) -> list[Line]:
    """Lignes configurées, dans l'ordre d'essai : Linphone (HD) d'abord, OVH en secours."""
    out = []
    if s.sip_to:
        uri = s.sip_to.strip()
        uri = uri if uri.startswith("sip:") else f"sip:{uri}"
        out.append(Line("linphone", f"{uri};transport=tcp", 24000, 0.85))
    if s.ovh_sip_login and s.ovh_sip_password and s.ovh_sip_domain and s.ovh_sip_proxy and s.phone_to:
        national = s.phone_to.strip().replace(" ", "").replace("+33", "0", 1)
        out.append(Line("ovh", f"sip:{national}@{s.ovh_sip_domain.strip()}", phone_audio.SAMPLE_RATE,
                        phone_audio.LINE_GAIN))
    return out


def open_transport(s: Settings, line: Line, ring_seconds: int):
    """Crée le transport SIP de la ligne ; l'appel part dès que la ligne est prête."""
    from pipecat.transports.sip.connection import SIPConnection
    from pipecat.transports.sip.transport import SIPParams, SIPTransport

    # baresip abandonne un appel non décroché après 30 s : trop court pour sortir le téléphone de sa poche
    baresip.call.Call.wait_established.__defaults__ = (float(ring_seconds),)
    _patch_resampler_reset()
    if line.name == "linphone":
        conn = SIPConnection(user="akastan", domain="akastan.invalid", transport="tcp", reg_interval=0,
                             audio_codecs=("opus/48000/2", "g722/16000/1"),
                             extra_params=_linphone_media(s.sip_media_enc))
    else:
        conn = SIPConnection(user=s.ovh_sip_login.strip(), domain=s.ovh_sip_domain.strip(),
                             password=s.ovh_sip_password, audio_codecs=phone_audio.AUDIO_CODECS,
                             extra_params=(f"outbound=sip:{s.ovh_sip_proxy.strip()};lr", "medianat=stun",
                                           f"stunserver={STUN}"))
    transport = SIPTransport(conn, SIPParams(audio_in_enabled=True, audio_out_enabled=True))
    ready = "on_connected" if line.name == "linphone" else "on_dialin_ready"   # OVH : après l'enregistrement

    @transport.event_handler(ready)
    async def _dial(t, *_):
        _, err = await t.start_dialout({"sipUri": line.target})
        if err:
            await t._call_event_handler("on_dialout_error", {"errorMsg": err})

    return transport
