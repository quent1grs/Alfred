# Plan : intelligence ambiante (08/12/2026)

Vision de Monsieur en 5 piliers : corrélation inter-silos, exécution préparée, conscience de l'attention, mémoire
vivante locale, disparition de l'interface. Ce plan les découpe en phases, dans l'ordre validé le 08/12. La table
des contacts (phase 3) peut passer avant la phase 2.

Principes communs : le silence est le comportement par défaut (voir le Vigile, `akastan-core/src/vigile.rs`) ;
tout reste local et chiffré (base SQLCipher) ; aucune boucle de relevé quand un signal du système existe ; c'est à
Alfred d'apprendre de Monsieur, jamais à Monsieur de le configurer.

## Phase 1 : attention et action préparée (piliers 6, 5 socle, 8 début), ~2 j

Garde-fous de Monsieur :
1. Détection du micro : les processus d'Akastan sont exclus (Alfred écoute « Alfred » en permanence).
2. Frappe soutenue : cadence seulement (frappes par seconde), jamais le contenu, pas de boucle énergivore.
3. « Oui » vocal sur une `PreparedAction` : actif seulement quand une carte de confirmation est réellement visible
   sur le HUD, jamais en arrière-plan.

| Étape | État |
|---|---|
| Micro (autre app) et caméra en usage : `akastand/src/attention.rs` (objets processus CoreAudio, CoreMediaIO, écouteurs) | fait 08/12 |
| Frappe soutenue : compteur de touches du système, relevé toutes les 10 s (30 s au repos) | fait 08/12 |
| File d'attente : en appel ou en flow, URGENT de note < 9 gardé ; mini-briefing à la fin (`Pipeline::set_busy`) | fait 08/12 |
| Objet `PreparedAction` porté par l'alerte (réponse à un mail rédigée en local), carte « Confirmer » unique, une seule visible à la fois ; « oui » / « non » / « plus tard » vocal seulement carte à l'écran depuis 0,9 s ; 30 min au plus puis retour au briefing | fait 08/12 |
| Carte retirée dès validation ou refus | fait 08/12 |

## Phase 2 : corrélation inter-silos (pilier 4), ~3 j

État au 08/12 : fait, sauf facture ↔ prélèvement (reporté en phase 5, il faut rapprocher les mouvements bancaires).
`akastan-core/src/correlate.rs` (règles, réservations) et `akastand/src/correlation.rs` (capteur, 15 min) :
trajet trop serré (à pied < 1 km, sinon transports en commun, voiture sans clé Navitia), réservation qui chevauche
un rendez-vous, mail d'une personne vue aujourd'hui (+1 au plus pour le Vigile). Mail « je préviens » prêt quand
un invité est connu. 3 propositions spontanées par jour au plus.

1. Événements normalisés : entités (personnes, lieux, horaires, montants, références) produites par chaque capteur.
2. Extraction locale des confirmations (train, vol, hôtel, restaurant, livraison) au tri du mail.
3. Corrélateur déterministe en Rust sur 48 h : trajet ↔ rendez-vous, rendez-vous sans temps de trajet,
   facture ↔ prélèvement, mail d'une personne vue aujourd'hui.
4. Une corrélation produit une `PreparedAction` combinée (décaler + prévenir), une seule carte « Confirmer ».
5. Contexte écran inclus seulement quand Alfred est éveillé (décision du 04/12).

## Phase 3 : mémoire vivante (pilier 7), ~4 j

Deux principes directeurs (Monsieur, 08/12) :
- **La mémoire se construit 100 % en silence** : aucune notification, aucune carte « J'ai retenu que… ».
- **Alfred apprend de Monsieur**, jamais l'inverse : aucune liste à remplir, aucun réglage obligatoire.

### 3.1 Architecture en trois couches, extraction asynchrone et locale

Extraction en fin de session (conversation refermée) ou pendant la passe nocturne, par le modèle local ; rien ne
part à l'extérieur.

