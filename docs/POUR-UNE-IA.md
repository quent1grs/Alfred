# Akastan expliqué à une autre IA (05/12/2026)

Ce document donne à un agent qui découvre le projet tout ce qu'il faut pour y travailler sans casser ce qui marche :
ce qu'est Akastan, comment le code est rangé, les règles de Monsieur, l'état de chaque chantier, les décisions déjà
prises et la phase 9 (modèles), détaillée à la fin. Les autres documents de `docs/` restent la référence pour le
détail ; celui-ci est la carte.

## 1. En une minute

- **Akastan** est un assistant personnel nommé **Alfred**, un majordome numérique pour une seule personne,
  « Monsieur », qui habite à Lyon. Akastan est d'abord son outil personnel ; un produit est envisagé plus tard,
  avec le même code.
- **Voix d'abord.** On dit « Alfred » devant le Mac. Un HUD transparent plein écran montre ce dont Alfred parle.
  Alfred répond à voix haute (ElevenLabs). Il n'y a pas de fenêtre de discussion.
- **Absent** (aucun appareil utilisé depuis un moment) : Alfred écrit par iMessage ou SMS. Pour une alerte grave,
  il appelle par téléphone : Linphone chiffré d'abord, puis la ligne OVH vers le portable. Rien de personnel n'est
  dit ni écrit avant la phrase secrète.
- **En fond** : le Vigile trie en local les mails, l'agenda, la banque et GitHub (Ollama, lancé à la demande).
  Alfred prépare des actions « prêtes à valider ».
- **Principe directeur** (`docs/VISION.md`) : *c'est Alfred qui apprend de Monsieur, pas Monsieur qui apprend à
  se servir d'Alfred.* Pas de configuration, du contexte d'écran, des cartes Valider / Ignorer, une autonomie
  progressive.
- **Tout est en Rust natif**, interface GPUI (la bibliothèque de Zed), sans page web. La version Python
  d'origine est dans l'historique git (commit `3c7f749`).

## 2. Les règles de Monsieur (à respecter sans exception)

| Règle | Ce que ça veut dire |
|---|---|
| Français partout | Tout texte vu ou entendu par Monsieur est en français : interface, voix, documents, messages de commit. |
| Rust seulement | Pas de JS, Python ou autre langage, ni pour une fonction, ni pour un outil de développement livré. |
| Signaler les coûts | Toute fonction qui coûte en performance, en énergie, en vie privée ou en sécurité est signalée avec ⚠️, avant d'être faite. |
| Alfred vouvoie | Il dit « Monsieur », avec parcimonie : au plus une fois par réplique, environ une réplique sur trois. Ton sobre et bref, un trait d'esprit sec. Jamais « chef », jamais de tutoiement. |
| Alfred naturel | Après un accord (« oui », « vas-y »), il agit et répond en deux ou trois mots, sans redire la règle. Il ne commente jamais ce qui s'affiche à l'écran. |
| Montrer à l'écran | Pour un changement visuel : l'afficher sur l'écran de Monsieur (`akastan --demo`) et lui demander son avis, au lieu de faire des captures d'écran. |
| HUD = vrai contenu | De vraies cartes, résultats web, images et graphiques, jamais des dessins qui imitent. |
| Style du HUD | Cartes holographiques noir et blanc, verre noir transparent, contour violet de 0,5 px, aucune ombre. Alfred est un demi-cercle en haut au centre de l'écran, avec deux fines vagues violettes qui ondulent seulement quand il parle. |
| Nettoyer après un essai | Arrêter `akastan`, `akastand`, `ollama` et `llama-server` lancés pour un essai, puis supprimer les fichiers inutiles. Chrome ne doit pas rester ouvert. |
| Confirmer avant de supprimer | Toujours demander avant toute suppression. |
| Pas de `cargo fmt` | Il reformaterait des fichiers entiers. |
| CI en pause | L'intégration continue Windows/Linux est mise de côté depuis le 28/11 ; ne pas la proposer. |
| Rien sans essai réel | Une phase n'est finie qu'après un essai par Monsieur dans la vraie vie (`docs/ESSAIS.md`), pas seulement des tests. |

