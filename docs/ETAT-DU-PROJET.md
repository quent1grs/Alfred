# État du projet Alfred / Akastan (15/12/2026, voix mise à jour le 18/12)

Trois parties :

1. Ce qui est fait.
2. Ce qui reste à faire.
3. L'arborescence du projet, avec le rôle de chaque fichier.

Sources : 164 commits du 26/11 au 14/12, [`FEUILLE-DE-ROUTE.md`](FEUILLE-DE-ROUTE.md) et le code. Branche
`intelligence-ambiante`.

---

## 1. Ce qui est fait

### 1.1 Socle et architecture

- **Réécriture complète en Rust natif** (27/11). La version Python est archivée dans le premier commit. Interface en
  GPUI, le moteur de Zed. Aucune technologie web.
- **Noyau et clients séparés** :
  - `akastand` est le noyau. Il tourne en continu et porte les modèles, les connecteurs, la mémoire et le
    navigateur.
  - `alfred` (ancien `akastan`) est le client. Il écoute, parle et affiche le HUD et les réglages.
- **Liaison entre noyau et clients** :
  - QUIC au départ, puis iroh (pair à pair, sans port ouvert) depuis le 09/12.
  - Protocole versionné dans `akastan-link/src/proto.rs`.
  - Les requêtes au noyau ont une durée maximale : plus d'attente sans fin quand la liaison tombe.
  - Le point d'accès vit aussi longtemps que la connexion. Avant, le client perdait le noyau au bout de 30 s.
  - L'ancienne liaison d'un appareil relancé ne retire plus la nouvelle.
- **Services système** :
  - `akastand service install` installe un LaunchAgent sur macOS ou une unité systemd sur Linux.
  - Le noyau se lance depuis `/Applications`. Son journal est `~/Library/Logs/akastand.log`.
  - Le client s'ouvre avec la session.
- **Mises à jour signées** en Ed25519 (`akastan-link/src/update.rs`, clé publique dans `packaging/update-key.pub`).
- **Stockage** :
  - Base SQLite chiffrée avec SQLCipher (AES-256).
  - Coffre de secrets dans un fichier JSON chiffré. Il n'y a plus de demande du trousseau à chaque compilation ; ce
    recul est noté dans `AUDIT.md`, S2 bis.
- **Compilation** : pas de cache incrémental, pour éviter des dizaines de Go. Exécutables de développement signés
  « Akastan » (`packaging/make-signing-cert.sh`).
- **Arrêt propre** : sortie sans destructeurs C++, ce qui supprime les plantages ggml/Metal en quittant. Aucun
  plantage inexpliqué depuis le commit `31cf134`.
- **Reprise des réglages de la version Python**, une seule fois (`akastan-core/src/migrate.rs`).

### 1.2 Voix et conversation

- **Réveil sur « Alfred »** (`fusion.rs`), même pendant une vidéo sur les haut-parleurs :
  - Le mot est cherché en flux toutes les 80 ms : openWakeWord plus alignement DTW, appris sur la voix de Monsieur
    (`akastan apprendre-alfred`). Il ne fait que proposer un candidat.
  - La voix de Monsieur doit passer l'empreinte (au moins 4,5 ; 3,0 quand le Mac joue du son).
  - Parakeet confirme toujours « Alfred » sur un extrait de 1,7 s centré sur le mot (`wakeclip.rs`). Seules quelques
    graphies strictes sont admises. Il tourne sur une tâche à part, jamais dans la boucle du micro.
  - Quand le Mac joue : seconde écoute de la phrase entière, puis VoxLock en dernier recours, avant de refuser.
  - Aucun réveil sans « Alfred » entendu par Parakeet.
- **Transcription locale** (`asr.rs`) :
  - Parakeet TDT 0.6B v3 (sherpa-onnx, processeur) au quotidien ; Whisper large-v3-turbo (Metal) en repli et pour
    la phrase secrète au téléphone.
  - Détection de voix Silero v6.2.
  - Transcription anticipée dès chaque pause, de 0,3 à 0,6 s au lieu de 1,1 s.
- **Fin de parole sémantique** : Smart Turn v3.2 en Rust pur (tract).
- **Synthèse vocale** :
  - ElevenLabs en flux, phrase par phrase.
  - Accusés de réception joués sans réseau quand un outil traîne.
  - Carte dans le HUD si ElevenLabs refuse la clé ou si le crédit est épuisé.
