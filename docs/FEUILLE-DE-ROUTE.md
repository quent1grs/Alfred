# Feuille de route (04/12/2026, mise à jour le 12/12/2026)

Tout ce qui reste à faire, dans l'ordre. Elle réunit la vision ([`VISION.md`](VISION.md)), ce qu'on reprend de Nod
([`ETUDE-NOD.md`](ETUDE-NOD.md)) et les corrections du 04/12. Historique technique : [`PLAN-RUST.md`](PLAN-RUST.md).

**Règles valables pour toutes les phases**

- **Alfred apprend de Monsieur**, pas l'inverse : il comprend le pourquoi, pas seulement le geste.
- **Client léger, noyau lourd** : le client écoute, parle, affiche des cartes ; navigateur, modèles, analyse et
  apprentissage tournent sur le noyau.
- **L'écran est lu tant qu'Alfred est éveillé** (conversation en cours) ou en mode apprentissage, jamais quand il
  dort ; pas de carte témoin (décidé le 04/12, après coup).
- **Jamais d'autonomie pour l'argent ni l'irréversible**, quelle que soit la confiance acquise.
- **Rien sans essai réel** : chaque phase se termine par un essai avec Monsieur, pas seulement par des tests.
- Les modèles (parole à parole, routeur) viennent en dernier (phase 9).

## Phase 0 — Fiabilité (tout de suite)