## 3. Architecture

Deux exécutables, un seul dépôt (`core/`, workspace Cargo, édition 2024, environ 37 000 lignes) :

| | Noyau `akastand` | Client `akastan` |
|---|---|---|
| Rôle | Cerveau, connecteurs, mémoire, actions, navigateur sans écran, appels, canal texte, Vigile, tâches de nuit, secrets | HUD, réglages, assistant de démarrage, barre de menu, Alfred Medic ; micro et haut-parleur ; mot « Alfred », détection de voix, fin de phrase, transcription locale ; lecture de l'écran ; relevé de l'apprentissage |
| Systèmes | macOS ou Linux (jamais Windows) | macOS (d'abord), Windows, Linux |
| Données | Base SQLite chiffrée par profil, coffre de secrets | Rien de sensible : clé d'appareil et modèles vocaux |
| Démarrage | Service launchd (`~/Library/LaunchAgents/fr.akastan.akastand.plist`) | À l'ouverture de session |

**Liaison** : QUIC (`quinn` + rustls), authentification mutuelle, appairage par un code à 6 chiffres, une clé par
appareil, révocable. Jamais exposé sur Internet (réseau local, ou WireGuard / Tailscale). Protocole versionné dans
`akastan-link`.

**Règle de répartition** : client léger, noyau lourd. La voix ne quitte pas l'appareil : seul le texte transcrit
part au noyau. Exception, réglable : ElevenLabs Scribe, une transcription en ligne utilisée après la phrase
secrète en appel.

### Les crates (`core/crates/`)

| Crate | Contenu |
|---|---|
| `akastan-core` | Domaine, base chiffrée (`store.rs`), réglages (`settings.rs`), actions et validations (`actions.rs`), mémoire en blocs à la Letta (`blocks.rs`, `memory.rs`, `notes.rs`), journal (`journal.rs`), Vigile, finance, pseudonymisation, routeur de modèles (`llm.rs`), coûts (`usage.rs`), profils, secrets. |
| `akastan-brain` | Sessions de cerveau. `claude.rs` lance le programme `claude` (abonnement Claude Code, sans outils intégrés, outils Akastan seulement via un pont MCP interne, `bridge.rs`). `openai.rs` couvre toute API compatible OpenAI (Eden AI, OpenRouter, Ollama…). Aussi `persona.rs` (consignes d'Alfred), `tools.rs` (boîte à outils, marquage du contenu externe), `mcp.rs` (clients MCP). |
| `akastan-connectors` | Gmail/IMAP, agenda (EventKit sur Mac, ICS), rappels et contacts du Mac, banque (Enable Banking, GoCardless), GitHub, météo (Open-Meteo), marchés, trajets, web, Petkit (litière). Chaque connecteur remonte des événements et déclare ses actions : lecture libre, écriture soumise à validation. |
| `akastan-voice` | Audio, détection de voix Silero, mot « Alfred » (`kws.rs` : openWakeWord + comparaison DTW avec la voix de Monsieur), Smart Turn v3 (`turn.rs`, fin de phrase d'après le son), Whisper local (`stt.rs`, whisper.cpp + Metal), ElevenLabs en flux (`tts.rs`), Scribe (`scribe.rs`), SIP pour les appels (`sip.rs`, rsipstack, TLS + SRTP), phrase secrète (`text.rs`), conversation à la maison (`home.rs`). |
| `akastan-link` | Protocole client↔noyau (`proto.rs` : `ToClient`, `ToCore`…). |
| `akastan-ui` | GPUI : HUD (`hud_view.rs`, `cards.rs`, `surface_view.rs`, `chart.rs`), fenêtre de confirmation, réglages (`settings_view.rs`), assistant de démarrage, barre de menu, cadres pour la vérification du HUD (`layout.rs`). |
| `akastan` | Exécutable client : liaison avec le noyau (`device.rs`), lecture de l'écran (`screen_read.rs`), relevé de l'apprentissage (`learn.rs`). |
| `akastand` | Exécutable noyau. `engine.rs` est le cœur : conversations, nuit, consignes. Autour : `alfred.rs` (outils propres à Alfred : HUD, réglages, apprentissage, `manque_signaler`…), `server.rs` (QUIC), `text.rs` (iMessage/SMS), `call.rs`/`phone.rs` (appels), `browser.rs` (Chrome piloté par `chromiumoxide`), `learn.rs` (habitudes et savoir-faire), `corrections.rs` (leçons des brouillons et des valeurs corrigées), `medic.rs` (Alfred Medic), `fastpath.rs` (heure, date, minuteur sans cerveau), `code_mode.rs` (trois méta-outils au lieu de tous les outils MCP), `screen.rs`, `watches.rs` (veilles), `alarms.rs`, `ollama.rs` (lancé à la demande). |

### Mécanismes à connaître

- **Actions et validation** : toute action passe par `ActionService` (`akastan-core/src/actions.rs`) et la table
  `pending_actions`.
  - Statuts : `auto`, `pending`, `approved`, `rejected`, `expired`, `executed`, `failed`.
  - Une action irréversible (argent, suppression, envoi après un contenu externe) affiche toujours une carte
    Valider / Ignorer (15 s, puis refus).
  - Ailleurs, un juge local (Ollama) vérifie si l'action a bien été demandée. Il ne lit que les paroles de
    Monsieur des 5 dernières minutes.
  - **Jamais d'autonomie pour l'argent ni l'irréversible.**
- **Contamination** : dès qu'un contenu externe (mail, page web) entre dans la conversation, la session est
  marquée « contaminée » et toute action d'envoi exige la carte.
- **Mémoire** : blocs réécrits par Alfred. `memoire.noter` doit citer la phrase de Monsieur qui le justifie,
  vérifiée sans modèle (80 % des mots), pour qu'aucun souvenir ne vienne d'un mail ou d'une page. Les
  transcriptions vivent 24 h, les résumés 30 jours.
- **La nuit** (`night_loop`) : extras, puis leçons des corrections, puis résumé de l'apprentissage. Les modèles de
  la nuit sont locaux par défaut.
- **Écran** : lu seulement quand Alfred est éveillé (conversation en cours) ou en mode apprentissage, jamais quand
  il dort. Un coup d'œil toutes les 2 s (app, fenêtre, page, sélection) est joint à la phrase de Monsieur quand il
  change.
- **Requête du noyau au client** : `screen::ask_device(make, secs)` puis la réponse `ToCore::Screen{id, context}`.
  Ce schéma sert pour l'écran et pour la vérification du HUD.
- **Navigateur du noyau** :
  - Chrome sans écran, un profil par personne.
  - Réseau local refusé **à chaque requête** (interception CDP Fetch).
  - Identifiants remplis directement par le noyau (`{{identifiant:site}}`), jamais vus par le modèle ; le site est
    revérifié juste avant la saisie.
- **Session prête d'avance** (`warm_session`) : une session de cerveau est ouverte d'avance pour gagner 1 à 3 s ;
  elle coûte environ 150 Mo de mémoire.

## 4. Construire, installer, essayer

Depuis `core/` :

```sh
cargo build -p akastand                     # développement
cargo test -p akastand -p akastan-core -p akastan-brain
cargo clippy -p akastand                    # quelques avertissements anciens connus (cast.rs, cards.rs) : laisser
cargo packager --release -p akastan --formats app   # produit target/release/Akastan.app (client + noyau)
```

Installer et relancer (ce que fait chaque livraison) :

```sh
launchctl bootout gui/$(id -u) ~/Library/LaunchAgents/fr.akastan.akastand.plist
pkill -x akastan
rm -rf /Applications/Akastan.app && ditto target/release/Akastan.app /Applications/Akastan.app
launchctl bootstrap gui/$(id -u) ~/Library/LaunchAgents/fr.akastan.akastand.plist
open /Applications/Akastan.app
```

- **Journal du noyau** : `~/Library/Logs/akastand.log`. Les lignes `minutage :` donnent la fin de phrase, le
  premier mot du cerveau et la première phrase envoyée à la voix. Les lignes `usage du cerveau` donnent le cache et
  les jetons de réflexion.
- **Données** : `~/Library/Application Support/fr.Akastan.Akastan/` (`settings.toml` lisible ; `akastan.db` et
  `vault.bin` chiffrés).
- **Essais intégrés** : `akastand selftest`, `selftest net`, `selftest navigateur`, `selftest ton` (ton
  d'Alfred, vrais appels), `selftest vitesse [réglage] [modèle ou fournisseur]` (délai du premier mot, vrais
  appels). Pour les appels téléphoniques : `akastand --test-call[=linphone|ovh]`.

**Graphe du code** : `graphify query "<question>"` avant de chercher dans le code. Mettre le graphe à jour avec
`graphify update .` après une modification ; le hook git le refait à chaque commit. Voir `CLAUDE.md`.

## 5. Fournisseurs et modèles aujourd'hui

Réglages de Monsieur (`settings.toml`, section `[brain]`) :

| Besoin | Fournisseur |
|---|---|
| Conversation à la maison (`voice_provider`) | `claude` : abonnement Claude Code, Sonnet 5.5, `--effort low` (sans réflexion ; depuis le 05/12, auparavant `eden`) |
| Cerveau fort (`heavy_provider`, outil `cerveau_fort`) | `claude-fort` : abonnement Claude Code, Sonnet 5.5, `reasoning_effort = "high"` |
| Nuit, Vigile, juge | `local` : Ollama `qwen3:8b` |
| Aussi déclarés | `claude` (abonnement Claude Code, `claude-sonnet-5-5`), `smartagt` (`openai/gpt-6-luna`) |
| Voix | ElevenLabs `eleven_flash_v2_5`, en flux par WebSocket, phrase par phrase |
| Transcription | Whisper large-v3-turbo local, sans repli (`temperature_inc = 0`), fenêtre ajustée, **anticipée dès chaque pause** ; après la phrase secrète en appel, ElevenLabs Scribe |
| Eden AI (`eden`) | Téléphone et canal écrit (`phone_provider`) |
| Serveurs MCP | apify (13 outils), via Code Mode |

## 6. Où en est chaque phase (`docs/FEUILLE-DE-ROUTE.md`)

| Phase | État |
|---|---|
| 0 — Fiabilité | ✅ sauf 0.5 🟡 (les demandes sans outil sont maintenant relevées par `manque_signaler`, il restera à ajouter les outils qui reviennent) et 0.8 (essais réels de l'agenda, de Scribe et de la mémoire à la voix) |
| 1 — Alfred naturel | ✅ |
| 2 — Il voit ce que je regarde | ✅ (`ecran_lire`, coup d'œil, `hud_voir`, `hud_verifier` en texte, sans image) |
| 3 — Prêt à valider | ✅ (juge, coûts, factures, brouillons, boucles ouvertes, briefing) |
| 4 — Mémoire sûre, premier pas | ✅ (citations vérifiées, style tiré des mails envoyés, propositions de la nuit) |
| 5 — Navigateur du noyau | ✅ |
| 6 — Il apprend | ✅ en code (période d'apprentissage, « regarde-moi faire » sur tout le Mac, savoir-faire, questions, leçons, autonomie progressive) |
| 7 — Joignable partout | ✅ en code (iMessage et SMS ; rien ne se valide par SMS) |
| 8 — Installation en 60 s | ✅ sauf 8.5 ⏸ (compte Apple ou Google, clés incluses : mis de côté) |
| 9 — Modèles | Voir §8 |

Presque tout est « fait en code » mais **pas encore essayé dans la vraie vie**. Le plan d'essai d'une semaine est
dans `docs/ESSAIS.md`. Alfred Medic (Réglages > Alfred Medic) montre la fiabilité sur 7 jours :
- les actions réussies du premier coup ;
- les erreurs d'outils ;
- les cartes refusées ;
- le délai jusqu'au premier mot ;
- les demandes sans outil ;
- la longueur des réponses ;
- les coûts.

## 7. Décisions déjà prises (ne pas rouvrir sans Monsieur)

- Outil personnel d'abord, produit ensuite, même code. Pas de client OAuth : comptes personnels (mots de passe
  d'application, clés du compte de Monsieur).
- Les jetons de connexion restent sur l'appareil ; un éventuel serveur commun ne ferait que relayer.
- Telegram et WhatsApp écartés ; iMessage d'abord, SMS en secours. Aucune validation par SMS : l'expéditeur peut
  être usurpé.
- Accès complet au disque accordé à `akastand` pour lire Messages (risque accepté, `docs/AUDIT.md` S16).
- Période d'apprentissage : 14 journées actives, en pause à la voix ou d'un geste. Les gestes sont résumés chaque
  nuit puis effacés ; les numéros de 8 chiffres ou plus et les jetons d'URL sont masqués.
- Vérification du HUD par les cadres, en texte, sans image (trop cher en jetons).
- Voix à la maison sur l'abonnement Claude, sans réflexion ; cerveau fort par l'outil `cerveau_fort` ; Eden pour
  le téléphone ; transcription toujours locale (05/12, ⚠️ les phrases vont chez Anthropic aux États-Unis au lieu de
  Bedrock en Europe).
- L'animation d'entrée des vagues est rangée dans le skill `.claude/skills/hud-entree-vagues`.
- **En attente de Monsieur** :
  - S14 : la phrase secrète tapée dans Messages reste dans l'historique ; faut-il une phrase écrite différente de
    la phrase orale ?

## 8. Phase 9 — Modèles

But : une conversation qui paraît naturelle, avec un premier mot en moins de 0,8 s, sans perdre la qualité des
outils, la voix d'Alfred ni la vie privée.

### 8.1 Mesures du 05/12 (`akastand selftest vitesse`, environ 20 vrais appels)

| Cerveau | Phrase simple | Phrase qui fait réfléchir |
|---|---|---|
| Eden, Sonnet 5.5 sur Bedrock en Europe (actuel) | 0,5–0,9 s | 1,7–3,5 s (100 à 200 jetons de réflexion) |
| Eden, Haiku 5.5 sur Bedrock en Europe | 0,7 s | 1,7–5,1 s (environ 260 jetons de réflexion) |
| Eden, Anthropic en direct | 0,6 s | 2,5 s |
| Abonnement Claude (`claude -p`, `--effort low`) | 0,9–1,1 s (3,9 s au lancement, effacés par `warm_session`) | 1,0–1,3 s |

- **Cache** : il marche chez Eden. Dès la 2e réplique, 3 698 jetons de consignes sur 3 700 sont relus depuis le
  cache. Rien à gagner de ce côté.
- **Le délai vient de la réflexion de Claude**, qu'Eden laisse active quoi qu'on envoie. Essayés sans effet
  fiable :
  - `reasoning_effort` à `none`, `minimal` ou `low` ;
  - `thinking: {type: disabled}` ;
  - `reasoning: {enabled: false}`.
- Le reste de la chaîne :
  - fin de phrase : 250 à 700 ms (Smart Turn) ;
  - transcription : Whisper ne commence qu'après la fin de la phrase ;
  - voix : environ 0,3 s avant la première syllabe.

### 8.2 Ce qui existe déjà

**Fait le 05/12 :**
- **Transcription locale rapide et anticipée** (`akastan-voice/src/stt.rs`, `home.rs`).
  - Sans le repli de Whisper (`temperature_inc = 0`), une transcription passe de 1,1 s à 0,3–0,6 s.
  - Le découpeur signale le début de chaque pause (`Seg::Pause`). La transcription part en fond et sert si
    Monsieur ne reprend pas.
  - Attente après la fin de phrase : de 257–612 ms à 0–126 ms (exemple `stream_bench`).
  - Hors conversation, l'anticipation ne part que si le détecteur dédié a entendu « Alfred ».
- **Accusés de réception** (`akastand/src/remote_home.rs`).
  - Trois phrases synthétisées une fois avec la voix d'Alfred, gardées dans `voix-cache/`.
  - Jouées sans réseau quand un outil travaille depuis 400 ms et qu'Alfred n'a rien dit.
  - Jamais pour un simple affichage.
- **Routeur.**
  - La conversation tourne sur un cerveau vif (Claude, `--effort low`).
  - L'outil `cerveau_fort` (`engine.rs`, `heavy_tool`) confie une tâche de réflexion au fournisseur
    `brain.heavy_provider` : mêmes outils, contamination propagée.
  - `akastand selftest routeur` : 5 sur 6.

**Déjà là avant :**

- **9.4 Détecteur dédié du mot « Alfred » : ✅ fait.**
  - Code : `akastan-voice/src/kws.rs`.
  - Voix de Monsieur apprise : `alfred-voix.json`, via `akastan apprendre-alfred`.
  - Coût : quelques millisecondes au lieu de réveiller Whisper.
- Aiguillage sans cerveau pour l'heure, la date et les minuteurs (`fastpath.rs`).
- Un modèle par besoin, réglable (`[brain]`), et `reasoning_effort` par fournisseur (`Provider.reasoning_effort`).
  Si la valeur est un objet JSON, ses champs sont ajoutés tels quels au corps de la requête.
- Session prête d'avance, Code Mode MCP (moins d'outils décrits à chaque tour), interruption par la voix
  (barge-in), voix en flux.

### 8.3 Plan proposé, du plus rentable au plus radical

| # | Tâche | Gain attendu | Coût ⚠️ |
|---|---|---|---|
| 9.0 | ✅ (05/12) **Choisir le cerveau de la voix**. Recommandé : l'abonnement Claude pour la maison ; Eden pour le téléphone et le reste. | Phrase qui fait réfléchir : environ 1 s au lieu de 2 à 3,5 s | Compte sur le forfait Claude ; les phrases vont chez Anthropic (États-Unis) au lieu de Bedrock en Europe |
| 9.1a | Remplacée par le routeur (9.2) : le cerveau de la conversation est déjà vif. **Première phrase par un modèle rapide.** Haiku (ou un modèle sans réflexion) dit tout de suite une phrase utile ou une simple prise en compte, pendant que le cerveau principal travaille. | Silence perçu sous 0,8 s | Un petit appel en plus par tour ; risque de première phrase contredite par la suite |
| 9.1b | ✅ (05/12) **Formules préenregistrées** (« Bien, Monsieur », « Un instant ») jouées sans réseau quand un outil prend du temps. | Plus de silence pendant les outils | Aucun ; ne réduit pas le vrai délai |
| 9.1c | **Démarrage anticipé.** Préparer la réponse dès 400 ms de pause, et l'abandonner si Monsieur reprend la parole. | 300 à 500 ms | Appels gâchés ; à brancher sur Smart Turn |
| 9.1d | ✅ (05/12) **Transcription anticipée, en local** (et non Scribe) : lancée à chaque pause, prête quand Smart Turn conclut. | 250 à 600 ms | Le grand modèle tourne un peu plus souvent pendant la parole (carte graphique) |
| 9.2 | ✅ (05/12, première version) **Routeur.** Chaque tâche part vers le bon modèle : conversation (rapide), raisonnement et outils (fort), tri local (Ollama), lecture d'écran, apprentissage. Partir de `fastpath.rs` et de `[brain]`. | Coût et délai adaptés à chaque tâche | Complexité ; à mesurer dans Alfred Medic |
| 9.3 | **Étude « parole à parole »** (un modèle qui écoute et parle directement, comme OpenAI Realtime ou Gemini Live, ou un modèle local). À vérifier : qualité des appels d'outils, voix d'Alfred gardée (ElevenLabs « Paul K »), prix à la minute, audio qui quitte le Mac. Ce modèle serait une façade qui délègue au cerveau dès qu'il faut agir. | 0,3 à 0,5 s | ⚠️ Tout l'audio part chez le fournisseur ; il faudrait refaire la personnalité et la validation des actions ; prix plus élevé. Choix à écrire avec ses coûts avant de coder. |
| 9.4 | Détecteur du mot « Alfred » | — | ✅ fait |

**Mesure de réussite** : `akastand selftest vitesse` pour le cerveau seul. Pour la vraie conversation, Alfred
Medic > Fiabilité > « Délai jusqu'au premier mot » (moyenne de la semaine) et les lignes `minutage :` du journal.
Objectif : sous 0,8 s pour les phrases simples, sous 1,5 s avec un outil.

## 9. Interfaces à garder propres pour un produit

Akastan est l'outil de Monsieur. Trois de ses choix seraient des murs pour un inconnu :
- l'accès complet au disque pour lire Messages ;
- les mots de passe d'application au lieu d'OAuth ;
- Ollama, Linphone et la ligne SIP OVH configurés à la main.

On ne les change pas maintenant. Mais **tout nouveau code de ces couches passe par une interface (trait Rust)**,
pour pouvoir brancher plus tard OAuth ou un relais géré sans refaire le noyau.

| Couche | Déjà derrière un trait | Pas encore |
|---|---|---|
| Cerveau | `Session` (akastan-brain), `Backend` (llm) | — |
| Connecteurs | `Connector` (lecture, actions) | L'authentification de chaque connecteur (mot de passe d'application, clés) est dans le connecteur. Cible : un trait `Credentials` (mot de passe d'application aujourd'hui, OAuth ou relais demain). |
| Secrets | `secrets::Backend` (trousseau, coffre fichier) | — |
| Validation | `ApprovalNotifier`, `Judge` | — |
| Alertes et appels | `Escalation` (pipeline) | `call.rs` / `phone.rs` parlent directement à Linphone/OVH (rsipstack). Cible : un trait `Telephony` (appeler, raccrocher, flux audio). |
| Canal écrit | — | `text.rs` lit `chat.db` et envoie par AppleScript. Cible : un trait `TextChannel` (recevoir, envoyer, service), iMessage d'abord, relais géré ensuite. |
| Voix | `AudioOut` | La synthèse est le type `ElevenLabs` ; un trait `Tts` permettrait une autre voix. |

## 10. Pièges connus

- `cargo fmt` est interdit : il reformaterait des fichiers entiers.
- Python 3.15 n'est pas pris en charge par graphify : utiliser `uv tool install --python 3.13 graphifyy`.
- La base `akastan.db` est chiffrée : `sqlite3` ne peut pas la lire. Passer par le code (`Db`, `kv_get`).
- Les transcriptions s'effacent après 24 h. Pour étudier les vraies conversations, il faut un relevé ajouté au code
  (comme `manque_signaler`), pas une fouille après coup.
- Les commandes `sudo` ne marchent pas dans le terminal de l'agent ; utiliser
  `osascript -e 'do shell script "…" with administrator privileges'`, qui ouvre la fenêtre de mot de passe.
- Chaque essai `selftest ton` ou `selftest vitesse` fait de vrais appels payants (quelques centimes).
- Un outil absent d'un essai peut faire inventer une erreur au modèle. Exemple : sans l'outil « terminer »,
  `selftest vitesse` répond « je n'ai pas pu clore la session ». Ce n'est pas un bug du produit.
