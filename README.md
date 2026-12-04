# Akastan

Alfred, majordome numérique, en Rust natif (GPUI), sans page web : un **noyau** toujours allumé (`akastand`, macOS ou
Linux) et un **client** sur chaque appareil (`akastan`, macOS, Windows, Linux), reliés par une liaison chiffrée.

- **Devant un appareil** : on dit « Alfred » ; un HUD transparent apparaît sur cet appareil, Alfred répond à la voix
  (ElevenLabs) et montre ce dont il parle. Aucun texte échangé : la voix seulement, transcrite sur l'appareil.
- **Absent** (aucun appareil utilisé depuis un moment) : une alerte grave déclenche un appel sur Linphone (chiffré), puis sur le portable par la ligne OVH
  sans réponse. Rien de personnel n'est dit avant la phrase secrète, vérifiée en local.
- **En fond** : le Vigile trie mails, agenda, banque et GitHub en local (Ollama, lancé à la demande).
- **Cerveau** : `claude` (abonnement) par défaut, ou tout fournisseur compatible OpenAI ; serveurs MCP au choix.
- **Mémoire** : Alfred retient ce que Monsieur lui confie, dans une base chiffrée sur le Mac.

macOS d'abord ; Windows et Linux compilés par l'intégration continue.

Code, commandes et organisation : [`core/README.md`](core/README.md). Vision : [`docs/VISION.md`](docs/VISION.md). Feuille de route : [`docs/FEUILLE-DE-ROUTE.md`](docs/FEUILLE-DE-ROUTE.md). Plan et état : [`docs/PLAN-RUST.md`](docs/PLAN-RUST.md).
Audit de sécurité : [`docs/AUDIT.md`](docs/AUDIT.md).

La version Python d'origine (FastAPI + Next.js) est conservée dans l'historique git (commit `3c7f749`).
