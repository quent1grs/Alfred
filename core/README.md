# Akastan — version Rust

Deux exécutables, un seul code :

- **`akastand`, le noyau** : tourne en continu sur une machine toujours allumée (macOS, ou Linux/VPS ; jamais
  Windows). Connecteurs, Vigile (Ollama), cerveau et MCP, mémoire et journal, profils, appels Linphone/OVH,
  voix ElevenLabs, secrets.
- **`akastan`, le client** : sur chaque appareil (macOS, Windows, Linux). HUD, réglages, assistant de démarrage,
  écoute (« Alfred », fin de parole Smart Turn, transcription Whisper : la voix ne quitte pas l'appareil), voix
  d'Alfred reçue du noyau.

Liaison QUIC chiffrée et authentifiée dans les deux sens (empreintes épinglées), appairage par code à usage unique.
Pas de serveur web, pas de webview.

## Commandes

### Noyau

| Commande | Effet |
|---|---|
| `cargo run -p akastand` | démarre tous les profils et attend les appareils (`--listen 0.0.0.0:47470` par défaut) |
| `akastand pair` | code d'appairage pour un nouvel appareil (10 min, usage unique) |
| `akastand devices` | appareils appairés |
| `akastand service install` / `uninstall` | démarrage automatique (LaunchAgent macOS, systemd utilisateur Linux) ; serveur : `packaging/akastand.service` |
| `akastand --test-call[=linphone\|ovh]` | appel de test réel (Linphone, puis OVH sans réponse) |
| `akastand selftest` / `selftest net` | cerveau `claude` + pont MCP ; réseau (météo, STUN, SIP TLS vers Linphone) |
| `akastand update keygen` / `sign <manifeste>` / `check <url>` | mises à jour signées (Ed25519) |
| `akastand migrate ../backend` | reprise unique des réglages de la version Python |

### Client

| Commande | Effet |
|---|---|
| `cargo run -p akastan --bin alfred` | barre de menu et HUD ; assistant de démarrage au premier lancement (appairage automatique avec un noyau sur le même Mac) |
| `alfred pair <code> [--core hôte:port] [--new surnom]` | appairage en ligne de commande |
| `akastan medic` | Alfred Medic dans le terminal (état et latences de chaque service) |
| `akastan selftest voice fichier.wav` | chaîne d'écoute sur un enregistrement 16 kHz, sans micro |
| `akastan --demo` / `--settings` | démonstration du HUD (cartes, carte réelle, recherche, compte à rebours, boutons ; sans liaison ni écoute) ; réglages ouverts au lancement |

### Construction

| Commande | Effet |
|---|---|
| `cargo test --workspace` | tests |
| `sh packaging/make-signing-cert.sh` | une seule fois : certificat local « Akastan » (signature de l'app) |
| `cargo packager --release -p akastan` | `Alfred.app` / `.dmg` signés, noyau inclus (après `cargo install cargo-packager --locked`) |

Prérequis : Rust stable, `cmake` (whisper.cpp, Opus). Linux : paquets listés dans `.github/workflows/rust.yml`.
Variables utiles : `AKASTAN_DATA` (dossier du noyau), `AKASTAN_VAULT=file` (coffre fichier chiffré, Linux sans
bureau), `AKASTAN_LISTEN`, `AKASTAN_CLIENT_DIR` (dossier d'une instance du client), `AKASTAN_LOG`.

## Crates

| Crate | Rôle |
|---|---|
| `akastan-core` | domaine, réglages (un modèle par besoin, préréglages), profils, coffre (trousseau ou fichier chiffré), base SQLCipher, mémoire (notes datées, journal des conversations), Vigile, pipeline, actions et validation, rappels, finance, HUD |
| `akastan-brain` | fournisseurs (`claude`, compatible OpenAI, Ollama), outils et contamination, client MCP, pont MCP interne, personnalité |
| `akastan-connectors` | Gmail (IMAP IDLE + SMTP), agenda (EventKit, iCal), GoCardless, GitHub, météo, Internet (Staan, Brave, lecture de page), bourse, trajets (Nominatim + OSRM), copie dans Rappels d'Apple |
| `akastan-voice` | micro et haut-parleur, Silero + Whisper (whisper.cpp), Smart Turn (`tract`), ElevenLabs (flux WebSocket) et Scribe, écoute de l'appareil, SIP (rsipstack), RTP/SRTP/Opus |
| `akastan-link` | protocole noyau ↔ clients, QUIC, identités et appairage, mises à jour signées |
| `akastan-ui` | GPUI : HUD composé par Alfred (A2UI 1.0 natif : surfaces, cartes réelles, images, courbes, boutons), confirmation, assistant, réglages (Modèles, Connexions, Appareils, Alfred Medic, Mémoire, Rappels et alarmes), barre de menu, ⌥ Espace, présence |
| `akastand` | le noyau : moteur par profil, conversation à distance, téléphonie, Alfred Medic, services |
| `akastan` | le client : liaison, écoute, voix, présence |

## Où sont les données

- Noyau (macOS) : `~/Library/Application Support/fr.Akastan.Akastan/` — `settings.toml` du profil principal,
  `akastan.db` (chiffrée), `profiles/<id>/` pour les autres profils, `core/` (identité, appareils, code
  d'appairage), `models/`.
- Secrets : trousseau, service `fr.akastan.alfred`, compte `vault` (profil principal) ou `vault:<profil>` ; sur un
  serveur Linux, `vault.bin` chiffré (clé `systemd-creds`).
- Client : `client.toml` (adresse et empreinte du noyau), `device/` (identité de l'appareil).
- Mémoire d'Alfred : notes datées, transcriptions (24 h au plus), résumés (30 jours) ; visibles et effaçables dans
  Réglages > Mémoire d'Alfred.

Trousseau : avec le certificat local, macOS redemande l'accès une fois par nouvelle version de l'app ; pour ne plus
rien demander, il faut un certificat « Apple Development » (Xcode, identifiant Apple gratuit).