- **Annulation d'écho en conversation** (`audio/vpio.rs`) :
  - Unité « Voice Processing IO » d'Apple : on peut couper la parole à Alfred sans casque.
  - Elle ne tourne que pendant une conversation, soit environ 20 % d'un cœur. Elle s'arrête 0,2 s après le son de
    départ d'Alfred, sans redémarrer : le son des autres apps revient d'un seul coup.
- **Annulation d'écho au repos** (`echo.rs`, `audio/tap.rs`) :
  - Le son du Mac est lu par un tap Core Audio en stéréo (macOS 14.2 et plus ; ScreenCaptureKit avant).
  - Deux AEC3 (`sonora`, Rust pur) en parallèle : le sévère pour Silero et l'ouverture des phrases, le doux pour le
    mot, l'empreinte et Parakeet (la voix n'y est pas hachée).
  - Micro rééchantillonné en flux, dérive d'horloge bornée et lissée : 23 à 57 dB d'atténuation sur une vidéo seule.
  - Coût d'environ 0,4 % d'un cœur par annuleur.
- **Écoute naturelle** :
  - Une seule réponse quand Monsieur complète ou change sa phrase.
  - Congé local en deux mots (« Bien, Monsieur. »).
  - Plus de redite après l'adieu.
- **Empreinte de la voix de Monsieur** (`speaker.rs`) : ReDimNet2+ (tract), normalisée AS-Norm sur une cohorte de
  28 voix. Seuil de 4,5 au réveil et en conversation : Alfred ne répond pas aux autres voix.
- **VoxLock** (`tse.rs`, `shield.rs`) : extraction de la voix de Monsieur, en conversation en open space et en dernier
  recours au réveil. Jamais en continu au repos.
- **Modes d'écoute** :
  - Parler en appuyant (⌥ Espace maintenu).
  - Détection du casque.
  - Mode open space. Sans empreinte vocale ni casque, on ne peut pas couper la parole à Alfred : c'est voulu.
- **Aiguillage** : l'heure, la date et les minuteurs sont répondus tout de suite, sans le cerveau.
- **Alertes groupées** : une seule annonce (« Trois points méritent votre attention »).
- **Silence devant le Mac** : briefing et fiche de rendez-vous en carte silencieuse quand Monsieur est devant
  l'écran.
- **Annuler un réglage** : Alfred se tait net, puis dit ce qui est annulé (« Débrief annulé. »). Validé en essai réel.
- **Personnalité** :
  - Alfred vouvoie et dit « Monsieur » avec parcimonie.
  - Il confirme en trois mots sans redire la consigne et ne commente pas ce qui s'affiche.
  - Les réponses sont courtes, et leur longueur est mesurée.

### 1.3 Cerveau (modèles)

- **Fournisseurs au choix**, sans rien d'imposé :
  - Claude par abonnement, avec le programme `claude` officiel et un pont MCP interne.
  - API Anthropic native (`x-api-key`, flux SSE).
  - Fournisseurs compatibles OpenAI : Eden AI, Mistral, OpenRouter, LM Studio. Plafond de réponse fixé à 4 096
    jetons.
  - Ollama en local.
- **Un modèle par besoin** : conversation à la maison, au téléphone, résumés, cerveau fort. L'outil `cerveau_fort`
  passe la main au modèle fort. OpenRouter est préréglé dans l'assistant.
- **Vitesse** :
  - Cache, réflexion inscrite au journal et `reasoning_effort` par fournisseur.
  - Mesure par `akastand selftest vitesse`.
  - Premier mot sous 0,8 s pour une phrase simple.
- **Confidentialité** : pseudonymisation locale et réversible avant tout envoi vers le cloud. Les MCP marqués
  « Sensible » sont réellement respectés.
- **Coût visible** :
  - Chaque tour est compté : coût par origine et par veille, affiché dans Alfred Medic.
  - Le coût d'une veille est estimé dès sa création.
  - Un plafond mensuel suspend les veilles.
- **Consignes du cerveau** rangées du plus stable au plus changeant, pour le cache.
- **Jeu d'essai du ton** : `akastand selftest ton`, 4 cas.

### 1.4 HUD (affichage)

- **Fenêtre et interactions** :
  - Plein écran, transparente, traversée par les clics. Elle capte la souris seulement au-dessus d'une carte.
  - Thème clair ou sombre selon ce qui est à l'écran derrière le HUD.
  - Onde d'Alfred flottante.
- **Composition par Alfred** :
  - Format A2UI 1.0 natif : surfaces, composants, données liées, mises à jour en direct.
  - Catalogue : chiffre, courbe, compte à rebours, pastille, toile de dessin animée.