| Couche | Contenu | Existant à réutiliser | À faire |
|---|---|---|---|
| **Courte** (7 jours glissants) | résumés légers des échanges récents, pour garder le fil d'une conversation à l'autre | `journal.rs` : transcriptions 24 h, résumés la nuit, gardés 30 j | résumé dès la fin de session (pas seulement la nuit) ; fenêtre ramenée à 7 j pour le contexte rendu à Alfred |
| **Structurée** | contacts et relations, habitudes, préférences | `blocks.rs` (texte libre), `contacts_mac`, style d'écriture et corrections (`corrections.rs`) | tables `people` (nom, adresses, rôle, fréquence, dernier contact, priorité déduite), `habits` (horaires, durées, ton par destinataire), `preferences` |
| **Procédurale** | règles de silence | `triage_rules` (« Pas pertinent », 08/12) | décroissance par indifférence (3.2) ; règles consultables |

### 3.2 Apprentissage implicite par signaux réels

1. **Écart sur les actions préparées** : quand Monsieur modifie un brouillon, un titre ou un horaire avant de valider
   une `PreparedAction`, l'écart est analysé en arrière-plan (ton, longueur, horaires préférés) ; s'appuie sur
   `corrections.rs` qui compare déjà brouillons et mails envoyés.
2. **Décroissance par indifférence** : 3 alertes du même type ignorées ou fermées de suite (gestes du HUD déjà notés
   dans `hud_feedback`, cartes `alerte-…`) baissent automatiquement la note d'interruption de ce type, sans clic sur
   « Pas pertinent ». Un type = source + genre d'événement (+ expéditeur ou dépôt quand il y en a un). Une seule
   alerte traitée remet le compteur à zéro.
3. **Priorité implicite des contacts** : déduite du comportement réel (vitesse de réponse, fréquence d'échange,
   réunions récentes) ; aucune liste VIP manuelle. La priorité nourrit le Vigile (un mail d'un contact clé pèse plus).
4. **Zéro syntaxe imposée** : la conversation résout le langage naturel et les pronoms (« mon truc de demain »,
   « dis-lui que… ») par le contexte actif : alertes récentes (`proactive.rs`, fait 08/12), carte affichée,
   mémoire courte, contacts.

### 3.3 Droit à l'oubli

- Commandes vocales toujours actives : « oublie ça » (dernier fait ou dernière alerte évoqués), « qu'est-ce que tu
  sais sur moi ? » (résumé lu, par couche), « oublie tout sur X » (personne, sujet : faits, résumés, contact, règles).
- Vue consultable et effaçable dans les réglages, par couche ; l'effacement est réel (suppression dans la base,
  pas un masquage).
- Ces commandes ne demandent jamais de confirmation pour oublier ; une conversation contaminée par du contenu
  externe ne peut pas en revanche **écrire** en mémoire structurée sans l'accord de Monsieur (garde existante des
  blocs).

### 3.5 État au 08/12

