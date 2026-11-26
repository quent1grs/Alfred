# Akastan

Assistant personnel IA proactif : il surveille la banque, les mails, l'agenda et GitHub, décide **en local** s'il faut te déranger, et prépare des actions qu'il n'exécute qu'avec ton accord quand elles engagent des tiers.

```
Capteurs (0 token)             Vigile (local)               Sorties
 poll : bank 6h, mail 10',  ─►  Memory.filter_new  (delta)  ─► DASHBOARD  feed + WebSocket
        agenda 15', GitHub      règles déterministes          NOTIFY     + Discord / WhatsApp (boutons)
 webhooks : GitHub (HMAC)       ├ trésorerie, conflits agenda  CALL       + Twilio (voix) + réveil desktop
 MCP : serveurs déclarés        └ Vigile LLM local → JSON
                                Memory.gate (anti-spam/ack)
                                heures calmes
Actions ◄── chat / boutons / voix ──► ActionService : AUTONOMOUS | APPROVAL (file Human-in-the-loop)
LLM     ◄── LLMRouter : LOCAL (Ollama) | CLOUD (LiteLLM) ; SENSITIVE → cloud = bloqué sans feu vert
```

## Arborescence

```
docker-compose.yml        backend + postgres + TTS Kokoro (+ ollama / tunnel en profils)
backend/
  main.py                 FastAPI : API dashboard, /ws, webhooks GitHub/WhatsApp
  scheduler.py            heartbeat par connecteur + cron du briefing
  container.py            câblage des dépendances, actions cœur (tâches, consentement cloud)
  domain.py  db.py  config.py
  watcher/  vigile.py     décision LLM locale (Pydantic strict, garde-fous CALL, repli)
            memory.py     delta + anti-spam : cooldown, acquittement, ré-alerte si aggravation
            finance.py    prélèvements récurrents + projection de trésorerie (0 token)
            pipeline.py   capteurs → décisions → sorties
  router/   llm_router.py routage local/cloud + garde-fou SENSITIVE
            anonymizer.py pseudonymisation réversible (regex + NER locale)
  connectors/             gocardless, gmail, calendar, github, mcp_bridge
  actions/                registry (matrice d'autorisation), service (file HITL atomique)
  outputs/                hub (escalade), desktop_ui, discord_bot, whatsapp, tts
  voice/                  agent vocal téléphonique (Pipecat + SIP) : Linphone HD chiffré puis OVH, phrase secrète, Whisper/qwen3 locaux, voix ElevenLabs
  briefing.py  assistant.py  scripts/  tests/
frontend/                 Next.js (export statique) + Tauri v2 (autostart, premier plan, sortie de veille)
```

## Utilisation au quotidien

Rien ne tourne en dehors de ces commandes (pas de service au démarrage du Mac) :

```bash
./akastan start    # Ollama (si besoin) + backend : relevés, Vigile, briefing
./akastan app      # + fenêtre desktop
./akastan status   # ce qui tourne
./akastan stop     # arrête tout ce qu'Akastan a lancé
./akastan logs     # suit les logs du backend
```
Le modèle quitte la RAM 2 min après chaque tri (`OLLAMA_KEEP_ALIVE=2m`). Akastan n'est proactif que
lorsqu'il tourne : arrêté, il ne relève rien et le briefing du matin n'est pas joué.

## Installation

```bash
cp .env.example .env                       # remplir au minimum AKASTAN_API_TOKEN et POSTGRES_PASSWORD
ollama pull qwen3:8b       # macOS : Ollama en natif (Metal)

# Dev sans Docker (SQLite)
cd backend && uv sync && uv run uvicorn main:api --reload
uv run pytest                              # 27 tests : anti-spam, trésorerie, confidentialité, HITL, pipeline

# Connecteurs (une fois)
# Gmail perso : AKASTAN_GMAIL_ADDRESS + AKASTAN_GMAIL_APP_PASSWORD + AKASTAN_CALENDAR_ICS_URL dans .env
# (option Google Cloud/OAuth, agenda en écriture : uv run python -m scripts.google_auth)
uv run python -m scripts.gocardless_link institutions FR

# Desktop
cd frontend && npm install && npm run tauri dev

# Production perso
docker compose up -d --build               # + --profile tunnel pour recevoir les webhooks
```

