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

## Phase 5 : action préparée généralisée (pilier 5), ~2 j

Préparation par type (mail, rendez-vous, appel, paiement sans exécution seule) ; autonomie progressive après 3 ou 4
validations sans retouche (voir `docs/VISION.md`).