Fait : table `people` et priorité implicite (`akastan-core/src/people.rs`, recalcul nocturne, contacts clés +1 pour
le Vigile) ; décroissance par indifférence (`indifference.rs`) ; mémoire courte résumée 30 s après la fin de la
conversation, 7 jours rendus à Alfred ; oubli à voix haute (`akastand/src/memory_tools.rs`) et personnes et règles
effaçables dans Réglages → Mémoire.
Reporté en phase 5 : l'écart sur les actions préparées (il faut d'abord pouvoir modifier une action avant de la
valider, bouton « Modifier » et retouche à la voix). Non fait : iMessage comme source de contacts (il faudrait
l'accès complet au disque).

### 3.4 Ordre de réalisation

1. Table `people` et priorité implicite (peut précéder la phase 2).
2. Décroissance par indifférence (petit, branché sur `hud_feedback` et le Vigile).
3. Mémoire courte en fin de session.
4. Droit à l'oubli (voix + réglages).
5. Écart sur les actions préparées (après la `PreparedAction` de la phase 1).

## Phase 4 : interface ambiante (pilier 8), ~3 j

1. **Affichage contextuel automatique** : une question naturelle qui mobilise un outil visuel (météo, agenda,
   trésorerie, bourse, minuteur, liste) affiche d'office la carte correspondante pendant qu'Alfred répond, sans
   « affiche ». À l'oral, une phrase qui résume l'essentiel, jamais la carte récitée.
2. **Disparition synchronisée avec Alfred** : par défaut, le HUD et ses cartes se retirent en même temps qu'Alfred à
   la fin de l'interaction. Exceptions : action en attente de confirmation, minuteur actif, carte survolée, contenu
   dense en cours de lecture (agenda, trésorerie), selon la persistance apprise (3).
3. **Persistance apprise en silence** (avec la phase 3), par type de carte et par moment de la journée : fermée
   aussitôt → durée raccourcie (jusqu'à partir avec Alfred) ; survolée, retenue ou redemandée juste après sa
   disparition → durée allongée progressivement. Stockée dans les préférences structurées locales, aucun réglage.
4. **Sortie fluide façon macOS** : ~240 ms, ease-in-out, glissade de ~14 px vers le bord le plus proche et fondu
   1 → 0 ; cascade de ~40 ms entre cartes qui sortent ensemble. (GPUI n'offre pas de mise à l'échelle des
   éléments : glissade plutôt que tassement.)
5. Cartes groupées en pile au-delà de 3, une phrase au plus quand une action est prête, seuls les réglages et
   l'onboarding restent des fenêtres.

**État (08/12/2026)** : codée (persistance apprise en `akastan-core/src/linger.rs`, sortie et pile dans
`hud_view.rs`). Le HUD part avec Alfred à la fin de la conversation (plus de délai réglable) ; une carte reste au
moins 4 s après son arrivée ; contenu dense 20 s au moins ; persistance 0 s à 5 min par type et moment (matin,
journée, soir), gardée par le moteur (`persistance_cartes`) ; surfaces cliquables et confirmation dessinées dans le
HUD (plus de fenêtres à part) ; tâches affichées d'office. Une action prête ne déclenche aucune phrase (« au plus
une »). Non validé à l'écran par Monsieur.

## Phase 5 : action préparée généralisée (pilier 5), ~2 j

Préparation par type (mail, rendez-vous, appel, paiement sans exécution seule) ; autonomie progressive après 3 ou 4
validations sans retouche (voir `docs/VISION.md`).

**État (08/12/2026)** : codée.
- Préparation par type à partir d'un mail (`Vigile::draft_action`) : réponse, rendez-vous à l'agenda, rappel
  d'échéance ; un paiement n'est jamais préparé pour être exécuté. L'appel via l'iPhone n'est pas préparé : aucune
  source d'appels manqués n'est lue.
- « Modifier » sur la carte d'une action prête : Alfred demande quoi changer et retouche la carte
  (`action.modifier`) ; à la voix aussi (« plutôt à 15 h »). La première version est gardée (`action_edits`) : la
  retouche nourrit les leçons de la nuit et remet l'autonomie à zéro.
- Autonomie progressive (`akastan-core/src/autonomy.rs`) : 4 validations de suite sans retouche, par type d'action et
  personne, puis proposée une fois comme action à valider ; retirée à la voix (`autonomie.retirer`) ou dans
  Réglages → Mémoire (« Ce qu'Alfred fait seul »). Jamais : paiement, suppression, inconnu, invités extérieurs.
- Facture ↔ prélèvement : la facture lue (montant, échéance, créancier) est rapprochée des prélèvements prévus du
  dernier relevé (1 € ou 2 % près, ±10 jours) ; trouvée, PASSIF au plus ; absente, BRIEFING (URGENT à 2 jours).
- Permissions : demande native de macOS d'abord ; le panneau des Réglages ne s'ouvre qu'après un refus (macOS ne
  redemande plus) ou pour l'accès complet au disque (aucune demande native n'existe).
Non validé à l'écran par Monsieur.

## Phase 6 : open space et identification du locuteur (après la phase 5), ~5 j

But : Alfred fiable dans un bureau partagé, sans jamais répondre à un collègue ni être coupé par lui. Tout reste
local, sur le processeur, sans cloud.

### Existant à réutiliser