## Garanties de conception

| Règle | Où elle est garantie |
|---|---|
| Le Vigile ne tourne qu'en local | `LLMRouter.__init__` refuse un `vigile_model` / `local_model` non local ; `structured()` force `Tier.LOCAL` |
| SENSITIVE → cloud bloqué sans feu vert | `LLMRouter.complete` : sensibilité **SENSITIVE par défaut**, lève `PrivacyBlocked` → 409 dans le chat (choix anonymiser / en clair / local) ou demande `llm.cloud_consent` en file pour les tâches de fond (dashboard + Discord) |
| Pas de détails sensibles chez Discord/Meta/Twilio | `redact_external=true` : seuls des titres génériques sortent, le détail reste sur le dashboard |
| Une action validée ne s'exécute qu'une fois | `UPDATE … WHERE status='pending'` atomique (test avec 3 clics simultanés) |
| Le LLM ne peut pas déclencher d'appel sur un coup de tête | un CALL proposé par le Vigile est rétrogradé en NOTIFY sans échéance < 6 h ; seules les règles déterministes appellent |
| Anti-répétition | sujet acquitté au niveau N → silence tant que le niveau ne dépasse pas N ; retour à la normale = état oublié |
| Tous les webhooks sont authentifiés | HMAC GitHub, `X-Hub-Signature-256` WhatsApp ; l'appel vocal est sortant uniquement (aucun port entrant ouvert) |
| Appel téléphonique sans fuite inutile | phrase secrète transcrite et vérifiée en local (Whisper) ; ensuite, par défaut, transcription en continu chez ElevenLabs Scribe (sans conservation) et voix ElevenLabs ; audio Linphone chiffré en SRTP (clés échangées dans le SIP, en clair jusqu'au serveur Linphone ; DTLS en option, instable) ; rien avant la phrase secrète, vérifiée en local et jamais transmise ; une action à valider ne passe que sur « je confirme » ; seuls `AKASTAN_SIP_TO` et `AKASTAN_PHONE_TO` peuvent être appelés ; la ligne SIP n'existe que pendant l'appel |

## Points d'attention (à lire avant de brancher les vrais comptes)

- **DSP2 = environ 4 accès par jour et par compte** sans ta présence. Le polling bancaire est donc fixé à 6 h (`AKASTAN_POLL_BANK_MIN`), et un redémarrage ne déclenche pas d'appel supplémentaire. Les « prélèvements à venir » n'existent pas dans DSP2 : ils sont déduits des opérations `pending` et des récurrences de l'historique.
- **GoCardless Bank Account Data** : vérifie que ton compte du portail est actif, car GoCardless a restreint les nouvelles inscriptions. Le connecteur est isolé ; Enable Banking ou Powens peuvent le remplacer sans toucher au reste. Le consentement expire (90 à 180 jours) : un 401/403 déclenche une alerte « reconnecte ta banque ».
- **WhatsApp** : hors de la fenêtre de 24 h, Meta n'autorise que des *templates* approuvés. Crée un template `akastan_alert` à 1 paramètre, le code s'y replie automatiquement.
- **Appel vocal** : en cas d'alerte CALL, Akastan appelle d'abord ton compte Linphone (Opus 48 kHz, chiffré en SRTP), puis ton portable par la ligne OVH si personne ne décroche (qualité téléphone, 8 kHz). Il dit « Monsieur », te vouvoie et ne donne aucun détail avant ta phrase secrète (`AKASTAN_VOICE_PASSPHRASE`) ; trois échecs coupent l'appel, et une messagerie qui décroche n'entend que le titre public. Les actions à valider s'exécutent quand tu dis « je confirme ». Personne n'est joint → notification « appel manqué » sur les autres canaux. Météo : `AKASTAN_HOME_CITY` (Open-Meteo). Un routeur avec « SIP ALG » peut bloquer les appels sortants OVH : désactive-le si l'appel ne part pas. Test réel avec une alerte fictive : `uv run python -m scripts.voice_test_call`.
- **Akastan au quotidien** : une app de barre de menu (pas d'icône dans le Dock). Rien ne s'affiche hormis le **HUD**, une couche transparente plein écran façon Jarvis qu'Alfred ouvre et ferme : panneaux en verre (agenda, météo, tâches modifiables sur place, confirmations), fermables à la croix ; les clics traversent l'écran sauf sur ses éléments. La fenêtre « Réglages d'Alfred… » (cerveau, débrief, connecteurs, ajout de serveurs MCP, journal) s'ouvre depuis la barre de menu.
- **Maison / absent** : case « À la maison » de la barre de menu (ou `POST /api/presence`). À la maison, les alertes urgentes et le débrief passent par **Alfred sur le Mac** (micro + haut-parleurs, HUD, pas de phrase secrète) ; absent, Alfred **appelle**. Par défaut : absent.
- **Parler à Alfred sur le Mac** : ⌥ Espace, clic sur la pastille du HUD, clic sur un panneau (« plus de détails »), ou le mot **« Alfred »** (`AKASTAN_VOICE_WAKE_WORD=true` : écoute locale du micro, à la maison seulement, rien n'est envoyé ni enregistré avant le mot). Sur les haut-parleurs du Mac, Alfred n'écoute pas pendant qu'il parle ; avec un casque, `AKASTAN_VOICE_LOCAL_BARGE_IN=true` permet de lui couper la parole.
- **Ports** : app 3310, backend 8310.
- **Agenda** : sur Mac, Akastan lit directement l'app Calendrier (EventKit) — tous les comptes du Mac (iCloud, Google…), en local et en lecture seule — après l'autorisation macOS (Réglages Système > Confidentialité > Calendriers, accordée à l'app qui lance Akastan). Sinon, adresse iCal (`AKASTAN_CALENDAR_ICS_URL`, Google ou lien `webcal://` Apple).
- **Débrief du soir** : avec `AKASTAN_VOICE_DEBRIEF_TIME=19:30`, Alfred appelle chaque jour pour raconter la journée, le programme du lendemain (agenda iCal), les tâches en attente et la météo de demain — toujours après la phrase secrète. À la demande : `POST /api/voice/debrief`. Aperçu sans appel : `uv run python -m scripts.voice_test_call --apercu`.
- **Transcription** : Whisper local jusqu'à la phrase secrète, puis ElevenLabs Scribe en continu (Alfred sait qu'on lui coupe la parole dès les premiers mots). `AKASTAN_VOICE_STT_AFTER_UNLOCK=local` garde Whisper pendant tout l'appel (rien ne sort, réactions plus lentes).
- **Cerveau de l'appel** : par défaut qwen3 en local. Avec `AKASTAN_VOICE_BRAIN=claude`, c'est ton abonnement Claude qui répond (SDK Claude Agent, binaire Claude Code non modifié, connexion faite par toi via `claude` puis `/login` : Akastan ne touche à aucun identifiant). Réponses plus rapides, mais les détails de l'alerte et la conversation partent chez Anthropic une fois la phrase secrète donnée (la phrase elle-même reste locale). Aucun outil de Claude Code (fichiers, shell) n'est activé, seulement ceux d'Akastan. Usage strictement personnel : les conditions d'Anthropic réservent la connexion par abonnement à un usage individuel ordinaire.
- **Webhooks entrants** : ils nécessitent une URL publique. Utilise le profil `tunnel` (Cloudflare) ; l'API, elle, reste liée à `127.0.0.1`.
- **Celery/Redis non utilisés** : un seul utilisateur, APScheduler en process suffit. LiteLLM est utilisé comme SDK ; pour passer par un proxy LiteLLM, renseigne `AKASTAN_CLOUD_API_BASE`.
- **Sortie de veille** : elle est détectée par l'écart entre l'horloge murale et l'horloge monotone (fiable sur macOS et Linux). Le briefing ne se joue qu'une fois par jour.