- **Cartes** :
  - Météo en tuiles.
  - Agenda interactif (vue semaine, sélecteur M / S / J).
  - Trajet sur une vraie carte : tuiles OpenStreetMap, Nominatim, OSRM, en voiture, à vélo ou à pied.
  - Résultats web avec « Ouvrir ».
  - Fiche produit, recette ou événement, tirée de schema.org ou d'Open Graph.
  - Vue lecture, vraies images (HTTPS seulement, jamais le réseau local), cours et courbes de marchés.
  - Petite carte « Événement ajouté » (5 s).
- **Gestes sur les cartes** :
  - Tirer pour déplacer.
  - Glisser à deux doigts vers le bord pour congédier.
  - Clic droit pour épingler.
  - Redimensionner.
  - Alfred règle aussi la taille et la position (« mets-la en bas à gauche »).
- **Mini-outils** : un court script Rhai sur une surface (compteur, calculette, convertisseur), sans tour du cerveau.
- **Alfred voit son HUD** :
  - `hud_voir` lit le contenu affiché.
  - `hud_verifier` relève les cadres : dépassement, chevauchement, texte trop serré.
- **Aperçus Quick Look** : un fichier trouvé par Spotlight s'ouvre en lecture seule.
- **Persistance apprise** des cartes après le départ d'Alfred, et **décroissance par indifférence**.
- **Charte actuelle** : verre fumé macOS, bordure neutre, bouton principal blanc, pas de cyan. L'animation d'entrée
  « vagues » est mise de côté ; on peut la réinstaller avec la compétence `hud-entree-vagues`.

### 1.5 Connecteurs et actions

- **Mail** :
  - Gmail par IMAP et mot de passe d'application. Plusieurs comptes Google se connectent aussi en un clic par OAuth.
  - Repérage des factures sans modèle, brouillons prêts à valider.
  - Pièces jointes rangées après validation (`gmail.pieces_ranger`).
  - Boucles ouvertes (`gmail.boucles`) : mails envoyés il y a 3 à 21 jours, restés sans réponse.
- **Agenda** :
  - Agenda du Mac par EventKit, iCal secret, Google Agenda.
  - `calendar.ajouter` sans carte.
  - Copie des rappels dans l'app Rappels.
- **Banque** :
  - Enable Banking et GoCardless, tous deux en lecture seule (DSP2).
  - Règles financières sans modèle ; une alerte de trésorerie par jour et par compte au plus.
- **Internet** :
  - Moteurs de recherche au choix : Staan, Brave, SearXNG, Tavily, Serper, Kagi, Exa, ou un moteur décrit à la main.
  - Marchés : actions, indices, devises, cryptos.
- **Autres services** : GitHub (notifications, webhooks HMAC), météo Open-Meteo, Chromecast, litière PetKit, Contacts
  du Mac.
- **Gestes sur le Mac** : appeler, écrire, ouvrir une app, lancer un Raccourci (`system.rs`).
- **Rappels et alarmes à la voix** :
  - Vraie sonnerie : carillon puis voix chaque minute.
  - Carte urgente avec Arrêter et Reporter ; appel si personne ne répond.
  - Interrupteur général, Ne pas déranger, alarmes sautées.
- **Veilles** :
  - Consignes exécutées seules, toutes les 30 min au plus souvent, ou chaque jour, chaque semaine, une fois.
  - Outils en lecture seule ; compte rendu seulement s'il y a du nouveau.
- **MCP** :
  - Protocole v2 (`2026-07-28`) avec repli sur l'ancien.
  - Code Mode : `mcp__chercher`, `mcp__executer` dans un bac à sable Rhai.
  - OAuth pour les serveurs distants, outils « sans validation ».
  - MCP personnels en HTTPS public seulement, avec garde anti-SSRF.
- **API REST** :
  - Une API décrite par OpenAPI (JSON ou YAML, 3.x ou Swagger 2) devient un outil par opération.
  - Les GET partent sans validation, les écritures demandent l'accord.
  - Authentification par jeton Bearer, clé en en-tête, clé en paramètre ou OAuth 2 avec PKCE.
  - Essai Petstore validé.

### 1.6 Intelligence ambiante (phases 0 à 7)

- **Vigile** :
  - Modèle local uniquement, 4 niveaux : IGNORE, PASSIF, BRIEFING, URGENT.
  - Pré-filtre en amont ; Ollama n'est réveillé que s'il y a du nouveau.
  - Retour « Pas pertinent ».
- **Pont des alertes** vers la conversation, **conscience de l'attention** (Monsieur en appel ou en visio).
- **Action préparée** et « oui » vocal sous garde-fou :
  - Juge « était-ce demandé ? » qui ne lit que les paroles de Monsieur.
  - L'irréversible demande toujours la carte.
