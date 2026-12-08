# Vision d'Alfred (04/12/2026)

Ce qu'Alfred doit devenir, au-delà du plan technique ([`PLAN-RUST.md`](PLAN-RUST.md)). Chaque nouvelle fonction se
juge contre cette page : rapproche-t-elle Alfred d'un réflexe utile et sûr, ou ajoute-t-elle de la configuration ?

**Le principe** : c'est Alfred qui apprend de l'utilisateur, pas l'utilisateur qui apprend à se servir d'Alfred.

## 1. Les fondations invisibles

- **Prêt en moins de 60 secondes** : on télécharge le `.dmg`, on glisse l'app dans Applications, on se connecte
  (Apple ou Google) et ça marche. Aucune clé d'API à copier, aucun terminal, aucun fichier de configuration.
- **Léger et réactif** : démarrage instantané, presque rien en mémoire et en batterie, réponse à la voix sans
  latence gênante. Un outil qui ralentit la machine ou met 3 secondes à s'ouvrir n'est pas laissé allumé.
- **Une confiance lisible** : mémoire chiffrée en local par défaut ; indicateur visuel clair quand le micro ou
  l'écran est lu ; validation en un clic avant toute action externe (envoyer un mail, modifier un événement).
- **Un prix simple** : un seul abonnement (ou un mode gratuit utile) qui inclut les coûts d'API. Personne ne veut
  gérer un compte par fournisseur (IA, voix, banque).

## 2. Passer par le système plutôt que par des API

- Brancher Alfred sur ce que la machine offre déjà : accessibilité, calendrier natif, notifications,
  presse-papiers, fichiers locaux. L'utilisateur accepte **une popup système standard** et Alfred est utile.
- Services externes (banque, mails) : un simple bouton « Se connecter avec… » (OAuth), la plomberie cachée.
  **Décidé (04/12)** : les jetons de connexion restent sur l'appareil de l'utilisateur. Un serveur commun, s'il
  existe, ne fait que relayer l'autorisation ; il ne garde ni jeton ni contenu.

## 3. Les trois usages qui créent l'habitude

Pas 50 outils au départ : 90 % de la charge mentale tient dans trois domaines.

1. **Comprendre le contexte immédiatement** : appelé à la voix ou par un raccourci clavier, Alfred sait déjà ce qui
   est regardé (PDF, mail, tableau, page web), sans copier-coller. « Résume-moi ce contrat et note la date de préavis
   dans mon agenda » marche en une phrase.
2. **L'administratif et les mails « prêts à valider »** : trier le bruit, repérer factures et demandes importantes,
   préparer brouillons de réponse et rangement des fichiers. Il ne reste qu'à dire « Oui, envoie » ou cliquer.
3. **Relier le temps et l'argent** : un briefing court le matin (agenda du jour, urgences, anomalie bancaire ou
   facture à payer) et le suivi des **boucles ouvertes** (personnes qui n'ont pas répondu, remboursements attendus).

## 4. Ce qui le distingue d'un chatbot

- **Pas de page blanche** : Alfred fait le premier pas. Les premiers jours, il observe discrètement et propose 2 ou 3
  micro-actions concrètes tirées de ce qui se passe vraiment (« Vous avez reçu une facture en PDF, je la range dans
  le dossier impôts ? »). On découvre ce qu'il sait faire en l'utilisant, pas en lisant un tutoriel.
- **Micro-interfaces éphémères** : pas de fenêtre de conversation. Une petite carte apparaît au-dessus de ce qu'on
  fait, avec une information claire et deux boutons (Valider / Ignorer), puis s'efface. Moins il faut parler à
  Alfred pour obtenir un résultat, mieux c'est.
- **Mémoire implicite** : il retient seul la façon d'écrire les mails, les horaires préférés pour les rendez-vous,
  les habitudes, sans jamais demander de remplir un « prompt système ».
- **Autonomie progressive** : mode répétition par défaut. Alfred prépare, montre exactement ce qu'il va faire dans
  une carte, attend Valider. Après 3 ou 4 validations du même type d'action **sans modification**, il propose :
  « Voulez-vous que je m'en charge seul la prochaine fois ? ». La délégation suit le rythme de l'humain.

## 5. Apprendre en regardant, et ce qui vient après

- **« Regarde-moi faire une fois »** : en mode apprentissage, Alfred observe une tâche faite une seule fois à l'écran
  (déclarer quelque chose, trier des factures, réserver un billet), comprend l'intention et les préférences
  implicites, puis propose de la refaire à la place de l'utilisateur. Aucune API à brancher, aucune clé.
- **L'interface générée à la volée** : un besoin flou ne reçoit pas un pavé de texte, mais la micro-interface exacte
  qu'il faut (un comparateur, deux boutons, un curseur) pendant dix secondes, puis elle disparaît.
- **D'agent à agent** : à terme, Alfred négocie directement avec l'agent du dentiste, de la banque, d'une compagnie
  aérienne ou des amis (caler un créneau, contester des frais, organiser un week-end), sans intervention.
- **Une confidentialité invisible** : finances, santé et messages restent dans une mémoire chiffrée et locale par
  défaut, avec des modèles assez rapides sur du matériel courant pour que la vie privée ne soit plus un compromis.

**Décidé (04/12)** : apprendre en regardant ne veut pas dire recopier. Alfred comprend le contexte (pourquoi
la tâche est faite, ce qui change d'une fois à l'autre, sous quelles conditions) et **a le droit de se manifester
pour poser des questions** quand il doute, au bon moment, jamais la nuit.

**Décidé (04/12, précisé le même jour)** : Alfred lit l'écran **tant qu'il est éveillé** (conversation en cours)
et pendant le mode apprentissage, déclenché par l'utilisateur ; **jamais quand il dort**. Pas de carte témoin à
chaque lecture.

**Décidé (04/12, soir)** : au début, Alfred **regarde tout ce que fait l'utilisateur sans qu'il ait à le
demander**, pendant une période d'apprentissage (14 journées actives par défaut, en pause d'un geste), pour
apprendre ses habitudes et sa façon d'aimer les choses. Une **barre de chargement** (menu d'Akastan, Réglages >
Général) montre quand il a entièrement appris. Gestes résumés chaque nuit puis effacés.

