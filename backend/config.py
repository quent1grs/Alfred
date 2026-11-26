"""Configuration centralisée (variables d'environnement préfixées AKASTAN_)."""
from __future__ import annotations

import os
from functools import lru_cache
from pathlib import Path

from dotenv import dotenv_values
from pydantic import AliasChoices, Field
from pydantic_settings import BaseSettings, SettingsConfigDict


class Settings(BaseSettings):
    model_config = SettingsConfigDict(env_prefix="AKASTAN_", env_file=".env", extra="ignore", env_ignore_empty=True)

    # --- Core ---
    database_url: str = "sqlite+aiosqlite:///./data/akastan.db"
    api_token: str = Field("change-me", description="Bearer token pour l'UI / l'API locale")
    public_base_url: str = "http://localhost:8310"  # URL publique (tunnel) pour webhooks WhatsApp/GitHub
    timezone: str = "Europe/Paris"
    user_name: str = "Quentin"

    # --- Heartbeat (minutes) ---
    poll_mail_min: int = 10
    poll_calendar_min: int = 15
    poll_github_min: int = 10
    # DSP2 : la plupart des banques limitent l'accès "non présent" à 4 appels/jour/compte.
    poll_bank_min: int = 360
    briefing_hour: int = 7
    briefing_minute: int = 30
    quiet_hours: tuple[int, int] = (23, 7)  # NOTIFY -> DASHBOARD pendant ces heures (CALL passe)

    # --- Règles finance ---
    treasury_threshold: float = 200.0
    treasury_horizon_days: int = 10
    currency: str = "EUR"

    # --- Anti-spam ---
    notify_cooldown_min: int = 120
    call_cooldown_min: int = 30

    # --- IA ---
    vigile_model: str = "ollama_chat/qwen3:8b"   # uniquement local ; 8b : 5/5 au smoke test (4b : 9/10)
    local_model: str = "ollama_chat/qwen3:8b"
    local_api_base: str = "http://localhost:11434"
    cloud_model: str = "anthropic/claude-sonnet-5-5"
    cloud_api_base: str | None = None  # renseigner pour passer par un proxy LiteLLM
    llm_timeout_s: float = 120.0
    local_think: bool = False  # mode "réflexion" (qwen3...) pour le chat local : +qualité, ~50x plus lent. Jamais pour le Vigile.
    # Politique par défaut pour SENSITIVE -> cloud : "ask" (bloque + demande) | "anonymize"
    sensitive_cloud_policy: str = "ask"

    # --- Connecteurs ---
    gocardless_secret_id: str | None = None
    gocardless_secret_key: str | None = None
    gocardless_account_ids: list[str] = []
    # Compte Gmail perso, sans Google Cloud : IMAP/SMTP + mot de passe d'application, agenda via iCal secret
    gmail_address: str | None = None
    gmail_app_password: str | None = None
    calendar_ics_url: str | None = None
    calendar_source: str = "auto"           # auto (Mac s'il est autorisé, sinon iCal, sinon Google) | mac | ics | google
    calendar_mac_exclude: list[str] = ["Birthdays", "Anniversaires"]   # calendriers du Mac ignorés
    google_token_file: Path = Path("./data/google_token.json")
    gmail_standard_senders: list[str] = ["notifications@github.com", "noreply@github.com"]
    github_token: str | None = None
    github_webhook_secret: str | None = None
    github_login: str | None = None
    mcp_servers_file: Path = Path("./mcp_servers.json")

    # --- Sorties ---
    discord_bot_token: str | None = None
    discord_user_id: int | None = None
    whatsapp_token: str | None = None
    whatsapp_phone_number_id: str | None = None
    whatsapp_to: str | None = None
    whatsapp_verify_token: str | None = None
    whatsapp_app_secret: str | None = None
    # agent vocal : appel SIP direct (Linphone, HD) puis ligne OVH en secours ; transcription et LLM en local,
    # seule la voix (texte prononcé) part chez ElevenLabs
    sip_to: str | None = None               # compte Linphone appelé en premier, ex. sip:pseudo@sip.linphone.org
    sip_media_enc: str = "sdes"             # sdes (fiable, clés dans le SIP) | dtls (clés hors SIP, instable)
    ovh_sip_login: str | None = None        # ligne SIP OVH (secours vers le portable)
    ovh_sip_password: str | None = None
    ovh_sip_domain: str | None = None
    ovh_sip_proxy: str | None = None
    ovh_number: str | None = None
    phone_to: str | None = None             # seul numéro de portable appelé (+33…)
    voice_passphrase: str | None = None     # phrase secrète à dire au début de l'appel (vérifiée en local)
    voice_debrief_time: str | None = None   # « 19:30 » : Alfred appelle chaque jour pour le débrief (désactivé si vide)
    voice_local_barge_in: bool = False      # Alfred sur le Mac : True avec un casque (sinon il s'entendrait)
    voice_local_idle_secs: int = 25         # silence après lequel la conversation sur le Mac se termine
    voice_wake_word: bool = False           # « Alfred » pour le solliciter (écoute locale, à la maison seulement)
    voice_wake_model: str = "mlx-community/whisper-small-mlx"
    voice_max_minutes: int = 10
    voice_ring_seconds: int = 45
    voice_brain: str = "local"              # local (qwen3 via Ollama) | claude (abonnement Claude) | smartagt | eden
    voice_claude_model: str = "claude-sonnet-5-5"
    smartagt_base_url: str = "https://gateway-smartagt.htlab.tech/v1"   # AI Gateway SmartAGT (compatible OpenAI)
    smartagt_api_key: str | None = None
    smartagt_model: str | None = None       # identifiant exposé « fournisseur/modèle »
    edenai_base_url: str = "https://api.edenai.run/v3/llm"               # Eden AI (compatible OpenAI)
    edenai_api_key: str | None = Field(default=None,
                                       validation_alias=AliasChoices("AKASTAN_EDENAI_API_KEY", "EDEN-AI_API_KEY"))
    edenai_model: str = "mistral/mistral-medium-latest@eu"   # Europe, conservation zéro, ~0,4 s au 1er mot
    voice_stt_after_unlock: str = "elevenlabs"   # elevenlabs (Scribe en continu) | local (Whisper tout l'appel)
    voice_stt_model: str = "mlx-community/whisper-large-v3-mlx"   # complet : plus juste que turbo, ~0,7 s de plus
    voice_tts_voice: str = "ff_siwis"       # Kokoro local, si ElevenLabs n'est pas configuré
    elevenlabs_api_key: str | None = None
    elevenlabs_voice_id: str | None = None
    elevenlabs_model: str = "eleven_flash_v2_5"
    home_city: str | None = None            # ville pour la météo (Open-Meteo : seule la ville est envoyée)
    notify_channels: list[str] = ["discord"]      # ordre de préférence : discord, whatsapp
    redact_external: bool = True                   # pas de détails SENSITIVE vers Discord/WhatsApp
    tts_url: str | None = "http://localhost:8880/v1/audio/speech"  # Kokoro-FastAPI (API OpenAI-compatible)
    tts_voice: str = "ff_siwis"


@lru_cache
def get_settings() -> Settings:
    # Les clés des fournisseurs (ANTHROPIC_API_KEY, OPENAI_API_KEY...) sont lues par LiteLLM dans os.environ.
    for key, value in dotenv_values(".env").items():
        if value and not key.startswith("AKASTAN_"):
            os.environ.setdefault(key, value)
    return Settings()