| Brique | Où | État |
|---|---|---|
| Voice Processing IO d'Apple (annulation d'écho, réduction de bruit, baisse minimale du son des autres apps) | `akastan-voice/src/audio/vpio.rs` | actif pendant la conversation seulement (≈ 20 % d'un cœur) |
| Mot « Alfred » appris sur la voix de Monsieur (empreintes openWakeWord + DTW, `tract`) | `akastan-voice/src/kws.rs` (`Voiceprint`) | en place ; reconnaît le **mot**, pas la **personne** |
| Étape « Votre voix » de l'accueil | `akastan-ui/src/voice_calib.rs`, `welcome.rs` | enregistre des « Alfred » |
| Interruption (barge-in) | `akastan-voice/src/home.rs` (`BargeGate`) | 500 ms de parole continue à +12 dB du bruit de fond (08/12) ; empreinte vocale à ajouter |
| Raccourci ⌥ Espace (appui et relâchement déjà reçus) | `akastan-ui/src/tray.rs` (`global-hotkey`) | ouvre la conversation, sans maintien |

### 6.1 Isolation vocale (Voice Processing IO)

- Garder l'unité d'Apple pour toute la conversation (écoute et parole) : annulation d'écho et réduction de bruit.
- **Limite de macOS** : la focalisation directionnelle des micros (« Isolation de la voix ») est un réglage de
  l'utilisateur dans le Centre de contrôle ; une app ne peut pas l'activer elle-même, seulement ouvrir le panneau
  système des modes du micro. Défaut : Alfred propose une fois ce panneau quand le mode open space s'active.
- **Coût** : laisser l'unité tourner en permanence (écoute du mot « Alfred » comprise) coûterait ≈ 20 % d'un cœur au
  repos. Défaut : elle reste limitée à la conversation ; hors conversation, le filtre est l'empreinte vocale (6.2).

### 6.2 Empreinte vocale locale (vérification du locuteur)

- **Modèle** : un modèle d'empreinte de locuteur ONNX léger (WeSpeaker ResNet34 ou ECAPA-TDNN, Apache-2.0,
  ≈ 7 à 25 Mo), exécuté par `tract` (Rust pur, déjà utilisé) ; `ort` (ONNX Runtime, bibliothèque C++) seulement si
  `tract` ne sait pas l'exécuter. `sherpa-onnx` écarté (C++ ; règle : Rust seulement).
- **Coût** : une empreinte sur ~1,5 s de son ≈ 20 à 50 ms de processeur, calculée seulement quand le mot « Alfred »
  est détecté ou qu'une interruption est candidate ; rien en continu.
- **Enrôlement** : étape « Votre voix » étendue (accueil et Réglages → Voix) : 4 phrases courtes, ~15 s, en plus des
  « Alfred ». Empreinte moyenne (vecteur normalisé) stockée dans la base chiffrée ; le son n'est jamais gardé.
- **Vérification** : similarité cosinus entre l'empreinte de la prise de parole et celle de Monsieur.
- **Au mot « Alfred »** : sous le seuil, la demande est ignorée en silence (pas de HUD, pas de son) ; seul un
  compteur est journalisé.
- **Seuil** : 0,70 proposé, à recalibrer à l'enrôlement selon le modèle (marge sous les scores de Monsieur entre ses
  propres phrases), réglable dans Réglages → Voix (« Sensibilité à votre voix »).

### 6.3 Interruption verrouillée sur Monsieur

- Plus jamais d'interruption sur un simple début de parole ou un pic sonore.
- Pendant qu'Alfred parle ou écoute, une interruption exige : 400 à 600 ms de parole (défaut 500 ms) dont
  l'empreinte dépasse le seuil, et un niveau proche du micro (énergie au-dessus du bruit de fond mesuré, défaut
  +12 dB).
- Sans enrôlement : interruption seulement au casque ou par ⌥ Espace.

### 6.4 Mode open space et parler en appuyant

- **Parler en appuyant** : maintenir ⌥ Espace (défaut) pour parler à voix basse sans dire « Alfred » ; relâcher
  envoie. Aucune permission (le raccourci global reçoit déjà l'appui et le relâchement). Une touche de modification
  seule (⌥ droite, Fn) demanderait la permission « Accessibilité » de macOS : proposée en option dans les Réglages,
  jamais par défaut.
- **Casque** : détecté par CoreAudio (changement de périphérique d'entrée ou de sortie, type de liaison Bluetooth,
  USB ou prise casque), par un écouteur système, sans boucle. Au casque, le seuil baisse de 0,05.
- **Bruit ambiant continu** : niveau de fond mesuré par l'écoute du mot « Alfred » déjà en cours (aucun coût en
  plus). Au-dessus de 55 dB(A) estimés pendant 5 minutes, une carte discrète propose une fois par jour de passer en
  mode parler en appuyant.
- **Mode open space** (Réglages → Voix, et proposé par la carte) : mot « Alfred » soumis à l'empreinte, réponses
  vocales plus courtes, parler en appuyant mis en avant.

