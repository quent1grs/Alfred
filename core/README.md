# Akastan — version Rust

Un seul exécutable : moteur, HUD et réglages dans le même processus. Pas de serveur, pas de webview.

## Commandes

| Commande | Effet |
|---|---|
| `cargo run -p akastan` | Akastan dans la barre de menu ; écoute « Alfred » si Monsieur est à la maison |
| `cargo run -p akastan -- --demo` | démonstration du HUD |
| `cargo run -p akastan -- --settings` | ouvre les réglages au lancement |
| `cargo run -p akastan -- migrate ../backend` | reprise unique des réglages de la version Python (`.env`, `mcp_servers.json`) |
| `cargo run -p akastan -- selftest` | vérifie le cerveau `claude` et le pont MCP interne (un appel d'outil) |
| `cargo run -p akastan -- selftest voice fichier.wav` | chaîne d'écoute sur un enregistrement 16 kHz (détecteur de voix, « Alfred », transcription), sans micro ; `AKASTAN_VAD_DEBUG=1` affiche les probabilités |
| `cargo run -p akastan -- --test-call` | appel de test réel (Linphone, puis OVH sans réponse) ; `--test-call=linphone` ou `=ovh` pour une seule ligne |
| `cargo run -p akastan -- selftest net` | vérifie le réseau sans secret ni appel : météo, STUN, SIP TLS vers Linphone |
| `cargo test --workspace` | tests |
| `sh packaging/make-signing-cert.sh` | une seule fois : certificat local « Akastan » (signature stable, le trousseau ne redemande plus l'accès) |
| `cargo packager --release -p akastan` | `.app` / `.dmg` signés (après `cargo install cargo-packager --locked`) |

Prérequis de compilation : Rust stable, `cmake` (whisper.cpp, Opus). Linux : voir les paquets dans
`.github/workflows/rust.yml`.

## Crates

| Crate | Rôle |
|---|---|
| `akastan-core` | domaine, réglages (`settings.toml`), coffre (trousseau), base SQLCipher, mémoire anti-spam, Vigile, pipeline et escalade, actions et validation, rappels, finance, modèle du HUD |
| `akastan-brain` | fournisseurs (`claude`, compatible OpenAI, Ollama), boîte à outils et contamination, client MCP, pont MCP interne, personnalité |
| `akastan-connectors` | Gmail (IMAP IDLE + SMTP), agenda (EventKit, iCal), GoCardless, GitHub, météo |
| `akastan-voice` | micro / haut-parleur, Silero + Whisper (whisper.cpp), ElevenLabs, phrase secrète, conversation, SIP (rsipstack), RTP/SRTP/Opus |
| `akastan-ui` | GPUI : HUD, confirmation, réglages, barre de menu, ⌥ Espace |
| `akastan` | l'exécutable : moteur, outils d'Alfred, appels |

## Où sont les données

- Réglages : `~/Library/Application Support/fr.Akastan.Akastan/settings.toml` (macOS).
- Secrets : une entrée du trousseau, service `fr.akastan.alfred`, compte `vault`.
- Base chiffrée et modèles vocaux : `~/Library/Application Support/fr.Akastan.Akastan/` (`akastan.db`, `models/`).

- Mémoire d'Alfred : tables `notes` (faits datés), `transcripts` (24 h au plus) et `episodes` (résumés, 30 jours) de la base chiffrée ; visibles et effaçables dans Réglages > Mémoire d'Alfred. Consolidation chaque nuit à partir de 3 h, par le modèle local.
- Modèle Smart Turn : `models/smart-turn-v3.2.onnx` (révision et empreinte figées).

Trousseau : macOS ne retient « Toujours autoriser » d'une compilation à l'autre que pour une signature Apple (avec
identifiant d'équipe). Avec le certificat local, chaque nouvel exécutable redemande le mot de passe une fois :
au quotidien, lancer `Akastan.app` (une demande par nouvelle version) plutôt que `cargo run`. Pour ne plus rien
demander du tout : certificat gratuit « Apple Development » (Xcode, identifiant Apple), puis
`signing-identity` dans `crates/akastan/Cargo.toml`.