**Décidé (04/12)** : « regarde-moi faire » porte sur **tout le Mac** (toutes les apps), pas seulement le
navigateur.

## 6. Voix et modèles

Idée du 04/12 : passer à un modèle **parole à parole** pour la conversation (il écoute et répond en voix
directement, sans la chaîne transcription → texte → voix), et garder **un modèle par tâche** derrière : raisonnement
et outils, tri local du Vigile, lecture d'écran, apprentissage par observation. Le modèle parole à parole serait la
façade ; il délègue dès qu'il faut agir.

À vérifier avant de choisir :
- la qualité des appels d'outils des modèles parole à parole, souvent en retrait des modèles texte ;
- la voix d'Alfred : un modèle parole à parole impose souvent ses propres voix, à la place de la voix ElevenLabs ;
- ⚠️ vie privée : un modèle parole à parole hébergé reçoit tout l'audio de la conversation. Un modèle local
  respecte la vision, mais coûte en mémoire et en processeur sur le Mac ;
- le gain de latence réel face à la chaîne actuelle (Whisper local, Smart Turn, ElevenLabs en flux).

## 7. Où en est Akastan (04/12/2026)

| Vision | État | Reste à faire |
|---|---|---|
| Prêt en 60 s, sans clé | ❌ L'assistant de démarrage demande le jeton `claude setup-token`, une clé ElevenLabs, la clé Enable Banking | Connexion par compte ; clés fournies par Akastan (voir §6) |
| Léger et réactif | 🟡 Client au repos ≈ 5 % d'un cœur, ≈ 10 % avec une carte animée ; aiguillage sans cerveau pour l'heure et les minuteurs | Mesurer le démarrage à froid et la latence voix bout à bout dans Alfred Medic |
| Mémoire chiffrée en local | ✅ Base chiffrée sur le Mac, blocs à la Letta | — |
| Indicateur micro / écran | 🟡 Pastille macOS du micro seulement | Témoin propre à Alfred quand il écoute ou lit l'écran |
| Validation avant action externe | ✅ Fenêtre de confirmation (en haut à gauche, 15 s puis refus) | La transformer en carte Valider / Ignorer standard partout |
| Contexte immédiat | ❌ Alfred ne voit que ce qui est affiché dans son propre HUD | Lire l'app au premier plan à l'appel (accessibilité, texte du PDF, URL de la page) ; raccourci clavier d'appel |
| Apprendre en regardant | ❌ | Mode apprentissage : enregistrer une tâche faite une fois, en tirer une procédure rejouable sur validation |
| Mails « prêts à valider » | 🟡 Le Vigile trie les mails en local | Brouillons de réponse, repérage des factures, rangement des pièces jointes |
| Briefing du matin | 🟡 Débrief (heure réglable à la voix depuis le 04/12), carte trésorerie, banque reliée | Briefing unique : agenda + urgences + anomalie bancaire + facture à payer |
| Boucles ouvertes | ❌ | Suivre les mails envoyés sans réponse et les remboursements attendus |
| Premier pas (suggestions) | ❌ Les veilles existent, mais dictées par Monsieur | Suggestions spontanées tirées des mails, fichiers et agenda |
| Micro-interfaces éphémères | ✅ Surfaces A2UI dans le HUD, durée et boutons | — |
| Mémoire implicite | 🟡 Alfred réécrit ses blocs de mémoire | Style d'écriture appris des mails envoyés, horaires préférés |
| Autonomie progressive | ❌ | Compter les validations sans modification par type d'action ; proposer la délégation |

## 8. Points à trancher

1. ✅ **Décidé (04/12) : les deux.** L'outil de Monsieur d'abord, puis un produit, avec le même code.
   ~~Usage personnel ou grand public ?~~ Akastan est aujourd'hui l'outil de Monsieur (`.dmg` personnel, abonnement
   Claude et clés personnelles). Connexion Apple/Google, prix unique et clés incluses supposent un serveur commun,
   qui ne ferait que relayer (jetons sur l'appareil, décidé le 04/12). Il serait écrit en Rust.
2. **Limites de l'autonomie** : proposition, jamais d'autonomie pour ce qui est irréversible ou touche à l'argent
   (paiement, virement, suppression, envoi à un nouveau destinataire). Délégation révocable en un clic.
3. **Ton** : la vision tutoie ; Alfred vouvoie et dit « Monsieur ». Pour d'autres utilisateurs, le ton serait un
   réglage du profil.
4. **Voix seulement ?** Le README dit « aucun texte échangé ». Le raccourci clavier d'appel reste vocal ; une saisie
   texte d'appoint serait à décider.
5. **Parole à parole** : quel modèle, local ou hébergé (voir §6).