- **Corrélation inter-silos** : règles déterministes sur 48 h.
- **Mémoire** :
  - Blocs de travail à la manière de Letta, réécrits par Alfred et rangés la nuit.
  - Mémoire des conversations, résumée la nuit en local.
  - Notes durables avec citation vérifiée : aucun souvenir tiré d'un mail.
  - Personnes déduites du comportement.
  - Droit à l'oubli à voix haute.
  - Mémoire courte plafonnée à 3 800 caractères.
- **Écran** :
  - `ecran_lire` à la demande.
  - Coup d'œil toutes les 2 s pendant qu'Alfred est éveillé, jamais quand il dort.
- **Briefings** :
  - Briefing du matin et débrief du soir.
  - Briefing 30 min avant un rendez-vous avec invités.
  - Propositions de la nuit, 3 au plus.
- **Style d'écriture** appris des mails envoyés, sans noms ni chiffres.
- **« Regarde-moi faire »** :
  - Relevé des gestes sur tout le Mac, période d'apprentissage avec barre de chargement.
  - Le relevé est transformé en savoir-faire écrit en intention.
  - Questions gardées pour plus tard, autonomie progressive (jamais pour l'argent).
- **Apprendre des corrections** : brouillons comparés aux mails envoyés, cartes refusées, valeurs corrigées.
- **Navigateur du noyau** :
  - Chrome sans écran piloté par `chromiumoxide`, avec l'arbre d'accessibilité.
  - Identifiants remplis par le noyau, jamais vus par le modèle.
  - Réseau local refusé.
- **Canal écrit** : iMessage et SMS, phrase secrète d'abord.
- **Téléphone** :
  - Linphone en TLS et SRTP, puis la ligne OVH en secours.
  - Phrase secrète vérifiée en local, Scribe pendant les appels.
- **Alfred Medic** :
  - État et latence de chaque service.
  - Fiabilité sur 7 jours et délai jusqu'au premier mot.
  - Coûts.
  - Demandes sans outil, notées par `manque_signaler`.
- **Robustesse** : Whisper sérialisé, actions expirées retirées, cache MCP, garde bancaire.

### 1.7 Comptes, serveur et accueil (phase 10)

- **Lot 1** :
  - Serveur trouvé par l'enregistrement `_akastan.<domaine> TXT`, empreinte épinglée.
  - Salle d'attente ; le premier compte devient administrateur ; réglage `public_signup`.
- **Lot 2** :
  - Accueil refait : ouverture de la goutte sur fond violet, puis une seule carte de connexion en verre fumé.
  - Connexion par Google, Discord, ou e-mail et mot de passe (Argon2id, freins par adresse et par appareil).
  - « Votre cerveau » et « Âge » retirés de l'accueil.
- **Choix du serveur**, dans cet ordre de priorité :
  1. Préférences MDM `fr.akastan.alfred`, celles de l'utilisateur avant celles de la machine, avec `lock_server`.
  2. Lien `alfred://server/<domaine>` (l'ancien `akastan://` marche encore).
  3. Saisie à la main.
  4. Serveur par défaut.
  - Domaines autorisés (`allowed_domains`), adresse vérifiée seulement. Tout cela est validé en essai réel.
- **Lot 3** :
  - Le serveur appartient à l'administrateur : le noyau ne renvoie jamais à un membre les réglages ni les clés du
    serveur.
  - Page Compte : changer le mot de passe, se déconnecter.
  - Profil gardé par le noyau.
  - `akastand admin promote` ; le dernier administrateur est protégé.
- **Lot 4** :
  - Noyau Linux sans écran : `packaging/install.sh`, utilisateur `akastand`, données dans `/var/lib/akastand`.
  - Unité systemd durcie, `akastand-admin`, clé `systemd-creds` ou à défaut `vault.key`.
  - Chromium facultatif (`--with-browser`). Essayé sur Debian 13.
- **Renommage** : `Alfred.app` contient `alfred` et `akastand`. Migration au premier lancement : LaunchAgents
  réécrits, `Akastan.app` mis à la corbeille.
- **Téléphone de l'utilisateur** : numéro enregistré sans code. L'envoi du code par SMS OVH est écrit mais reste
  inactif.

### 1.8 Réglages (refonte du 11 au 14/12)

- **Six sections plates** : Général, Comptes et services, Voix et modèles, MCP & API REST, Système et
  confidentialité, Administration (pour l'administrateur seulement).
- **Sauvegarde automatique**, recherche par ⌘F.
- **Réglages personnels à la voix** (0.5) :
  - `reglage_changer`, `horaire.programmer`, `reglage.annuler`.
  - Verrou par profil, annulation pendant 15 s.
- **Mise en page** :
  - Deux zones : barre latérale de 220 px et colonne de 880 px.
  - Le détail s'ouvre en sous-page pleine largeur, avec « ← Retour » et un fil d'Ariane.
  - En-tête fixe ; champs empilés sous 860 px.
- **Comptes et services** :
  - Portée Mon espace ou Serveur Akastan.
  - Onglets Actifs, Catalogue et Autorisations Mac. Actifs et Catalogue sont en grille de cartes sur 2 colonnes.
  - Plusieurs comptes Google, boîtes IMAP manuelles.
- **MCP & API REST** :
  - Même grille de cartes : voyant, interrupteur, pastilles (portée, genre, adresse, nombre d'outils).
  - « + Ajouter » propose des cartes « + Choisir ».
  - Clé renouvelable, catalogue d'outils redécouvert.
- **Voix et modèles** : voix et cerveau dans des menus déroulants.
- **Système et confidentialité** :
  - Autorisations macOS et apps exclues en pastilles.
  - Barre d'apprentissage, Medic, appareils.
  - Mémoire repliée.
- **Ménage** : champs de réglages jamais lus retirés.

### 1.9 Essais réels validés

- MDM, lien `alfred://`, domaines autorisés.
- Connexions Google, Discord, et e-mail avec mot de passe.
- Vue membre (Discord).
- Noyau Debian 13.
- Migration vers `Alfred.app`.
- API REST Petstore, mise en page des Réglages.
- « Annuler » coupe la voix.
- Onboarding complet.

---

## 2. Ce qui reste à faire

### 2.1 Tout de suite (moins de 5 min)

1. Couper le mode open space dans Réglages → Voix et modèles, puis vérifier qu'on peut couper la parole à Alfred.
2. Accepter ou supprimer le compte en attente dans Administration.
3. Décider du fichier `.gitattributes`, qui n'est pas suivi par git.

### 2.2 Étape 1 — essais réels, sans code (environ 45 min)

1. Essai 3 : `calendar.ajouter`, Scribe pendant un appel, mémoire à la voix (0.8, 2.3).
2. Essai 4 : `ecran_lire`, repérage des factures, mode apprentissage (2.1, 3.4, 6.1).
3. Essai 5 : iMessage avec l'accès complet au disque (7.1).

### 2.3 Étape 2 — code (1 à 2 jours, un commit par point)

1. Interrupteurs Vigile et Factures séparés pour chaque boîte mail, côté noyau et dans la fiche Gmail.
2. Routeur de modèles (9.2) : brancher le tri local, la lecture d'écran et l'apprentissage.
3. Horaires préférés des rendez-vous (4.2) et refus appris (4.3).
4. Vérification du numéro par code (10.9). Choisir d'abord le moyen d'envoi, idéalement gratuit.
5. 0.5 : ajouter les outils qui reviennent dans la liste « demandes sans outil » d'Alfred Medic.

### 2.4 Étape 3 — avant de distribuer (10.10, environ 1 jour plus les délais d'Apple et de Google)

1. Signature Developer ID et notarisation Apple.
2. Connexion avec Apple.
3. Boucle vidéo de l'accueil, dès que la vidéo est fournie (`welcome-loop.mp4`).
4. Validation OAuth Google : sortir du mode Test pour supprimer l'erreur « 403 access_denied ».

### 2.5 Réserve et plus tard (rien à coder maintenant)

- 9.1 Façade parole à parole ; 9.3 choix du modèle vocal.
- 10.11 Client Linux de bureau ; client Windows (intégration continue en pause depuis le 28/11).
- 8.5 Produit grand public : un inconnu parle à Alfred en moins de 60 s.
- D'agent à agent (dentiste, banque, compagnie aérienne).
- Mesure de la mémoire sur LongMemEval.
- Connexion par abonnement ChatGPT.
- Transports en commun (Navitia) ; webhooks GitHub, qui demandent une adresse publique.
- Animation d'entrée « vagues » du HUD, mise de côté.

---

## 3. Arborescence : où chaque chose est gérée

```
AKASTAN/
├── README.md                         présentation
├── .claude/skills/                   compétences : gpui, hud-entree-vagues (animation mise de côté)
├── .github/workflows/                CI (Windows/Linux en pause)
├── docs/
│   ├── ETAT-DU-PROJET.md             ce fichier
│   ├── FEUILLE-DE-ROUTE.md           phases 0 à 10, plan d'action du 12/12
│   ├── VISION.md                     vision produit (zéro config, autonomie progressive)
│   ├── PLAN-COMPTES-NOYAU.md         lots 1 à 4 (comptes, serveur, Linux)
│   ├── PLAN-INTELLIGENCE-AMBIANTE.md phases de l'intelligence ambiante
│   ├── PLAN-RUST.md                  historique technique de la réécriture
│   ├── POUR-UNE-IA.md                passation du projet à une autre IA
│   ├── AUDIT.md                      audit de sécurité
│   ├── ESSAIS.md                     protocole d'essais réels
│   └── ETUDE-NOD.md                  ce qu'on reprend de Nod
├── research_notes/, reports/         notes de recherche (HUD piloté par IA)
├── graphify-out/                     graphe de connaissance du code
└── core/
    ├── Cargo.toml                    espace de travail (version 0.2.0, édition 2024)
    ├── packaging/
    │   ├── Info.plist                bundle Alfred.app (fr.akastan.alfred, schéma alfred://)
    │   ├── entitlements.plist        droits macOS (micro, agenda, runtime renforcé)
    │   ├── akastand.service          unité systemd durcie
    │   ├── install.sh                installation Linux (--with-browser, systemd-creds/vault.key)
    │   ├── make-signing-cert.sh      certificat de signature de développement
    │   ├── update-key.pub            clé publique des mises à jour signées
    │   └── icons/                    icônes
    └── crates/
        ├── akastan/                  CLIENT (binaire `alfred`)
        │   └── src/
        │       ├── main.rs           point d'entrée, commandes, migration Akastan.app → Alfred.app
        │       ├── device.rs         appairage, liaison au noyau, écoute, voix, présence
        │       ├── learn.rs          mode apprentissage : relevé des gestes sur tout le Mac
        │       └── screen_read.rs    lecture d'écran pendant qu'Alfred est éveillé
        │
        ├── akastand/                 NOYAU (binaire `akastand`)
        │   └── src/
        │       ├── main.rs           point d'entrée, service, selftest, admin promote, pair
        │       ├── server.rs         sert les appareils : appairage, connexion, requêtes des réglages
        │       ├── hub.rs            un profil en marche (moteur, appareils, présence)
        │       ├── engine.rs         moteur : connecteurs → pipeline → escalade (maison/téléphone)
        │       ├── service.rs        LaunchAgent / systemd
        │       ├── accounts.rs       comptes, rôles, Argon2id, salle d'attente, allowed_domains
        │       ├── sso.rs            connexion Google / Discord (OAuth 2 PKCE)
        │       ├── devices.rs        appareils appairés, codes d'appairage
        │       ├── personal.rs       réglages personnels à la voix (reglage.changer/annuler, horaire.programmer)
        │       ├── remote_home.rs    conversation sur l'appareil où est Monsieur
        │       ├── alfred.rs         outils d'Alfred en conversation (HUD, météo, rappels, MCP…)
        │       ├── fastpath.rs       aiguillage sans cerveau (heure, date, minuteurs)
        │       ├── code_mode.rs      Code Mode MCP (chercher / exécuter en Rhai)
        │       ├── alarms.rs         alarmes et rappels
        │       ├── watches.rs        veilles
        │       ├── attention.rs      Monsieur est-il occupé (appel, visio)
        │       ├── correlation.rs    corrélation inter-silos (capteur toutes les 15 min)
        │       ├── corrections.rs    apprendre des corrections (brouillons vs envoyés)
        │       ├── learn.rs          « Regarde-moi faire » : savoir-faire, questions
        │       ├── autonomy_tools.rs retouche d'action à la voix, autonomie progressive
        │       ├── memory_tools.rs   droit à l'oubli à voix haute
        │       ├── screen.rs         contenu du HUD vu du noyau (hud_voir, hud_verifier)
        │       ├── shown.rs          ce qu'Alfred trouve s'affiche seul (web, fiches, cours)
        │       ├── widgets.rs        mini-outils Rhai du HUD
        │       ├── browser.rs        navigateur du noyau (chromiumoxide)
        │       ├── files.rs          trouver un fichier (Spotlight), aperçu
        │       ├── system.rs         gestes sur le Mac (appeler, écrire, Raccourcis)
        │       ├── appareils.rs      Chromecast, PetKit
        │       ├── text.rs           canal écrit (iMessage, SMS)
        │       ├── phone.rs          Alfred au téléphone (Linphone puis OVH)
        │       ├── call.rs           déroulé d'un appel, phrase secrète
        │       ├── sms.rs            code SMS OVH (vérification du numéro, inactif)
        │       ├── medic.rs          Alfred Medic côté noyau
        │       └── ollama.rs         Ollama lancé à la demande
        │
        ├── akastan-core/             CŒUR PARTAGÉ (domaine, stockage, mémoire, règles)
        │   └── src/
        │       ├── settings.rs       réglages non secrets (settings.toml)
        │       ├── secrets.rs        coffre chiffré
        │       ├── store.rs          SQLite chiffré (SQLCipher)
        │       ├── profiles.rs       un profil par personne
        │       ├── domain.rs, error.rs  types partagés
        │       ├── pipeline.rs       capteurs → règles/pré-filtre/Vigile → anti-spam → heures calmes
        │       ├── vigile.rs         niveau d'attention par modèle local
        │       ├── memory.rs         mémoire du Vigile (anti-spam, ré-alerte)
        │       ├── proactive.rs      pont alertes → conversation
        │       ├── correlate.rs      règles de corrélation inter-silos
        │       ├── actions.rs        actions d'Alfred, file de validation
        │       ├── autonomy.rs       autonomie progressive
        │       ├── blocks.rs         mémoire de travail en blocs (Letta)
        │       ├── notes.rs          mémoire durable (citation vérifiée)
        │       ├── people.rs         personnes et importance
        │       ├── journal.rs        mémoire des conversations
        │       ├── indifference.rs   décroissance par indifférence
        │       ├── linger.rs         persistance apprise des cartes
        │       ├── hud.rs            modèle du HUD
        │       ├── ui.rs             A2UI 1.0 natif
        │       ├── llm.rs            routeur local / cloud, garde de confidentialité
        │       ├── anthropic.rs      API Messages directe
        │       ├── anonymizer.rs     pseudonymisation avant le cloud
        │       ├── finance.rs        règles financières (0 jeton)
        │       ├── scheduler.rs      briefing, débrief, rappels
        │       ├── usage.rs          coût par tour et par mois
        │       ├── system.rs         gestes système (modèle)
        │       └── migrate.rs        reprise des réglages Python
        │
        ├── akastan-brain/            CERVEAU (fournisseurs, outils, MCP, REST)
        │   └── src/
        │       ├── lib.rs            fournisseurs de modèles
        │       ├── claude.rs         Claude par abonnement (programme `claude`)
        │       ├── bridge.rs         pont MCP interne vers `claude`
        │       ├── anthropic.rs      API Anthropic en flux SSE
        │       ├── openai.rs         fournisseurs compatibles OpenAI
        │       ├── persona.rs        personnalité d'Alfred par canal
        │       ├── tools.rs          boîte à outils du cerveau
        │       ├── mcp.rs            client MCP (stdio, HTTP, v2 + repli)
        │       ├── mcp_auth.rs       authentification MCP (clé, OAuth)
        │       ├── rest.rs           API REST par OpenAPI
        │       └── guard.rs          garde anti-SSRF des MCP/API personnels
        │
        ├── akastan-connectors/       CONNECTEURS
        │   └── src/
        │       ├── gmail.rs, imap.rs              mail (factures, pièces, boucles)
        │       ├── google.rs                      compte Google OAuth, agenda Google
        │       ├── calendar.rs, calendar_mac.rs, ics.rs   agendas
        │       ├── reminders_mac.rs, contacts_mac.rs      Rappels, Contacts du Mac
        │       ├── enablebanking.rs, gocardless.rs        banque
        │       ├── web.rs, fiche.rs                       recherche, lecture, fiches schema.org
        │       ├── markets.rs, weather.rs, route.rs       marchés, météo, trajets
        │       ├── github.rs, cast.rs, petkit.rs          GitHub, Chromecast, litière
        │       └── lib.rs
        │
        ├── akastan-voice/            VOIX
        │   └── src/
        │       ├── home.rs           Alfred à la maison (mot, conversation, coupure de parole, tâche Parakeet)
        │       ├── audio.rs          micro/haut-parleur (cpal), rééchantillonnage en flux
        │       ├── audio/vpio.rs     annulation d'écho Apple en conversation (Voice Processing IO)
        │       ├── audio/tap.rs      son du Mac par tap Core Audio (stéréo), référence de l'annulation au repos
        │       ├── audio/ring.rs     tampon circulaire sans verrou du tap
        │       ├── echo.rs           double AEC3 sonora (sévère et doux), dérive d'horloge
        │       ├── fusion.rs         décision du réveil : empreinte, mot, avis de Parakeet
        │       ├── wakeclip.rs       extrait envoyé à Parakeet, capture de diagnostic (ALFRED_DEBUG_AUDIO=1)
        │       ├── kws.rs            détecteur du mot « Alfred » (openWakeWord + DTW, en flux)
        │       ├── asr.rs, transcript.rs  Parakeet TDT 0.6B v3 et Whisper, transcription d'une phrase
        │       ├── stt.rs, models.rs whisper.cpp, Silero v6.2, téléchargement des modèles
        │       ├── turn.rs           fin de parole Smart Turn
        │       ├── tts.rs, mouth.rs  ElevenLabs, lecture sur l'appareil
        │       ├── speaker.rs        empreinte vocale ReDimNet2+ (AS-Norm)
        │       ├── tse.rs, shield.rs VoxLock, bouclier open space
        │       ├── ptt.rs, headset.rs, ambient.rs   parler en appuyant, casque et capot, bruit
        │       ├── stats.rs          mesures de l'écoute pour Alfred Medic
        │       ├── text.rs           normalisation, phrase secrète, graphies d'« Alfred »
        │       ├── sip.rs, media.rs  SIP, RTP/SRTP, Opus
        │       └── scribe.rs         ElevenLabs Scribe en appel
        │
        ├── akastan-link/             LIAISON NOYAU ↔ CLIENTS
        │   └── src/
        │       ├── proto.rs          messages et version du protocole
        │       ├── transport.rs      iroh (QUIC pair à pair)
        │       ├── client.rs         côté appareil : empreinte, appairage, requêtes
        │       ├── server_choice.rs  MDM, lien alfred://, saisie, défaut
        │       └── update.rs         mises à jour signées
        │
        └── akastan-ui/               INTERFACE GPUI
            └── src/
                ├── lib.rs            fenêtres, démarrage de l'interface
                ├── hud_view.rs       HUD plein écran
                ├── surface_view.rs   rendu des surfaces A2UI
                ├── cards.rs, chart.rs, tiles.rs   cartes, courbes, carte OSM
                ├── confirm_view.rs   carte Valider / Ignorer
                ├── theme.rs, fx.rs, backdrop.rs, native.rs   charte, animations, luminosité, fenêtres macOS
                ├── layout.rs         cadres des cartes (hud_verifier)
                ├── tray.rs           barre de menu
                ├── welcome.rs        accueil grand public (huit écrans)
                ├── drop_intro.rs, ambience.rs, companion.rs, step_wave.rs   goutte, fond, carte compagnon
                ├── onboarding.rs     assistant de démarrage (appairage)
                ├── voice_calib.rs, enroll.rs   calibrage et empreinte de la voix
                ├── services.rs, live.rs   compte, e-mails, téléphone derrière l'accueil
                ├── autostart.rs, idle.rs, mic_modes.rs   ouverture à la session, inactivité, modes du micro
                ├── gallery.rs        galerie du design system (--gallery)
                ├── design/           design system (boutons, composants, icônes, aurora)
                └── settings/
                    ├── mod.rs        fenêtre, barre latérale, recherche, mise en page
                    ├── widgets.rs    briques (rangées, groupes, interrupteurs, champs)
                    ├── inspector.rs  portée, onglets, cartes, sous-page de détail
                    ├── profile.rs    Général : identité, lieu, horaires
                    ├── account.rs    compte, mot de passe, déconnexion
                    ├── connectors.rs Comptes et services (Actifs, Catalogue)
                    ├── phone.rs      numéro, Linphone, OVH
                    ├── voice.rs      voix d'Alfred
                    ├── models.rs     modèles par besoin, fournisseurs
                    ├── mcp.rs        MCP & API REST (grille de cartes)
                    ├── rest.rs       formulaire API REST
                    ├── reminders.rs  rappels, alarmes, veilles
                    ├── privacy.rs    confidentialité, carte des connexions
                    ├── memory.rs     mémoire d'Alfred
                    ├── medic.rs      Alfred Medic
                    ├── devices.rs    appareils, mises à jour
                    └── admin.rs      Administration (admin seulement)
```

### Données hors du dépôt

| Où | Quoi |
|---|---|
| `~/Library/Application Support/fr.Akastan.Akastan/` | réglages (`settings.toml`), profils, coffre, base, `core/` (comptes, appareils, `sso.json`) |
| `~/Library/Logs/akastand.log` | journal du noyau |
| `/Library/Managed Preferences/[<utilisateur>/]fr.akastan.alfred.plist` | préférences MDM |
| `/var/lib/akastand/` (Linux) | données du noyau, profil Chromium |
| `/Applications/Alfred.app/Contents/MacOS/` | `alfred` et `akastand` installés |
