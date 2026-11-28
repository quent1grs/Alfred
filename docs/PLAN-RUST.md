# Plan de réécriture d'Akastan en Rust natif (26/11/2026)

Objectif : une **application de bureau native**, un seul exécutable Rust, sans web app, sans webview, sans API HTTP
locale. On parle à Alfred **uniquement à la voix** : jamais de texte, ni zone de saisie, ni sous-titres. Interface en **GPUI** :
un HUD (panneaux flottants par-dessus l'écran) qui apparaît quand Alfred parle ou quand on dit « Alfred », et montre
en temps réel ce qu'on lui demande de montrer ou ce qui illustre ce qu'il dit ; une fenêtre de réglages ouverte
rarement ; une icône dans la barre de menu. Mac d'abord ; Windows et Linux doivent compiler et fonctionner avec le même code.

Constat de départ et corrections de sécurité : voir [AUDIT.md](AUDIT.md).

## 1. Décisions

| Sujet | Décision |
|---|---|
| Langage | Rust partout. Bibliothèques C/C++ compilées **dans** l'exécutable seulement quand elles sont le meilleur choix (baresip, Opus, SQLCipher, whisper.cpp). Aucun autre runtime (pas de Python, Node, navigateur). |
| Interface | GPUI (`gpui-pre` 0.3.12) + `gpui-component` 0.10 pour les champs, listes, interrupteurs. Icône de barre de menu : `tray-icon` + `muda`. Raccourci global ⌥ Espace : `global-hotkey`. |
| Cerveau d'Alfred | `claude` (abonnement) par défaut, lancé en `stream-json` sans outils intégrés. Dans les réglages : ajout de **n'importe quel fournisseur compatible OpenAI** (URL, modèle, clé) et d'Ollama en local. |
| Outils externes | Client **MCP** (crate officiel `rmcp`) : serveurs en `stdio` et en HTTP *streamable*, ajoutés depuis les réglages. Les outils d'Akastan sont exposés à `claude` par un pont MCP interne. |
| Voix | ElevenLabs uniquement (voix « Paul K »). Pas de voix locale de secours. |
| Appels | Linphone d'abord ; sans réponse, ligne OVH de secours vers le portable. |
| Abandonné | Discord, WhatsApp, API HTTP locale, Next.js, Tauri, Kokoro, Google OAuth, toute conversation écrite. |
| Secrets | Trousseau du système (`keyring` : Trousseau macOS, Gestionnaire d'identifiants Windows, Secret Service Linux). Aucun secret dans un fichier. |
| Données | SQLite chiffrée SQLCipher (AES-256), clé dans le trousseau. Réglages non secrets : `settings.toml` dans le dossier de configuration de l'OS. |
| Asynchrone | `tokio` pour le moteur ; l'interface reçoit les mises à jour par canal et ne bloque jamais. |

## 2. Architecture

Espace de travail Cargo `core/` :

| Crate | Rôle | Remplace (Python) |
|---|---|---|
| `akastan-core` | domaine, réglages, trousseau, base chiffrée, mémoire anti-spam, Vigile, routeur local/cloud, pseudonymisation, actions + validation, finance, briefing, planificateur, présence, état du HUD | `domain`, `config`, `settings_store`, `db`, `watcher/`, `router/`, `actions/`, `briefing`, `scheduler`, `presence`, `outputs/hud` |
| `akastan-brain` | fournisseurs LLM (claude CLI, compatible OpenAI, Ollama), client MCP, pont MCP interne, boucle d'outils d'Alfred | `assistant`, `claude_brain`, `connectors/mcp_bridge` |
| `akastan-connectors` | Gmail (IMAP IDLE + SMTP), agenda (iCal, EventKit sur Mac), banque GoCardless, GitHub (+ webhooks signés), météo | `connectors/` |
| `akastan-voice` | SIP (baresip en FFI), audio (`cpal`), Opus, détection de voix, mot « Alfred », Whisper, ElevenLabs (voix + Scribe), phrase secrète, français parlé, débrief | `voice/` |
| `akastan-ui` | HUD, fenêtre de réglages, barre de menu, raccourci, notifications système | `frontend/`, `outputs/desktop_ui`, `outputs/tts` |
| `akastan` | l'exécutable : assemble le moteur et l'interface dans un seul processus | `main.py`, `container.py`, script `akastan` |

Flux : connecteurs → Vigile (local) → mémoire anti-spam → escalade selon la présence
(à la maison : HUD + voix sur le Mac ; absent : appel téléphonique) → actions soumises à validation dans le HUD.

## 3. Étapes

Ordre retenu : **ce qui se voit d'abord**, la voix et l'appel en dernier. L'ancienne version Python reste en place
jusqu'à l'étape 7.

| # | Étape | Contenu | Terminé quand |
|---|---|---|---|
| 0 | Socle (fait en partie) | `domain`, `store` SQLCipher, `memory`, `finance`, `llm`, `anonymizer` portés ; 25 tests passent | — |
| 1 | Réglages et secrets | `settings.toml` (écriture atomique, droits 0600), trousseau multi-OS, migration depuis `backend/.env` (une seule fois, puis suppression du fichier sur accord) | les réglages et secrets actuels sont relus en Rust ; `.env` n'est plus nécessaire |
| 2 | Interface GPUI | application de barre de menu (sans Dock), HUD en panneaux natifs (verre, 5 px, bleu unique, animations, aucun texte de conversation) : apparaît, se met à jour en temps réel, disparaît après la conversation ; cartes : météo, agenda, mails, finance, tâches, actions à valider, indicateur d'écoute/parole. Fenêtre de réglages : Général, Cerveau (fournisseurs), MCP, Connecteurs, Voix, Confidentialité | une démo fait apparaître et évoluer le HUD ; les réglages s'enregistrent |
| 3 | Moteur de fond | Vigile, routeur, actions + validation depuis le HUD, planificateur, rappels en base (B3), briefing, présence | une alerte de test traverse toute la chaîne jusqu'au HUD et se valide d'un clic |
| 4 | Alfred à la maison | voix sur le Mac : mot « Alfred » (P1), micro/haut-parleur (`cpal`), Whisper `whisper.cpp` turbo (P2) puis ElevenLabs Scribe, voix ElevenLabs, coupure d'interruption < 150 ms (B1) ; cerveau : fournisseurs (claude CLI, OpenAI-compatible, Ollama), streaming, outils, client MCP, contexte « contaminé » (S5) ; outils `hud_*` pour qu'Alfred montre ce qu'il dit | tu dis « Alfred », le HUD apparaît, il répond à la voix et montre les cartes liées |
| 5 | Connecteurs | Gmail IMAP IDLE (P3), iCal conditionnel (P4) + EventKit, GoCardless, GitHub + webhooks HMAC, météo avec nouvel essai (B2) | les données réelles arrivent ; consommation au repos mesurée |
| 6 | Appels (absent) | baresip compilé avec TLS (S1), Opus 48 kHz, appel Linphone puis, sans réponse, ligne OVH de secours vers le portable ; phrase secrète ; débrief quotidien ; validation des actions à la voix | appel Linphone à signalisation chiffrée, bascule OVH testée, qualité au moins égale à la version Python |
| 7 | Bascule | paquets `.app`/`.dmg` (puis `.msi`, AppImage/`.deb`), démarrage < 1 s, retrait de `backend/` et `frontend/` | tu utilises la version Rust seule pendant quelques jours sans retour en arrière |
| 8 | Alfred qui connaît Monsieur | **mémoire durable** : Alfred note lui-même préférences, personnes, projets, décisions (outils `memoire.noter` / `memoire.oublier`, « retiens que… », « oublie ça »), stockée dans la base chiffrée, rechargée à chaque conversation, consultable et effaçable dans les réglages (page Mémoire) ; **contexte du moment** injecté à l'ouverture de chaque conversation (rendez-vous du jour, alertes récentes, tâches, météo) ; **connecteur à la voix** : « ajoute le connecteur X » ouvre les réglages sur la bonne page, nom prérempli ; adresse et clé saisies dans la fenêtre seulement (jamais dictées ni vues par le cerveau), clé directement au trousseau | Alfred se souvient d'une conversation à l'autre, connaît la journée sans chercher, et un serveur MCP ajouté à la voix est utilisable dans la conversation suivante |
| 9 | Écoute et mémoire de pointe | **fin de parole sémantique** Smart Turn v3 (ONNX, exécuté en Rust pur avec `tract`, local) en plus du silence ; **mémoire des conversations** : transcriptions gardées chiffrées 24 h au plus, résumées la nuit par le modèle local puis effacées, résumés des derniers jours rechargés ; **mémoire datée et consolidée** : notes datées avec validité (« vrai jusqu'au… »), tri nocturne local (doublons fusionnés, contradictions signalées à Monsieur) | Alfred ne coupe plus Monsieur qui hésite et répond plus vite ; il se souvient de la veille ; la mémoire reste propre sans intervention |

Chaque étape : tests portés depuis Python, `cargo clippy` sans avertissement, compilation vérifiée pour
`aarch64-apple-darwin`, `x86_64-pc-windows-msvc` et `x86_64-unknown-linux-gnu` (CI GitHub Actions dès l'étape 2).

## 4. Bibliothèques prévues

| Besoin | Crate / bibliothèque | Mac | Windows | Linux |
|---|---|---|---|---|
| Interface | `gpui-pre`, `gpui-component` | Metal | DirectX | Vulkan (Wayland/X11) |
| Barre de menu, raccourci | `tray-icon`, `muda`, `global-hotkey` | ✓ | ✓ | ✓ (AppIndicator) |
| Notifications | `notify-rust` | ✓ | ✓ | ✓ |
| Secrets | `keyring` 4 | Trousseau | Gestionnaire d'identifiants | Secret Service |
| Base | `rusqlite` + SQLCipher intégré | ✓ | ✓ | ✓ |
| HTTP, WebSocket | `reqwest` (rustls), `tokio-tungstenite` | ✓ | ✓ | ✓ |
| Mail | `async-imap` (IDLE), `lettre` (SMTP) | ✓ | ✓ | ✓ |
| Agenda | `icalendar` + `rrule` ; `objc2-event-kit` | ✓ + EventKit | ✓ | ✓ |
| MCP | `rmcp` | ✓ | ✓ | ✓ |
| Audio | `cpal`, `opus` | CoreAudio | WASAPI | ALSA/PipeWire |
| Détection de voix, mot-clé | Silero VAD (`ort`), `rustpotter` | ✓ | ✓ | ✓ |
| Reconnaissance | `whisper-rs` (whisper.cpp) | Metal | CUDA/Vulkan | CUDA/Vulkan |
| SIP | baresip + re + OpenSSL, en FFI | ✓ | ✓ | ✓ |
| Paquets | `cargo-packager` | `.app`/`.dmg` | `.msi` | AppImage/`.deb` |

Seul élément propre au Mac : EventKit, isolé derrière `cfg(target_os = "macos")` ; iCal sert ailleurs.

## 5. Points tranchés (26/11)

- Voix : ElevenLabs seulement. Google OAuth : non porté.
- Interaction : voix seulement ; le HUD n'affiche jamais de texte de conversation.
- Validation des actions quand Monsieur est absent : à la voix pendant l'appel, sinon en attente du retour au HUD.

## 6. État au 27/11/2026

| Étape | État |
|---|---|
| 1. Réglages et secrets | fait — `settings.toml`, coffre unique dans le trousseau, `akastan migrate` (lancé : 21 réglages, 7 secrets) |
| 2. Interface GPUI | fait — HUD plein écran traversé par les clics (macOS, Windows), confirmation cliquable, barre de menu, ⌥ Espace, réglages façon Réglages Système |
| 3. Moteur | fait — Vigile local, pipeline et escalade selon la présence, actions avec validation atomique et contexte contaminé, rappels en base, briefing |
| 4. Alfred à la maison | fait (3 conversations réelles le 27/11) ; chaîne d'écoute validée hors ligne : découpage 15 ms, « Alfred » 150 ms, transcription exacte en ~1,1 s (version optimisée) — Silero (whisper.cpp) + Whisper base pour « Alfred », Whisper large-v3-turbo pour les demandes, ElevenLabs en flux, interruption par vidage du tampon, outils `hud_*` ; cerveau claude vérifié (pont MCP, appel d'outil) |
| 5. Connecteurs | écrits — Gmail IMAP IDLE + SMTP, iCal conditionnel avec récurrences, GoCardless, GitHub (+ signature HMAC), météo avec cache et nouvel essai |
| 6. Appels | fait (essais réels le 27/11 : Linphone décroché, OVH seule, bascule Linphone sans réponse 45 s puis OVH ; phrase secrète et conversation OK) — SIP rsipstack : Linphone en TLS (5061) + Opus + SRTP SDES, puis OVH (REGISTER via le proxy OVH, le domaine `sip-domain.io` n'ayant pas d'adresse ; G.711) ; STUN, RTP symétrique ; phrase secrète locale ; « je confirme » reconnu sans le modèle |
| 7. Bascule | en cours — `Akastan.app` (barre de menu seulement, autorisation micro, icône), signature locale stable (`packaging/make-signing-cert.sh`) ; reste : retrait de `backend/` et `frontend/`, premier commit, intégration continue |
| 8. Alfred qui connaît Monsieur | écrit le 27/11 — mémoire durable (`memoire.noter` / `memoire.oublier`, base chiffrée, page Mémoire des réglages ; après du contenu externe, une note demande l'accord), contexte du moment à l'ouverture (météo, rendez-vous, tâches, alertes non vues, nombre de mails non lus ; au téléphone seulement après la phrase secrète), outils `connecteur_ajouter` et `reglages_ouvrir` (serveur MCP préparé désactivé, adresse ou commande et clé saisies dans la fenêtre), outils MCP rechargés à l'enregistrement des réglages ; reste l'essai à la voix |
| 9. Écoute et mémoire de pointe | écrit le 27/11 — **Smart Turn v3.2** : `tract` en Rust pur, version non quantifiée (l'int8 est faux sous `tract`), identique à la référence au millième, ≈ 17 ms par jugement, ≈ 19 Mo de mémoire ; phrase finie close dès ~250 ms de silence au lieu de 700 ms, hésitation tolérée jusqu'à 1,8 s en conversation, mot d'appel jamais plus lent. **Mémoire des conversations** : répliques gardées chiffrées 24 h au plus (jamais la phrase secrète ni les consignes internes), résumées chaque nuit par Ollama puis effacées, résumés gardés 30 jours, ceux des 3 derniers jours rendus à Alfred. **Mémoire datée et consolidée** : notes datées, faits temporaires (`jusqu_au`), nuit : faits dépassés oubliés, doublons fusionnés, contradictions posées en question à Monsieur. Page Mémoire : notes datées, résumés, effacement. Reste : essais réels |

Reste connu :
- Linux : clics traversants sous X11 (SHAPE) et Wayland (région d'entrée vide), non essayés sur une vraie machine. Code Linux et Windows vérifié seulement par l'intégration continue.
- Agenda du Mac (EventKit) écrit mais pas encore autorisé ni essayé.
- ElevenLabs Scribe : option des réglages (Voix > Reconnaissance au téléphone), désactivée par défaut ; après la phrase secrète seulement, parole envoyée au fil de l'eau, repli sur Whisper local en cas de souci. Pas encore essayé en appel réel.
- Écouteur de webhooks GitHub volontairement non lancé : il faudrait une adresse publique (tunnel), contraire au principe « pas de serveur ». Les notifications sont relevées toutes les 10 min.

## 7. Noyau et clients (décidé le 27/11/2026)

Alfred n'est plus lié à un seul ordinateur : un **noyau** toujours allumé fait le travail de fond, et un **client**
sur chaque appareil affiche le HUD là où Monsieur se trouve. Même code Rust, deux exécutables.

### Répartition

| | Noyau (`akastand`) | Client (`akastan`) |
|---|---|---|
| Systèmes | macOS ou Linux (VPS ou machine à la maison) ; jamais Windows | macOS, Windows, Linux |
| Rôle | connecteurs, Vigile (Ollama), cerveau et MCP distants, mémoire et journal, profils, appels Linphone/OVH (et leur transcription), voix ElevenLabs, rappels, briefing, débrief, secrets | HUD, confirmations, assistant de démarrage, réglages, carte des connexions, Alfred Medic ; micro et haut-parleur ; « Alfred », détection de voix, Smart Turn et **transcription** (la voix ne quitte pas l'appareil, seul le texte part au noyau) ; MCP qui ont besoin du poste (fichiers, applications) |
| Données | base chiffrée, secrets (trousseau sur macOS ; sur Linux sans écran : coffre chiffré dont la clé vient de `systemd-creds` / TPM) | rien de sensible : clé d'appareil dans le trousseau du système, modèles vocaux |
| Démarrage | service système (launchd, systemd) | à l'ouverture de session |

Transcription sur le client : modèle choisi selon la machine (Whisper large-v3-turbo avec Metal, CUDA ou Vulkan ;
modèle plus petit sur processeur seul ; Scribe en option). Les appels sont transcrits par le noyau (modèle adapté à
sa machine, ou Scribe).

### Liaison et sécurité

- QUIC (`quinn` + rustls, Rust pur), authentification mutuelle ; protocole versionné (client trop ancien prévenu).
- **Appairage** : le noyau affiche un code à 6 chiffres (ou un QR) ; l'appareil reçoit sa propre clé, révocable à
  l'unité. Le premier appareil configure le noyau, les suivants le rejoignent.
- Jamais exposé directement sur Internet : réseau local, et WireGuard / Tailscale depuis l'extérieur.
- Secrets saisis sur le client, envoyés par la liaison chiffrée, gardés seulement sur le noyau ; jamais réaffichés.

### Profils

Chaque personne a son profil : surnom (« Monsieur », prénom…), mémoire, journal, connecteurs, appareils, lignes
téléphoniques, phrase secrète. Base prévue par profil dès le départ ; un seul profil au début. (Reconnaissance du
locuteur plus tard, pour savoir qui parle.)

### Présence automatique

Un client avec de l'activité récente (clavier, souris) = Monsieur est devant : le HUD et la voix vont sur cet
appareil. Aucun client actif = absent : Alfred appelle. La case « À la maison » disparaît.

### Assistant de démarrage (client)

1. Appairage avec le noyau. 2. Profil et surnom. 3. Cerveau : abonnement Claude (jeton `claude setup-token` créé
sur le poste et envoyé au noyau), passerelle d'IA, clé d'API, modèle sur serveur à soi — chacun **testé sur place**.
4. Voix : ElevenLabs (clé, choix et écoute de la voix) ; voix locale seulement en secours (⚠️ exige espeak-ng, C).
5. Reconnaissance : Whisper local adapté à la machine, ou Scribe. 6. Vérification par Alfred Medic, puis « Alfred
est prêt ». Chaque étape se reprend depuis les réglages.

### Un modèle par besoin

Une seule liste de **fournisseurs** (abonnement Claude, clé d'API, passerelle d'IA, compatible OpenAI, serveur à soi,
local : Ollama, Whisper, voix locale ; ElevenLabs, Scribe) ; chaque **besoin** choisit le sien, testé sur place et
mesuré dans Alfred Medic :

| Besoin | Où | Choix possibles |
|---|---|---|
| Conversation (maison) | noyau | tout modèle à outils : abonnement, API, passerelle, local |
| Conversation (téléphone) | noyau | idem (peut différer : plus rapide) |
| Vigile (tri des mails, banque…) | noyau | local par défaut ; ⚠️ cloud = données sensibles qui sortent (politique Demander / Pseudonymiser) |
| Résumés et rangement de la nuit | noyau | local par défaut ; ⚠️ cloud = transcriptions qui sortent |
| Transcription (maison) | client | Whisper local (taille selon la machine), Scribe, API de transcription compatible OpenAI |
| Transcription (appels) | noyau | idem |
| Voix d'Alfred | noyau → client | ElevenLabs, API compatible OpenAI, voix locale (secours ; ⚠️ espeak-ng, C) |
| Fin de parole | client | Smart Turn local, ou silence seul |

Toujours locaux, non réglables : le mot « Alfred » (sinon le micro partirait en continu) et la phrase secrète au
téléphone. Préréglages : « Tout local », « Équilibré » (actuel), « Qualité maximale » ; chaque besoin reste modifiable.

### Réglages

- **Carte des connexions** (GPUI natif) : noyau au centre ; cerveau, voix, reconnaissance, connecteurs, MCP, lignes
  téléphoniques, appareils autour. Pour chacun : état, dernière activité, **où il tourne** (noyau / cet appareil),
  badge **local / cloud**. Un clic ouvre son réglage ; « + » pour ajouter. Carte de l'état réel, pas un tableau blanc.
- **Alfred Medic** : état de chaque service et latences mesurées — liaison client↔noyau, premier mot du cerveau,
  première syllabe de la voix, transcription, Smart Turn, Ollama, SIP (OPTIONS Linphone, REGISTER OVH), dernier
  relevé et erreurs de chaque connecteur, mémoire et disque du noyau ; historique court ; bouton « Diagnostiquer »
  (les `selftest` actuels, lancés à distance).
- Export chiffré de la base du noyau (changement de machine) ; mises à jour du noyau et des clients séparées.

### Étapes

| # | Étape | Terminé quand |
|---|---|---|
| 10 | Crate `akastan-proto` (messages noyau/client, versionnés) ; noyau sans interface ; client = interface + son ; les deux sur la même machine | même comportement qu'aujourd'hui, en deux processus |
| 11 | Liaison QUIC, appairage par code, clés d'appareil, révocation | un deuxième appareil rejoint le noyau par code |
| 12 | Profils (base, surnom, mémoire, phrase secrète par profil) | deux profils séparés sans fuite entre eux |
| 13 | Son côté client : « Alfred », Smart Turn, transcription adaptée à la machine ; texte vers le noyau, voix vers le client | conversation complète depuis un client distant |
| 14 | Présence automatique, HUD qui suit l'appareil actif | le HUD s'affiche sur l'appareil utilisé, l'appel part quand tous sont inactifs |
| 15 | Assistant de démarrage, carte des connexions, Alfred Medic | installation neuve opérationnelle sans terminal |
| 16 | Noyau Linux sans écran (coffre `systemd-creds`, service systemd), paquets des clients (`.dmg`, `.msi`, AppImage/`.deb`) | noyau sur VPS Linux + clients sur les trois systèmes |

### Optimisations retenues (27/11)

| Optimisation | Gain | Coût |
|---|---|---|
| Détecteur dédié du mot « Alfred » (modèle de 1–2 Mo, `tract`) à la place de Whisper base sur chaque phrase | ~1 ms au lieu de ~100 ms par phrase entendue ; batterie des portables, PC sans carte graphique | entraînement unique hors projet (outil Python), seul le modèle est livré |
| Voix ElevenLabs en flux continu (texte envoyé au fil de l'eau) | première syllabe ~0,2–0,4 s plus tôt | aucun |
| Session du cerveau prête d'avance (option) | ~1–3 s de moins sur la première réponse | ~150 Mo de mémoire en permanence sur le noyau |
| Libérer le gros Whisper au repos (option, 10 min) | ~1 Go de mémoire rendu au client | ~1 s de plus sur la première demande suivante |
| Consignes du cerveau du plus stable au plus changeant (date et situation du moment en dernier) | cache du fournisseur mieux utilisé : plus rapide, moins cher avec une clé d'API | aucun — **fait le 27/11** |
| Mises à jour signées (clé Ed25519 de Monsieur) pour le noyau et les clients | aucune mise à jour piégée ne s'installe | aucun |

### Décisions du 27/11 (suite)

- **Détecteur dédié du mot « Alfred »** : remis à plus tard (entraînement unique du modèle hors projet), à garder en tête.
- **Voix locale** : abandonnée (exigerait espeak-ng, bibliothèque C) ; la voix d'Alfred reste ElevenLabs.
- **Scribe pour la transcription de l'appareil** : proposé en option (Modèles par besoin). La voix ne part qu'une fois
  « Alfred » reconnu sur l'appareil (ou pendant une conversation), passe par le noyau qui détient la clé, et n'est pas
  conservée par ElevenLabs.

### État au 27/11/2026 (soir)

| Étape | État |
|---|---|
| 10. Noyau / client | fait — `akastand` et `akastan`, protocole `akastan-link` versionné ; vérifié de bout en bout sans interface (appairage, refus d'un code faux et d'un faux noyau, Alfred Medic à travers la liaison) |
| 11. Liaison et appairage | fait — QUIC (quinn + rustls), empreintes épinglées, code à usage unique contenant le début de l'empreinte du noyau, révocation |
| 12. Profils | fait — un moteur, un coffre et une base par personne ; profil principal aux emplacements d'origine |
| 13. Son côté client | écrit — écoute, Smart Turn et transcription sur l'appareil, voix Opus du noyau vers l'appareil, interruption ; option Scribe (via le noyau) |
| 14. Présence automatique | écrite — inactivité de chaque appareil (macOS, Windows, X11 ; Wayland : présent tant que connecté), HUD et voix vers l'appareil actif |
| 15. Assistant, Connexions, Alfred Medic | écrits — avec essais du cerveau, de la voix, de Linphone, d'Ollama |
| 16. Noyau Linux, services, paquets | écrit — coffre fichier `systemd-creds`, `akastand service install`, unité serveur durcie, `Akastan.app` avec le noyau, ouverture avec la session |
| Optimisations | voix en flux continu (WebSocket), cerveau prêt d'avance (option), libération de la transcription au repos (option), mises à jour signées Ed25519 ; détecteur « Alfred » dédié : plus tard |

Reste : essais avec Monsieur (interface, conversation complète, présence, mémoire), intégration continue Windows/Linux.

### Internet et marchés (27/11)

- **Internet** (natif, Rust) : `web.chercher` (Brave Search, clé gratuite) et `web.lire` (texte d'une page). Contenu
  externe : la conversation devient « contaminée » (écritures soumises à l'accord de Monsieur) ; adresses de la
  maison refusées (réseau local, boucle locale, résolution vérifiée puis épinglée, redirections revérifiées).
- **Marchés** (natif, Rust) : cours et variation du jour de la liste de Monsieur, historique pour les courbes du HUD,
  alerte au Vigile au-delà d'un seuil, ligne dans la situation du moment (briefing). Source : Yahoo Finance (API
  publique sans clé, non officielle).
- Pas d'onglet « API » : tout autre service passe par un connecteur MCP (distant de préférence).
- Correctif : après « terminer », plus aucun texte du cerveau n'est dit (Alfred répétait son adieu).


## 17. HUD composé par Alfred, alarmes en main (28/11/2026)

- **A2UI 1.0 natif** (`akastan-core::ui`, rendu `akastan-ui::surface_view`) : Alfred décrit des surfaces en JSON
  (liste plate de composants, racine `root`, modèle lié par `{"@path"}`, mises à jour en direct), dessinées par
  GPUI avec un catalogue fermé (texte, lignes, colonnes, listes, cartes, pastilles, chiffre, courbe, progression,
  compte à rebours, image, **carte réelle**, boutons, cases) ; placement (zone, largeur, importance, durée,
  garder). Rien n'est exécuté ; tailles bornées. Outil `hud_composer`.
- **Ce qu'il trouve s'affiche de soi-même** (`akastand::shown`) : résultats de recherche avec « Ouvrir » (navigateur
  de Monsieur), page lue avec son image, cours et courbes ; `trajet.afficher` et `lieu.afficher` sur une vraie carte.
- **Cartes** : tuiles OpenStreetMap (style sombre CARTO), cache disque 30 jours ; adresses envoyées à Nominatim /
  OSRM seulement pour un trajet ou un lieu demandé. Transports en commun : API à clé (SNCF / Navitia), à faire.
- **Images** : HTTPS, jamais le réseau local (adresse vérifiée puis épinglée), 4 Mo au plus ; l'hébergeur voit
  l'adresse IP de l'appareil.
- **Surfaces cliquables** : une petite fenêtre flottante chacune (le HUD laisse passer les clics) ; le clic revient
  à Alfred comme un geste de Monsieur ; « ouvrir » et « basculer » sont traités sur l'appareil.
- **Alarmes** (`akastand::alarms`) : interrupteur général, « Ne pas déranger jusqu'à… », alarme activée / désactivée /
  sautée, report, vraie sonnerie (carillon et voix chaque minute, carte urgente Arrêter / Reporter, appel sans
  réponse, arrêt quand Monsieur parle) ; page Réglages > Rappels et alarmes ; copie optionnelle dans Rappels
  d'Apple (EventKit). La boucle des échéances se recale à chaque ajout.
- **Annulation d'écho sobre** : le traitement d'Apple (≈ 20 % d'un cœur) ne tourne que pendant une conversation ;
  client au repos ≈ 5 % (≈ 1,5 % sans annulation d'écho).
- **Liaison** : la fin de l'ancienne liaison d'un client relancé ne retire plus la nouvelle.

## 18. Veilles, aiguillage, mémoire auto-organisée (28/11/2026)

- **Veilles** (`akastand::watches`, l'équivalent sûr du « heartbeat » d'OpenClaw) : consignes que Monsieur dicte
  (« préviens-moi si… », « chaque lundi à 8 h… »), exécutées seules par le cerveau avec des outils **en lecture
  seule** (contexte contaminé d'office, ni HUD ni réglages ni MCP), compte rendu seulement si c'est nouveau (sinon
  « RIEN ») : à la voix à la maison, au débrief ou en alerte ailleurs. 30 min au moins entre deux passages,
  20 veilles et 48 passages par jour au plus (coût de l'abonnement). Réglages > Rappels, alarmes, veilles.
- **Aiguillage** (`akastand::fastpath`) : l'heure, la date et les minuteurs répondus sans le cerveau (aucune attente,
  aucun tour d'abonnement) ; une phrase longue ou ambiguë va toujours au cerveau. Minuteur = alarme courte avec
  compte à rebours dans le HUD.
- **Mémoire à la Letta** (`akastan-core::blocks`) : six blocs de mémoire de travail toujours dans le contexte,
  réécrits par Alfred (`memoire.bloc`, validation après contenu externe) et rangés chaque nuit par le modèle local ;
  notes datées en archives (80 plus récentes dans le contexte), `memoire.chercher` sur notes et conversations.
