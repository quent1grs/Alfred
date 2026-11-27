# Akastan

Alfred, majordome numérique : une application de bureau native en Rust (GPUI), sans serveur ni page web.

- **À la maison** : on dit « Alfred » ; un HUD transparent apparaît, Alfred répond à la voix (ElevenLabs) et montre
  ce dont il parle. Aucun texte échangé : la voix seulement.
- **Absent** : une alerte grave déclenche un appel sur Linphone (chiffré), puis sur le portable par la ligne OVH
  sans réponse. Rien de personnel n'est dit avant la phrase secrète, vérifiée en local.
- **En fond** : le Vigile trie mails, agenda, banque et GitHub en local (Ollama, lancé à la demande).
- **Cerveau** : `claude` (abonnement) par défaut, ou tout fournisseur compatible OpenAI ; serveurs MCP au choix.
- **Mémoire** : Alfred retient ce que Monsieur lui confie, dans une base chiffrée sur le Mac.

macOS d'abord ; Windows et Linux compilés par l'intégration continue.

Code, commandes et organisation : [`core/README.md`](core/README.md). Plan et état : [`docs/PLAN-RUST.md`](docs/PLAN-RUST.md).
Audit de sécurité : [`docs/AUDIT.md`](docs/AUDIT.md).

La version Python d'origine (FastAPI + Next.js) est conservée dans l'historique git (commit `3c7f749`).
