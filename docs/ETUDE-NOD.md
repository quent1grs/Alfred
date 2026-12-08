# Reprendre le meilleur de Nod (n8n) — étude du 04/12/2026

Règle de conception : **le client reste léger** (écoute, HUD, cartes, voix) ; **tout ce qui est lourd tourne sur
le noyau** (navigateur, modèles, analyse, apprentissage), qui peut être gros (Mac allumé en permanence ou serveur
Linux). Le client n'envoie au noyau que ce qu'on lui demande, et n'affiche que des cartes.

Source : [annonce de Nod](https://blog.n8n.io/meet-nod), [dépôt](https://github.com/n8n-io/nod). Bibliothèques
citées vérifiées dans leur documentation le 04/12 (`chromiumoxide`, `teloxide`) ; le reste est à vérifier avant de
coder.

## 1. Agir sur n'importe quel site, et retenir comment

**Où** : noyau seulement. Le client ne voit qu'une carte (étape en cours, capture finale, Valider / Ignorer).

- **Navigateur du noyau** : Chromium sans écran, piloté en Rust par le protocole DevTools (`chromiumoxide` :
  lancement avec un dossier de profil dédié, ou connexion à un Chromium déjà lancé). Un profil par profil
  d'Akastan ; cookies et sessions restent sur le noyau.
- **Isolation** : noyau Linux → Chromium dans un conteneur sans accès au reste du disque ni au réseau local ;
  noyau Mac → profil séparé et bac à sable propre à Chromium (plus faible), machine virtuelle plus tard.
  Adresses du réseau local refusées comme pour `web.lire`.
- **Ce que voit le modèle** : l'arbre d'accessibilité de la page (rôles, noms, champs), pas le HTML brut ; une
  capture réduite seulement en secours. Moins de jetons, plus robuste.
- **Procédures** : une tâche réussie est enregistrée comme une liste d'étapes visant des éléments par leur **sens**
  (« bouton Valider la commande », « champ Numéro fiscal »), jamais par sélecteur CSS. Rejouée telle quelle, sans
  le cerveau, tant qu'elle marche.
- **Réparation** : une étape qui échoue → le modèle relit l'arbre d'accessibilité, retrouve l'élément, corrige
  l'étape ; la première exécution réparée passe par Valider.
- **« Regarde-moi faire une fois »** (phase 4.4) : en mode apprentissage, déclenché et signalé, le client relève
  seulement l'adresse de la page, les clics et saisies avec la cible d'accessibilité (jamais le contenu d'un champ
  mot de passe) et une capture réduite toutes les 2 s. Quelques Ko par seconde, rien hors de ce mode. Le noyau
  en tire la procédure, la montre, puis la rejoue dans **son** navigateur, pas sur l'écran de Monsieur.

⚠️ Chromium est un programme C++ que l'on pilote, pas du code du projet : le code d'Akastan reste en Rust. Il
pèse plusieurs centaines de Mo de mémoire pendant une tâche, sur le noyau seulement, et s'arrête au repos.

## 2. Contrôle « était-ce demandé ? »

Aujourd'hui : après un contenu externe, toute écriture demande l'accord. Demain, sur le noyau :

1. **Plancher fixe, sans modèle** : paiement, virement, suppression, envoi à un nouveau destinataire, publication
   → toujours une carte Valider. Le juge de Nod est un modèle qui se trompe parfois ; ici, l'irréversible ne
   dépend jamais d'un modèle.
2. **Juge** pour le reste : il reçoit **seulement les paroles de Monsieur** (jamais une page, un mail ou un
   résultat d'outil) et l'action préparée ; il répond « demandé » ou « non demandé ». Demandé → l'action part ;
   sinon → carte. Un modèle fort (le noyau peut porter un gros modèle local).
3. La règle de contamination reste comme filet : un contenu externe ne peut jamais rendre une action « demandée ».

## 3. Coût visible

- Relever, à chaque tour, les jetons et le coût que renvoie le fournisseur (champ d'usage des API compatibles
  OpenAI ; ce que renvoie le CLI `claude` est à vérifier), en base par conversation, veille et tâche.
- Réglages > Alfred Medic : coût du jour et du mois, par veille et par tâche ; **coût estimé de chaque veille**
  (coût moyen × passages par mois) affiché à sa création.
- Plafond mensuel ; question au-delà d'un seuil par tâche (5 € par défaut). Avec l'abonnement Claude : afficher
  des tours d'abonnement plutôt que des euros.

## 4. Le premier pas

- **Chaque nuit, sur le noyau** (modèle local) : lecture des mails, agenda et fichiers récents → au plus
  3 propositions de micro-actions par jour, en cartes Valider / Ignorer. Les cartes congédiées (déjà journalisées
  comme matière d'apprentissage) font baisser les propositions du même genre.
- **Briefing avant un rendez-vous** : 30 min avant un événement avec des invités, une carte d'une page : derniers
  échanges avec ces personnes, actualité de leur entreprise.

## 5. Mémoire à l'abri des injections

- `memoire.noter` doit citer la phrase de Monsieur qui la justifie ; le noyau vérifie, **sans modèle**, que la
  citation figure dans ses paroles transcrites. Sinon, refusé. Plus aucun souvenir tiré d'un mail ou d'une page.
- **Style d'écriture** : chaque nuit, le modèle local lit les mails envoyés et tient un bloc de mémoire « style »
  (ton, longueur, formules), sans noms ni chiffres. Sert aux brouillons (phase 3.2).
- Mesurer la mémoire sur un jeu d'essai public (LongMemEval) : plus tard.

## 6. Joignable en texte quand on est absent

Le noyau porte le canal ; rien sur le client.

| Canal | Pour | Contre |
|---|---|---|
| iMessage (noyau Mac) | Akastan envoie déjà des iMessage ; rien à installer pour Monsieur | ⚠️ lire les messages reçus exige l'accès complet au disque pour le noyau ; Mac seulement |
| Telegram (`teloxide`, réception par interrogation, aucun port ouvert) | simple, robuste, sur tout téléphone | ⚠️ pas de chiffrement de bout en bout : Telegram voit les messages |
| Matrix (chiffré de bout en bout) | vie privée, serveur au choix | une app de plus pour Monsieur |
| WhatsApp | le plus répandu | ⚠️ API officielle réservée aux entreprises ; les bibliothèques non officielles risquent le bannissement du numéro |

Proposition : iMessage d'abord (déjà là), Telegram en option signalée. Dans tous les cas : un seul expéditeur
autorisé, rien de personnel avant la phrase secrète, comme au téléphone.

## 7. Plus de modèles

- La passerelle compatible OpenAI couvre déjà OpenRouter (des dizaines de fournisseurs) et les modèles locaux
  (Ollama). Il manque un préréglage « OpenRouter » dans l'assistant de démarrage.
- La connexion par abonnement ChatGPT : plus tard (phase 6), conditions d'utilisation à vérifier.

## 8. Coffre-fort pour le navigateur

- Identifiants de sites dans le coffre (trousseau), comme les clés aujourd'hui. Le modèle écrit
  `{{identifiant:impots.gouv}}` ; le noyau remplace par la vraie valeur **directement dans le champ** par le
  protocole DevTools. Le modèle ne voit jamais la valeur.
- Chaque usage journalisé (site, heure, tâche) et visible dans les réglages.
- ⚠️ Cartes bancaires : ne pas les stocker au début. Un paiement reste fait par Monsieur, ou passe par une carte
  Valider où il saisit lui-même.
- Codes reçus par SMS ou mail : lus par le noyau et remplis de la même façon, sans passer par le modèle.

## Ordre proposé

1. Coût visible (§3) et mémoire à l'abri (§5) : petits, utiles tout de suite.
2. Contrôle « était-ce demandé ? » (§2) : moins de cartes inutiles.
3. Navigateur du noyau, procédures et coffre (§1, §8) : le gros morceau.
4. Premier pas et briefing avant rendez-vous (§4).
5. Canal texte (§6), puis « regarde-moi faire » (§1, fin).
