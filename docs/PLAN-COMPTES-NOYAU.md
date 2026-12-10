# Plan : comptes Akastan, liaison partout, administration, accueil réel

État : validé le 09/12/2026 (« tout d'un coup »). Phase 1 faite le 09/12.

## Décisions de Monsieur (09/12)

- Architecture client / noyau : le noyau gère tout. Les gens se connectent seulement au client. L'administrateur
  configure le noyau en amont.
- Emplacement du noyau : au choix de l'administrateur (Mac ou Linux, à la maison ou en ligne).
- Accès hors de la maison : une liaison « comme Tailscale », mais intégrée au noyau et au client. Un client ajouté
  au noyau marche tout de suite, partout.
- Personnes : une famille, avec des comptes séparés. Chacun a son Alfred : ses mails, son agenda, sa mémoire et sa
  voix.
- Tableau de bord : une fenêtre « Administration » dans l'app (GPUI), visible seulement des comptes admin.
- Connexion : Google et Discord. Apple est remis à plus tard, faute d'abonnement Apple Developer.
- Gmail dans l'accueil : un bouton Google pour choisir le compte, comme sur GitHub (OAuth).

## Phase 1 : liaison partout (iroh), ≈ 2 jours

- Le transport QUIC actuel (`quinn`, réseau local seulement) est remplacé par `iroh`. iroh est une bibliothèque
  Rust qui fait du QUIC pair à pair. Il passe les box par hole punching ; quand c'est impossible, il passe par un
  relais qui ne voit que des paquets chiffrés.
- Le noyau a une identité stable, sa clé publique. Pour ajouter un client, l'admin affiche un code d'appairage :
  six chiffres plus l'identité du noyau, sous forme de QR ou de lien. Le client s'en sert une fois. Ensuite, le
  client joint le noyau de n'importe où, sans rien installer d'autre.
- Relais : ceux de n0 (l'éditeur d'iroh) par défaut. L'admin peut héberger son propre relais (binaire
  `iroh-relay`).
- Coût et sécurité :
  - Les relais de n0 voient les adresses IP et les identités, jamais le contenu.
  - Le noyau n'ouvre aucun port sur la box.
  - Le protocole `akastan-link` actuel est gardé au-dessus d'iroh.

## Phase 2 : comptes sur le noyau, ≈ 2 jours

- Le noyau tient une table des comptes : fournisseur, identifiant, courriel, nom, rôle (admin ou membre) et profil
  chiffré associé.
- Connexion Google ou Discord :
  1. Le client ouvre le navigateur, avec PKCE et un retour sur `127.0.0.1`.
  2. Le client transmet le code au noyau.
  3. Le noyau l'échange contre un jeton et vérifie l'identité : jeton d'identité Google signé, ou `/users/@me` chez
     Discord.
- Inscription : le premier compte devient admin. Les suivants entrent si leur courriel est invité ; sinon, ils
  attendent l'accord de l'admin.
- Chaque appareil est lié à un compte et révocable.
- Aucun serveur Akastan sur Internet : le noyau est le serveur de comptes.

## Phase 3 : fenêtre Administration, ≈ 1,5 jour

- Comptes : inviter, accepter, changer de rôle, retirer.
- Appareils : « Ajouter un appareil » (code et QR), liste, révocation.
- Clés : identifiants OAuth Google et Discord, fournisseurs de modèles, téléphonie.
- État des services : Alfred Medic.

## Phase 4 : accueil réel, ≈ 2,5 jours

- Écran Compte : « Continuer avec Google » et « Continuer avec Discord » font une vraie connexion (phase 2). Le code
  par courriel est retiré : envoyer des courriels demanderait un serveur d'envoi.
- Écran E-mails et agenda : « Continuer avec Google » ouvre le choix du compte. Les droits Gmail et Agenda sont
  demandés à ce moment-là. Le connecteur Gmail passe en IMAP avec XOAUTH2, et l'agenda en API Google Agenda. iCloud
  passe par un mot de passe d'application (IMAP et CalDAV). Microsoft est remis à plus tard.
- Écran Téléphone : un vrai appel de test par la téléphonie du noyau.
- Prénom et adresse : écrits dans les réglages du profil, sur le noyau.
- Micro et voix : déjà réels.

## Phase 5 : noyau sur Linux, ≈ 2 jours

- Compilation pour Linux.
- Fonctions propres au Mac coupées proprement : Agenda du Mac, écran, `caffeinate`.
- Service `systemd` et script d'installation.

## À faire par l'administrateur (je guide pas à pas)

- Google Cloud Console (gratuit), environ 10 min :
  - Un identifiant OAuth de type « Application de bureau ».
  - Un écran de consentement passé « En production ». En mode « Test », l'accès aux mails expire tous les 7 jours.
  - Gmail est un accès « restreint » : sans audit, Google affiche « application non vérifiée » (cliquer « Avancé »,
    puis continuer), et 100 personnes au plus peuvent se connecter.
- Discord Developer Portal (gratuit), environ 5 min : une application, avec le retour
  `http://127.0.0.1:53682/callback`.

Total : environ 10 jours de travail.

## Noyau hébergé (plan du 09/12, lots 1 à 4)

- **Lot 1 fait le 09/12** :
  - le serveur se trouve par `_akastan.<domaine> TXT "id=…"`, et son empreinte est épinglée sur l'appareil (alerte si elle change) ;
  - un appareil inconnu entre en salle d'attente, seulement s'il existe un administrateur et une connexion Google ou Discord ; limites : 32 présents, 60 arrivées par minute, 60 s d'inactivité (5 min 30 pendant une connexion) ;
  - `"public_signup": true` dans `sso.json` ouvre l'inscription ;
  - la carte Anthropic passe par l'API Messages native ;
  - le serveur par défaut se fixe à la compilation : `AKASTAN_DEFAULT_SERVER`.
- **Lot 2 fait le 09/12** : accueil Goutte → Compte (serveur, empreinte à accepter, attente d’accord), Création → questions + « Votre cerveau » (essai de la clé) + voix → sortie ; « Configurer plus tard » renvoie vers Réglages → Cerveau.
  Repris le 10/12 : « Votre cerveau » retiré (le modèle est choisi par l'administrateur), connexion par e-mail et
  mot de passe ajoutée, MDM, liens d'invitation et `allowed_domains`.
- **Lot 3 fait le 10/12** : le serveur à l'administrateur (le noyau refuse et masque ses réglages et ses clés aux
  membres), le reste à chacun ; page Compte ; `akastand admin promote` ; dernier administrateur protégé ; MCP
  personnels en HTTPS public (anti-SSRF), clés dans le coffre du membre.
- **Lot 4 fait le 10/12** : `akastand` sous Linux sans écran, `packaging/install.sh`, essai Debian 13 réussi.
- **Renommage fait le 10/12** : client `alfred` (`Alfred.app`), noyau `akastand` ; identifiants, dossiers et
  variables `AKASTAN_*` inchangés.