| # | Tâche | Terminé quand |
|---|---|---|
| 0.1 | ✅ Recompiler et relancer avec les corrections du 04/12 (pas d'appel la nuit pour une alerte, débrief réglable à la voix, passages manqués sautés) | le noyau qui tourne contient ces corrections |
| 0.2 | ✅ (code) Régler l'heure du débrief ou du briefing retire la veille qui faisait doublon ; reste à le dire une fois à Alfred | un seul débrief à 19 h 30 |
| 0.3 | ✅ (code) Une alerte de trésorerie par jour et par compte au plus ; reste à vérifier si celle du 04/12 était vraie | plus d'alerte répétée pour le même découvert |
| 0.4 | ✅ (code) Mac éveillé sur secteur (`caffeinate -s`, réglage Général > Rythme de la journée ; ⚠️ un peu plus d'énergie) | le débrief arrive même Mac fermé sur secteur |
| 0.5 | 🟡 Outils `horaire.programmer` (débrief, briefing) et `reglage_changer` (heures calmes, délai d'absence) ; chaque demande sans outil est notée par Alfred (`manque_signaler`) et listée dans Alfred Medic > Fiabilité ; reste à ajouter les outils qui y reviennent | chaque réglage courant se change à la voix |
| 0.6 | ✅ Noyau lancé comme service depuis `/Applications`, journal dans `~/Library/Logs/akastand.log` | journal lisible après un redémarrage |
| 0.7 | ✅ Les 8 plantages : fermeture de ggml/Metal en quittant, corrigée par `31cf134` ; aucun depuis | aucun plantage non compris |
| 0.8 | Essais réels restants : agenda du Mac (EventKit), Scribe en appel, mémoire à la voix | chacun essayé une fois |
| 0.9 | ✅ Commit des corrections, de la vision et du plan | historique à jour |
| 0.10 | ✅ Plus de demande du trousseau à chaque compilation : coffre macOS dans un fichier chiffré (⚠️ recul noté dans `AUDIT.md`, S2 bis) | aucune fenêtre après une recompilation |

## Phase 1 — Un Alfred naturel

| # | Tâche | Terminé quand |
|---|---|---|
| 1.1 | ✅ (consignes, essai 2/2) Après un accord (« oui », « vas-y »), il agit et répond en deux ou trois mots, sans redire la règle | sur 10 accords, aucune reformulation |
| 1.2 | ✅ (consignes + garde : après « montre-moi… », la voix se tait dès que l'affichage est fait) Il ne commente plus ce qui s'affiche | aucune description de carte à voix haute |
| 1.3 | ✅ (mesure dans Alfred Medic : mots par réponse, semaine et précédente) Réponses courtes par défaut, détail sur demande | réplique moyenne mesurée et en baisse |
| 1.4 | ✅ `akastand selftest ton` (4 cas, cerveau réel) — Jeu d'essai de conversations relancé à chaque changement de consignes | les régressions de ton se voient avant Monsieur |

## Phase 2 — Il voit ce que je regarde

| # | Tâche | Terminé quand |
|---|---|---|
| 2.1 | ✅ (code ; essai réel à faire) Outil `ecran_lire` : lecture unique à la demande pendant un appel. À l'appel (voix ou ⌥ Espace) : texte sélectionné, fenêtre active (accessibilité), page web (Safari, Chrome), PDF (Aperçu) | « résume-moi ça » marche sans copier-coller |
| 2.2 | ✅ Coup d'œil toutes les 2 s pendant qu'Alfred est éveillé (app, fenêtre, page, sélection), joint à la phrase de Monsieur quand il change ; texte entier (PDF) par `ecran_lire` ; plus de carte « Écran lu » (décidé le 04/12) | « ça » désigne ce qu'il a devant lui, sans appel d'outil |
| 2.3 | ✅ (code ; essai réel à faire) `calendar.ajouter` (EventKit), sans carte, Alfred dit « Événement ajouté » — Lecture et action enchaînées : « résume ce contrat et note la date de préavis dans mon agenda » | une phrase, aucune carte |
| 2.4 | ✅ outil `hud_voir` — **Il voit son propre HUD, en contenu** : le noyau garde le contenu de chaque surface affichée (texte, chiffres, lieu, résultats), pas seulement sa place ; Alfred sait ce que Monsieur a sous les yeux sans le décrire | « la deuxième ligne, c'est quoi ? » trouve la bonne réponse |
| 2.5 | ✅ (code, sans image, décidé le 04/12 : outil `hud_verifier`, cadres relevés par le client, dépassement, chevauchement, taille, texte trop serré ; une image seulement sur demande, plus tard) **Il voit son propre HUD, en image**, sur demande ou pour vérifier une carte qu'il vient de composer : le client capture seulement ses propres fenêtres, réduites, et les envoie au noyau ; rien en continu | Alfred repère lui-même une carte illisible ou mal placée |

## Phase 3 — Prêt à valider, en confiance

| # | Tâche | Terminé quand |
|---|---|---|
| 3.1 | ✅ déjà le cas : toute validation passe par la même fenêtre (Valider / Ignorer, 15 s) — Une seule carte d'action partout : ce qu'il va faire, Valider / Ignorer, puis elle s'efface | même carte pour mail, agenda, fichiers, SMS |
| 3.2 | ✅ juge local (Ollama) sur les seules paroles des 5 dernières minutes ; irréversible (GitHub, MCP, litière) et envoi après contenu externe : toujours la carte ; doute ou délai : la carte — Contrôle « était-ce demandé ? » : règle fixe pour l'irréversible ; juge qui ne lit que les paroles de Monsieur ; contamination gardée en filet | une action demandée part sans carte |
| 3.3 | ✅ coût par tour (claude : écart du cumul de session ; API : `include_usage`), par origine et par veille dans Alfred Medic, estimation à la création d'une veille, plafond (Réglages > Modèles) qui suspend les veilles — Coût visible : coût par échange, par veille, par tâche ; coût estimé à la création d'une veille ; plafond mensuel (tours d'abonnement avec Claude) | coût du mois visible dans Alfred Medic |
| 3.4 | ✅ (code ; essai réel à faire) factures repérées sans modèle (objet, début du texte, pièces jointes) ; consigne « brouillon prêt, je l'envoie ? » — Mails : factures et demandes importantes repérées, brouillon de réponse prêt | « oui, envoie » suffit |
| 3.5 | ✅ (code) `gmail.pieces_ranger` vers `~/Documents/<dossier>`, sur carte — Pièces jointes rangées sur validation | une facture reçue finit à sa place |
| 3.6 | ✅ (code) `gmail.boucles` : envoyés il y a 3 à 21 jours, fil sans réponse ; recalcul toutes les 6 h à la relève des mails — Boucles ouvertes : mails sans réponse, remboursements attendus, relances proposées | Alfred signale ce qui traîne |
| 3.7 | ✅ (code) briefing avec factures, anomalie bancaire et relances ; carte 30 min avant un rendez-vous avec invités (à la maison, hors heures calmes) — Briefing du matin unique (agenda, urgences, anomalie bancaire, facture à payer) et briefing 30 min avant un rendez-vous avec invités | rien d'oublié, une page |

## Phase 4 — Une mémoire sûre, et le premier pas

| # | Tâche | Terminé quand |
|---|---|---|
| 4.1 | ✅ citation vérifiée sans modèle (80 % des mots dans une phrase entendue) — `memoire.noter` cite la phrase de Monsieur qui le justifie, vérifiée sans modèle | aucun souvenir tiré d'un mail ou d'une page |
| 4.2 | ✅ (code) style appris chaque semaine des mails envoyés (modèle de la nuit, sans noms ni chiffres), joint à la mémoire de travail ; horaires préférés : à faire — Bloc « style » tiré des mails envoyés (sans noms ni chiffres), horaires préférés des rendez-vous | un brouillon qui sonne comme Monsieur |
| 4.3 | ✅ (code) chaque nuit, au plus 3 propositions (mails, factures, relances, tâches) ; une reprise au briefing ; apprentissage des refus : à faire — Premier pas : chaque nuit, au plus 3 propositions tirées des mails, de l'agenda et des fichiers ; les cartes congédiées font baisser les propositions du même genre | une fonction découverte sans l'avoir demandée |

## Phase 5 — Le navigateur du noyau

| # | Tâche | Terminé quand |
|---|---|---|
| 5.1 | ✅ (essai `akastand selftest navigateur` réussi) Chrome du Mac, ou Chromium téléchargé s'il manque, sans écran sur le noyau, piloté en Rust (`chromiumoxide`), un profil par personne, réseau local refusé, isolé (conteneur sur Linux) | une page lue et remplie par le noyau |
| 5.2 | ✅ Le modèle voit l'arbre d'accessibilité de la page, une capture réduite seulement en secours | moins de jetons qu'avec le HTML |
| 5.3 | ✅ (Réglages > Confidentialité > Identifiants de sites) Coffre : identifiants remplis par le noyau directement dans le champ (`{{identifiant:site}}`), jamais vus par le modèle ; chaque usage journalisé ; codes SMS ou mail remplis de même ; ⚠️ pas de carte bancaire stockée au début | connexion à un site sans que le modèle voie le mot de passe |
| 5.4 | ✅ Sur le client : une carte montre l'étape en cours et le résultat, rien d'autre | client inchangé en charge |

## Phase 6 — Il apprend : observer, comprendre, demander

Il ne recopie pas des gestes : il comprend **ce que Monsieur cherche à obtenir**, ce qui change d'une fois à l'autre,
et pose des questions quand il ne sait pas.

| # | Tâche | Terminé quand |
|---|---|---|
| 6.0 | ✅ (code) **Période d'apprentissage du début**, sans rien demander : relevé continu, habitudes tirées chaque nuit, gestes effacés, barre de chargement dans le menu et les réglages, pause à la voix ou d'un geste | la barre avance chaque journée active |
| 6.1 | ✅ (code ; essai réel à faire) **Mode apprentissage** (déclenché et signalé), **sur tout le Mac, pas seulement le navigateur** (décidé le 04/12) : le client relève app, fenêtre, adresse, clics et saisies avec leur cible d'accessibilité (jamais un mot de passe), sans capture d'écran ; quelques octets par geste, rien hors de ce mode | une démonstration enregistrée sans ralentir le Mac |
| 6.2 | ✅ (code : démonstration jointe aux mails et à l’agenda du jour pour trouver le déclencheur) **Comprendre le contexte** : le noyau relie la démonstration à ce qu'il sait (mail qui l'a déclenchée, agenda, mémoire, fois précédentes) et en tire l'**intention** (« déclarer les revenus du mois »), les **variables** (montant, date, destinataire et d'où elles viennent), les **conditions** (« seulement si la facture dépasse 100 € »), les **préférences** implicites | la procédure s'écrit en intention, pas en clics |
| 6.3 | ✅ (code : web par le navigateur du noyau, apps du Mac par l'accessibilité : `mac.lire`, `mac.agir`) **Savoir-faire réutilisable** : une procédure paramétrée, rejouée dans le navigateur du noyau pour le web, et dans les apps du Mac par l'accessibilité pour le reste, avec les valeurs du jour, réparée quand un site change (première version réparée sur Valider) ; elle s'adapte à un cas voisin au lieu d'échouer | une tâche apprise une fois, refaite le mois suivant avec d'autres valeurs |
| 6.4 | ✅ (code : questions gardées avec le savoir-faire, posées une à une en conversation ; en absence, une par jour par écrit, hors heures calmes, après la phrase secrète) **Il demande quand il doute** : après une démonstration (« le montant change-t-il chaque mois ? »), devant un cas nouveau, ou quand deux souvenirs se contredisent. Les questions sont regroupées et posées au bon moment : à voix haute pendant une pause de Monsieur, sinon en carte, sinon par écrit en absence ; jamais pendant les heures calmes ; quelques questions par jour au plus | une question utile posée au bon moment, aucune la nuit |
| 6.5 | ✅ (code : cartes refusées gardées comme leçons ; chaque nuit, brouillon d'Alfred comparé au mail envoyé du même objet, leçon générale tirée s'il a été retouché, jointe aux connaissances ; valeurs corrigées : même action refaite dans les 3 min avec une ou deux valeurs changées, préférence générale tirée la nuit) **Apprendre des corrections** : chaque brouillon modifié, carte refusée ou valeur corrigée sert de leçon (écart entre ce qu'il a proposé et ce que Monsieur a gardé) | la même correction n'est plus à refaire |
| 6.6 | ✅ (code) **Autonomie progressive** : validations sans modification comptées par savoir-faire ; après 3 ou 4, il propose de le faire seul ; révocable en un clic ; jamais pour l'argent ni l'irréversible | une première tâche déléguée |

## Phase 7 — Joignable partout

| # | Tâche | Terminé quand |
|---|---|---|
| 7.1 | ✅ (code ; essai réel à faire) Canal texte porté par le noyau (`akastand/src/text.rs`) : iMessage d'abord (⚠️ accès complet au disque pour lire les messages reçus, accordé le 04/12), SMS quand Monsieur écrit en SMS ; Telegram écarté (décidé le 04/12) ; WhatsApp écarté (API réservée aux entreprises) | Alfred répond par écrit, phrase secrète d'abord |
| 7.2 | ✅ (code ; cartes Valider signalées par écrit en absence, détail après la phrase) Les questions de la phase 6.4 et les cartes Valider passent aussi par ce canal en absence | une validation faite depuis le téléphone |

## Phase 8 — Installation en 60 secondes

| # | Tâche | Terminé quand |
|---|---|---|
| 8.1 | ✅ Les deux (décidé le 04/12) : l'outil de Monsieur d'abord, un produit ensuite, même code | décision écrite dans `VISION.md` |
| 8.2 | ✅ (agenda, rappels, contacts, Accessibilité : fenêtre de macOS ; accès complet au disque, sans fenêtre possible : le bon panneau s'ouvre seul) Accès système demandés par la fenêtre de macOS au moment utile, jamais un renvoi vers les réglages | aucun réglage à aller chercher |
| 8.3 | ✅ (décidé le 04/12) Pas de client OAuth : comptes personnels (mot de passe d'application, clés du compte de Monsieur), comme aujourd'hui | — |
| 8.4 | ✅ (assistant et Réglages > Cerveau) Préréglage OpenRouter dans l'assistant de démarrage | des dizaines de modèles sans configuration |
| 8.5 | ⏸ Mis de côté pour plus tard (décidé le 04/12) — Si produit : compte Apple ou Google, clés incluses, prix unique | un inconnu parle à Alfred en moins de 60 s |

## Phase 9 — Modèles

| # | Tâche | Terminé quand |
|---|---|---|
| 9.0 | ✅ Mesuré le 05/12 (`akastand selftest vitesse`) : le délai venait de la réflexion de Claude chez Eden, pas du cache ; voix passée sur l'abonnement Claude (`--effort low`), Eden gardé pour le téléphone ; transcription anticipée dès chaque pause, sans repli de Whisper ; accusés de réception joués sans réseau (plan détaillé : [`POUR-UNE-IA.md`](POUR-UNE-IA.md) §8) | premier mot sous 0,8 s (phrase simple), 1,5 s (avec outil) |
| 9.1 | Façade parole à parole | latence et naturel meilleurs que la chaîne actuelle, mesurés |
| 9.2 | 🟡 (05/12) outil `cerveau_fort` vers `brain.heavy_provider`, `akastand selftest routeur` 5/6 ; reste : tri local, lecture d'écran, apprentissage — Routeur derrière : raisonnement et outils, tri local, lecture d'écran, apprentissage | chaque tâche part vers le bon modèle |
| 9.3 | À vérifier avant : appels d'outils, voix d'Alfred gardée, ⚠️ audio qui quitte le Mac si le modèle est hébergé | choix écrit avec ses coûts |
| 9.4 | ✅ (`akastan-voice/src/kws.rs`, voix de Monsieur apprise) Détecteur dédié du mot « Alfred » | 1 ms au lieu de 100 ms par phrase |

## Phase 10 — Comptes, serveur hébergé, nom d'Alfred (09 et 10/12)

Détail des lots : [`PLAN-COMPTES-NOYAU.md`](PLAN-COMPTES-NOYAU.md).

| # | Tâche | Terminé quand |
|---|---|---|
| 10.1 | ✅ Lot 1 : serveur trouvé par `_akastan.<domaine> TXT`, empreinte épinglée, salle d'attente, premier compte administrateur, `public_signup` | appareil inconnu en attente (essai réel) |
| 10.2 | ✅ Lot 2 : accueil refait (goutte, carte en verre fumé), Google, Discord, e-mail + mot de passe (Argon2id, freins par adresse et par appareil), étape « Votre cerveau » retirée | les trois connexions essayées |
| 10.3 | ✅ Choix du serveur : préférences gérées MDM (`fr.akastan.alfred`, `lock_server`), lien `alfred://server/<domaine>` (et l'ancien `akastan://`), saisie, serveur par défaut ; `allowed_domains` (adresse vérifiée seulement) | MDM, lien et domaines essayés |
| 10.4 | ✅ Lot 3 : le serveur à l'administrateur, le reste à chacun. Le noyau refuse et ne renvoie jamais à un membre les réglages et clés du serveur ; page Compte (mot de passe, déconnexion) ; prénom, formule et ambiance gardés par le noyau ; `akastand admin promote` ; dernier administrateur protégé | vue membre essayée (Discord) |
| 10.5 | ✅ MCP personnels : HTTPS public seulement (garde anti-SSRF après résolution DNS, redirections vérifiées), clés dans le coffre du membre, préfixe `moi-` ; MCP v2 (`2026-07-28`) d'abord | ajout refusé sur réseau local, accepté sur un service public |
| 10.6 | ✅ Lot 4 : `akastand` sous Linux sans écran (ni ALSA, ni D-Bus, ni bibliothèque graphique), `packaging/install.sh` (utilisateur `akastand`, `/var/lib/akastand`, unité durcie, `akastand-admin`, clé `systemd-creds` sinon `vault.key`), navigateur facultatif (`--with-browser`) | Debian 13 sous systemd, Mac relié, premier compte administrateur |
| 10.7 | ✅ Renommage : client `alfred` dans `Alfred.app`, noyau `akastand` inchangé ; migration au premier lancement (LaunchAgents réécrits, `Akastan.app` à la corbeille) | migration faite sur le Mac de Monsieur |
| 10.8 | ✅ Voix : carte dans le HUD quand ElevenLabs refuse la clé ; plus d'erreur `RefCell` au lancement (cadre du HUD) | Alfred parle, HUD sous la barre des menus |
| 10.9 | Vérification du numéro par code : envoi SMS OVH écrit (inactif sans compte SMS), choix d'un envoi gratuit à faire | numéro prouvé par un code |
| 10.10 | Avant de distribuer : signature Developer ID et notarisation Apple ; validation Google pour Gmail ; connexion avec Apple ; boucle vidéo de l'accueil | l'app s'ouvre sur un autre Mac sans alerte |
| 10.11 | ⏸ Réserve : client Linux pour ordinateur de bureau (lot 4 bis), seulement s'il y a des utilisateurs Linux | barre de tâches, micro, liens `alfred://` |
| 10.12 | ✅ Réglages refaits (11–12/12) : 6 sections plates, sauvegarde automatique ; portée « Mon espace / Serveur Akastan », onglets Actifs / Catalogue / Autorisations Mac, inspecteur latéral de 368 px (pleine largeur avec « ← Retour » sous 1080 px inspecteur ouvert, 860 px fermé) ; Gmail et Google Agenda séparés, plusieurs comptes Google en un clic | essai réel : inspecteur sous 1080 px |
| 10.13 | ✅ (code ; essai réel à faire) « MCP & API REST » : une API décrite par OpenAPI (JSON ou YAML, 3.x ou Swagger 2) devient un outil par opération ; GET sans validation, écritures avec accord ; jeton Bearer, clé en en-tête ou en paramètre, OAuth 2 (PKCE, application déclarée chez le fournisseur) ; membre : HTTPS public seulement | Petstore ajoutée et appelée depuis les Réglages |
| 10.14 | ✅ Ménage : champs de réglages jamais lus retirés (`phone.ovh_number`, `hud.display`, `hud.hide_after_secs`) ; `brain.sensitive_policy` gardé (lu par le routeur) | réglages relus sans eux |

## Plan d'action du 12/12

Dans l'ordre ; une étape ne commence qu'une fois la précédente validée par Monsieur.

**Étape 1 — Essais réels (sans code)**

1. API REST Petstore et inspecteur sous 1080 px (10.12, 10.13).
2. « Annuler » coupe net la voix, puis « Débrief annulé. » (0.5).
3. Agenda du Mac (`calendar.ajouter`), Scribe en appel, mémoire à la voix (0.8, 2.3).
4. Lecture d'écran (`ecran_lire`), repérage des factures, mode apprentissage (2.1, 3.4, 6.1).
5. iMessage avec l'accès complet au disque (7.1).

**Étape 2 — Code (un commit par tâche, tests et clippy propres)**

1. Interrupteurs séparés Vigile et Factures par boîte mail dans le noyau, reliés à l'inspecteur Gmail.
2. Routeur de modèles (9.2) : tri local, lecture d'écran, apprentissage.
3. Horaires préférés (4.2) et refus appris (4.3).
4. Vérification du numéro par code (10.9) : moyen d'envoi à choisir avec Monsieur avant de coder.

**Étape 3 — Avant distribution (10.10)**

1. Signature Developer ID et notarisation Apple (scripts et configuration).
2. Connexion avec Apple.
3. Boucle vidéo de l'accueil, branchée dès que la vidéo est fournie.
4. Liste de contrôle de la validation OAuth Google (sortie du mode Test, fin du « 403 access_denied »).

**Étape 4 — Réserve (pas de code maintenant)** : façade parole à parole (9.1) et choix du modèle vocal (9.3) ;
client Linux de bureau (10.11).

## Plus tard

- D'agent à agent : dentiste, banque, compagnie aérienne, amis.
- Mesure de la mémoire sur un jeu d'essai public (LongMemEval).
- Connexion par abonnement ChatGPT (conditions à vérifier).
- Client Windows (intégration continue en pause depuis le 28/11). Linux : noyau fait (10.6), client en 10.11.
- Transports en commun (Navitia, clé requise) ; webhooks GitHub (adresse publique requise).