### 6.5 Questions et choix par défaut

1. Modèle d'empreinte : WeSpeaker ResNet34 via `tract` ; repli `ort`. Téléchargé au premier besoin comme les autres
   modèles (`models.rs`).
2. Sans enrôlement : le mot « Alfred » fonctionne comme aujourd'hui ; le mode open space demande l'enrôlement.
3. Plusieurs utilisateurs sur un même Mac : non (une empreinte, celle de Monsieur).
4. Au téléphone : pas de vérification (le canal est déjà celui de Monsieur).

### 6.7 État au 09/12

Étapes 1 à 3 codées :
- Modèle : WeSpeaker ResNet34 (`akastan-voice/src/speaker.rs`, licence CC BY 4.0, ≈ 26 Mo, ≈ 47 ms par phrase) ;
  bandes de filtres de Kaldi en Rust ; fenêtres de 1,5 s, moyennées.
- Essai sur dix voix de synthèse : 10/10 reconnues, 3 fausses acceptations sur 90 (voix d'un même moteur de
  synthèse). Seuil calé à l'enrôlement sur des extraits de 1,5 s : plus bas score de Monsieur moins 0,05, entre
  0,40 et 0,65.
- Enrôlement : 4 phrases (accueil et Réglages → Voix → « Votre voix ») ; empreinte moyenne et seuil dans le coffre
  chiffré du noyau (`voice_id`), relus par l'appareil à la connexion, aux réglages et après chaque enregistrement.
- Mot « Alfred » d'une autre voix : ignoré en silence (seul le score est journalisé). Interruption : avec
  l'empreinte, seule la voix de Monsieur coupe Alfred, et la phrase d'une autre voix est ignorée.
- Écart au plan : sans enrôlement, l'interruption reste comme avant (pas réservée au casque) ; ce verrou viendra
  avec le mode open space (étape 5).
- Coût : ≈ 30 Mo de mémoire en plus une fois le modèle chargé (seulement avec une empreinte enregistrée).
Étapes 4 et 5 codées le 09/12 (même jour) :
- Parler en appuyant (`akastan-voice/src/ptt.rs`) : ⌥ Espace maintenu au moins 0,4 s, tout est gardé (30 s au plus),
  sans mot « Alfred » ni détection de voix, transcrit au relâchement. L'appui coupe Alfred s'il parlait. Un appui
  bref ouvre la conversation comme avant.
- Casque (`headset.rs`) : écouteurs CoreAudio sur la sortie par défaut et la prise casque, sans boucle. Bluetooth,
  USB ou prise casque. Au casque : seuil de l'empreinte −0,05, interruption permise. Limite : une enceinte
  Bluetooth ou USB compte comme un casque.
- Bruit ambiant (`ambient.rs`) : médiane des blocs par fenêtre de 10 s, au repos seulement ; 5 min au-dessus de
  55 dB(A) estimés (dBFS + 90, sans étalonnage) → carte « Bureau bruyant » une fois par jour, hors heures calmes.
- Mode open space (Réglages → Voix → « Bureau partagé », proposé seulement avec une empreinte) : note « une phrase
  courte » à chaque conversation, alertes en cartes silencieuses, interruption au casque seulement sans empreinte.
  À l'activation, le panneau des modes du micro de macOS s'ouvre (« Isolation de la voix »).
- Devant le Mac (`akastand/src/attention.rs`, `at_desk`) : clavier ou souris il y a moins de 2 min, ou open space →
  alertes du Vigile, actions préparées et comptes rendus de veille en cartes silencieuses, sans voix ; briefing du
  matin et fiche 30 min avant un rendez-vous composés en silence (`HomeCommand::AskQuiet`), la réponse en carte.
- Accueil : écran « Âge » retiré (neuf écrans), tranche d'âge supprimée du profil (elle ne servait à rien).
Non validé sur la voix de Monsieur (enrôlement, filtre « Alfred », parler en appuyant, casque, open space).

### 6.6 Ordre de réalisation

1. Modèle d'empreinte et enrôlement (accueil + Réglages).
2. Filtre au mot « Alfred ».
3. Interruption verrouillée.
4. Parler en appuyant (⌥ Espace maintenu).
5. Casque, bruit ambiant, mode open space.
