# Overlays d'agents IA, cartes proactives et UI générative (bureau / téléphone / web), état fin 2026

Notes de recherche du 2026-11-28. Chaque affirmation porte sa source. Les sources secondaires (presse, blogs, avis) sont signalées comme telles.

## 1. Assistants avec présence à l'écran (Siri, Copilot, Gemini, Cluely, ChatGPT Pulse, HUD macOS)

### Takeaway
Les grands assistants voient l'écran de deux façons. Apple passe par des entités déclarées par l'app (App Intents) ; Microsoft et Google passent par un partage d'écran en direct, avec au plus un surlignage de « où cliquer ». Le proactif « cartes du matin » (ChatGPT Pulse) a été remplacé par des tâches planifiées. Rendre un overlay « invisible au partage d'écran » n'a aucune API publique fiable sur macOS 15+.

### Cited Findings
**Apple / Siri (WWDC 2026, iOS 27)**
- La perception de l'écran par Siri repose sur App Intents. L'app annote ses vues avec des entités qui décrivent le contenu affiché. Siri sait alors quel contenu compte, quelles entités il représente et quelles actions s'appliquent — [WWDC26 session 240](https://developer.apple.com/videos/play/wwdc2026/240/)
- Exemples de requêtes Apple : « Explain this text », « Get me reviews for this product » — [WWDC26 session 240](https://developer.apple.com/wwdc26/240)
- Une session WWDC26 « App Intents avancés » couvre la perception de l'écran (chapitre 16:22), la recherche structurée et la recherche dans l'app. Les « app schemas » donnent à Siri une compréhension prédéfinie de concepts courants (messages, contacts, documents) — [WWDC26 session 343](https://developer.apple.com/videos/play/wwdc2026/343/)
- Retour d'un développeur : Siri ne comprend que ce qui est visible, pas les autres onglets du même écran. Les intents hors schémas ne passeraient pas forcément par Siri. Témoignage isolé, non officiel — [Apple Developer Forums 837249](https://developer.apple.com/forums/thread/837249)
- Les sources trouvées parlent d'iOS 27 / WWDC 2026, pas d'iOS 26.4 — [WWDC26 session 240](https://developer.apple.com/videos/play/wwdc2026/240/)

**Microsoft Copilot Vision sur Windows**
- Desktop Share : partage du bureau entier ou d'une fenêtre (navigateur ou app). Copilot voit l'écran et en parle en temps réel — [Windows Insider Blog, 15/07/2025](https://blogs.windows.com/windows-insider/2025/07/15/copilot-on-windows-vision-desktop-share-begins-rolling-out-to-windows-insiders/)
- Highlights : on demande « show me how ». Copilot montre dans l'app partagée où cliquer et quoi faire. Une seule app à la fois — [Windows Experience Blog, 12/06/2025](https://blogs.windows.com/windowsexperience/2025/06/12/copilot-vision-on-windows-with-highlights-now-available-in-us/) ; [Windows Insider Blog, 12/05/2025](https://blogs.windows.com/windows-insider/2025/05/12/copilot-on-windows-windows-insiders-can-now-use-vision-with-2-apps-and-new-highlights-feature-with-1-app/)
- Vision est un flux en direct. Recall, lui, capture des instantanés de l'écran — [Tom's Guide](https://www.tomsguide.com/au/computing/windows-operating-systems/microsofts-copilot-vision-ai-can-now-see-your-whole-desktop-heres-what-it-does)
- Selon Tom's Guide (presse), Copilot Vision n'est plus une expérience « preview » depuis mai 2026 : c'est une fonction standard de Windows 11. La désactivation a été simplifiée au Patch Tuesday d'avril 2026 — [Tom's Guide](https://www.tomsguide.com/ai/microsoft-is-hiding-windows-11s-eyes-heres-how-to-find-copilot-vision-and-fully-delete-it)

**Google Gemini sur Android**
- L'overlay Gemini (appelé par-dessus l'app en cours) propose deux puces : « Ask about screen » (capture d'écran ponctuelle) et « Share screen with Live » (flux continu) — [9to5Google](https://9to5google.com/2025/03/22/gemini-live-astra-rollout-start/) ; [Android Authority](https://www.androidauthority.com/gemini-live-video-screen-sharing-hands-on-3538786)
- Seul l'écran entier peut être partagé, pas une app ni une zone. On arrête depuis la notification « sharing your screen with Gemini Live » — [Android Central](https://www.androidcentral.com/apps-software/ai/how-use-gemini-live-camera-screen-sharing)
- La caméra s'ouvre depuis l'interface Gemini Live, pas depuis l'overlay. Fonction gratuite pour la plupart des utilisateurs Android depuis avril 2025 — [Engadget](https://www.engadget.com/ai/gemini-live-video-and-screen-sharing-is-now-free-for-android-users-140051993.html) ; [Google Blog](https://blog.google/products/gemini/gemini-live-android-tips/)

**Cluely et overlays de réunion (sources secondaires uniquement)**
- Aucune doc technique officielle trouvée. Des avis affirment que l'overlay passe par des hooks GPU bas niveau (DirectX / Metal), sous le chemin de capture de l'OS. Mécanisme non vérifié — [fast.io](https://fast.io/resources/cluely-ai-review-2026/) ; [Skywork](https://skywork.ai/skypage/en/Cluely-AI-My-Deep-Dive-into-the-%2522Invisible%2522-Copilot-That's-Shaking-Up-the-Industry/1976158977886187520)
- Autre explication : la fenêtre resterait hors de la liste des fenêtres que l'OS expose aux outils de partage. Les deux explications ne concordent pas — [Interview Coder blog](https://www.interviewcoder.co/blog/is-cluely-detectable)
- Les clones open source (OpenCluely, Pluely) se disent cachés de Zoom, Meet et Teams. Sous Linux, Electron n'a pas d'équivalent : l'overlay reste visible — [OpenCluely](https://github.com/TechyCSR/OpenCluely) ; [Pluely](https://github.com/tarunerror/pluely)
- macOS : un ingénieur DTS d'Apple a écrit qu'« il n'existe pas d'API publique pour empêcher la capture d'écran ». Sur macOS 15.4+, une fenêtre `NSWindowSharingNone` est quand même capturée par ScreenCaptureKit — [Apple Developer Forums 792152](https://developer.apple.com/forums/thread/792152)
- Selon un billet non officiel, `sharingType = .none` marche encore contre les anciennes API (`CGWindowListCreateImage`), mais plus contre `SCStream` — [Product Hunt / JobPath](https://www.producthunt.com/p/jobpath/how-apps-hide-windows-from-screen-capture-and-what-broke-in-macos-15)
- Les outils de surveillance d'examen (proctoring) détectent par d'autres signaux, par exemple la perte de focus — [Honorlock](https://honorlock.com/?p=36366)

**ChatGPT Pulse (cartes proactives)**
- Fonctionnement : recherche asynchrone pendant la nuit, à partir de la mémoire, de l'historique, des retours et, en option, de Gmail et Google Calendar. Le matin, des cartes visuelles qu'on survole ou qu'on ouvre. Pouce haut / bas et sujets à « curer » pour orienter les éditions suivantes — [OpenAI, Introducing ChatGPT Pulse](https://openai.com/index/introducing-chatgpt-pulse/) ; [TechRadar](https://www.techradar.com/ai-platforms-assistants/chatgpt/chatgpts-new-pulse-feature-will-help-you-manage-your-day-with-handy-visual-updates)
- Selon un résumé de recherche, le centre d'aide OpenAI annonce le retrait de Pulse sous 14 jours et renvoie vers les Scheduled Tasks (briefings récurrents, rappels, surveillance). La page d'aide renvoie une 404 au moment de la vérification. Le retrait est donc probable mais n'a pas pu être relu à la source — [OpenAI Help 12293630](https://help.openai.com/en/articles/12293630-chatgpt-pulse)

**HUD « Jarvis » open source (GitHub)**
- PersonalJarvis (MIT ; Linux, macOS, Windows) : FastAPI + React + pywebview, icône de barre des menus et overlay « Orb », mode sans interface possible — [GitHub PersonalJarvis](https://github.com/PersonalJarvis/PersonalJarvis)
- KofTwentyTwo/Jarvis : HUD macOS en anneau de particules (React / R3F) avec voix d'abord. Demande macOS 26, Apple Silicon, Xcode 16+ — [GitHub](https://github.com/KofTwentyTwo/Jarvis)
- abdushsk/jarvis : backend Python, overlay Swift, mot d'éveil Picovoice, Whisper en local, touche ESC d'arrêt d'urgence — [GitHub](https://github.com/abdushsk/jarvis)
- PanPenek/JarvisAi : mot d'éveil, vision de l'écran, contrôle du bureau, interface web façon Iron Man, 31 outils — [GitHub](https://github.com/PanPenek/JarvisAi)
- J.A.R.V.I.S v2 (Windows) : overlay plein écran transparent, voix et gestes (suivi des mains MediaPipe) — [dev-arnav-95.github.io](https://dev-arnav-95.github.io/J.A.R.V.I.S/)
- openclaw-jarvis-ui : interface Jarvis pour OpenClaw — [GitHub](https://github.com/jincocodev/openclaw-jarvis-ui)

**OpenClaw Canvas (macOS)**
- Ancienne conception : panneau Canvas piloté par l'agent dans une WKWebView (HTML/CSS/JS, A2UI). Le canvas host du Gateway sert les pages A2UI. Envoi par `openclaw nodes canvas a2ui push` (JSONL ou texte). Messages A2UI v0.8 acceptés (`beginRendering`, `surfaceUpdate`, `dataModelUpdate`, `deleteSurface`) ; `createSurface` (v0.9) non pris en charge — [OpenClaw docs (npm 2026.5.7)](https://cdn.jsdelivr.net/npm/openclaw@2026.5.7/docs/platforms/mac/canvas.md) ; [docs.openclaw.ai/hi](https://docs.openclaw.ai/hi/platforms/mac/canvas)
- Conception actuelle : le panneau macOS est une surface native pour des « widget documents » hébergés, gérée par le plugin Canvas. Il n'accepte plus de push ni de reset A2UI. On passe par `show_widget` avec `presentation.target: "node_panel"`. Commandes du nœud : present, navigate, hide — [docs.openclaw.ai](https://docs.openclaw.ai/platforms/mac/canvas/index.html)

### Inferences
- Deux modèles de « présence » : (a) l'app expose ses entités à l'agent (Apple), ce qui est sémantique, fiable et privé ; (b) l'agent regarde des pixels en direct et pointe (Copilot Highlights, Gemini Live). Pour un HUD natif, le modèle (a) passe par l'arbre d'accessibilité et les métadonnées d'app, le modèle (b) par une capture plus de la vision.
- Le schéma Pulse (lot de nuit, cartes, retours, sujets) a été replié dans des tâches planifiées. Pour OpenAI, le proactif utile est personnalisé, orienté action et pilotable.
- Pour un HUD qui doit rester visible pendant un partage, ou au contraire en être exclu, il ne faut pas compter sur `sharingType` sous macOS 15+.

### Gaps
- Sans source fiable consultée : Raycast AI, Dia / Arc, ChatGPT app de bureau (fenêtre compagnon, « Work with Apps »), widgets interactifs macOS (WidgetKit + App Intents), Windows Recall (mécanique et état 2026). Non couverts faute de budget de recherche.
- Rien d'officiel sur le mécanisme réel d'invisibilité de Cluely.
- Retrait de Pulse : la page d'aide est en 404, donc ni la date exacte ni le texte n'ont été confirmés.

## 2. Cartes de réponse riches (produits, prix, lieux)

### Takeaway
Les cartes produit d'AI Mode (Google) et de ChatGPT viennent de flux marchands structurés (Merchant Center / Shopping Graph ; Product Feed Spec d'OpenAI), pas du texte libre du modèle. Le modèle choisit, le flux fournit prix, stock et images.

### Cited Findings
- Google AI Mode repose sur le Shopping Graph : plus de 50 milliards de fiches, dont 2 milliards mises à jour chaque heure. Les données viennent de Merchant Center. Les fiches montrent avis, prix, couleurs et disponibilité. Une icône « try it on » donne l'essayage virtuel des vêtements — [Google Blog, AI Mode shopping](https://blog.google/products/shopping/google-shopping-ai-mode-virtual-try-on-update/)
- Agentic checkout : Google ajoute l'article au panier du marchand et paie avec Google Pay. Point d'entrée typique : un suivi de prix avec un prix cible. Marchands américains éligibles : Wayfair, Chewy, Quince, une partie des boutiques Shopify (nov. 2025). Google fait aussi appeler les magasins par une IA — [Google Blog, agentic checkout](https://blog.google/products/shopping/agentic-checkout-holiday-ai-shopping/) ; [TechCrunch 13/11/2025](https://techcrunch.com/2025/11/13/google-expands-ai-shopping-with-conversational-search-agentic-checkout-and-an-ai-that-calls-stores-for-you)
- Le paiement passe par le Universal Commerce Protocol (UCP), co-développé par Shopify et Google, selon Shopify (source marchande) — [Shopify blog](https://www.shopify.com/au/blog/google-ai-shopping)
- OpenAI Product Feed : les marchands envoient des données produit structurées pour que ChatGPT affiche leurs produits. L'accès est réservé à des partenaires approuvés — [OpenAI Commerce, key concepts](https://developers.openai.com/commerce/guides/key-concepts) ; [chatgpt.com/merchants](https://chatgpt.com/merchants/)
- Formats CSV, TSV, XML ou JSON, mise à jour jusqu'à toutes les 15 minutes. Drapeaux `enable_search` / `enable_checkout` par produit. Titre limité à 150 caractères, description à 5 000. Champ `related_product_id` pour la vente croisée. Source tierce (Lengow) — [Lengow](https://www.lengow.com/get-to-know-more/chatgpt-product-feed/)
- Pile ACP : Product Feed Spec, Agentic Checkout Spec et Delegated Payment Spec (Stripe Shared Payment Token en premier). Hors périmètre PCI — [OpenAI Commerce specs](https://developers.openai.com/commerce/specs) ; [llms-full](https://developers.openai.com/commerce/llms-full.txt)
- OpenAI dit abandonner l'Instant Checkout autonome dans ChatGPT au profit d'une meilleure découverte et d'un checkout géré par le marchand — [chatgpt.com/merchants](https://chatgpt.com/merchants/)
- Page d'aide « Shopping in ChatGPT » (résultats shopping, shopping research) — [OpenAI Help 11128490](https://help.openai.com/en/articles/11128490-shopping-in-chatgpt)

### Inferences
- Une carte produit fiable assemble des champs vérifiables (titre, image, prix, devise, stock, marchand, note, lien). Le modèle classe et résume, il n'invente pas le prix.
- La tendance 2026 va vers un checkout côté marchand, avec un agent qui oriente vers ce checkout.

### Gaps
- Perplexity (cartes shopping / lieux) : non recherché.
- Le rôle exact de schema.org dans ces cartes (en plus des flux) n'a pas été confirmé par une source primaire.
- Cartes de lieux (Maps dans AI Mode) : non couvertes.

## 3. Frameworks d'UI générative : comment l'agent déclare la mise en page, met à jour et reçoit les événements

### Takeaway
Trois familles coexistent. (1) UI déclarative en JSON avec catalogue de composants de confiance (A2UI) : l'agent envoie des données, le client rend en natif. (2) HTML en iframe sandboxée lié à un outil (MCP Apps, qui a absorbé OpenAI Apps SDK et MCP-UI). (3) Composants choisis par le code de l'app selon l'appel d'outil (Vercel AI SDK tool parts, CopilotKit), transportés par AG-UI.

### Cited Findings
**A2UI (Google, v1.0 « Candidate », mise à jour le 8 juin 2026)**
- Messages agent vers renderer : `createSurface` (`surfaceId`, `catalogId`, `sendDataModel`, `components`, `dataModel`, `metadata`), `updateComponents`, `updateDataModel` (`path` en JSON Pointer, `value` ; `null` supprime), `deleteSurface`, `callRendererFunction`, `agentFunctionResponse`. Réutiliser un `surfaceId` donne `INTEGRITY_ERROR` — [A2UI v1.0 spec](https://a2ui.org/specification/v1.0-a2ui/)
- Composants en liste plate (liste d'adjacence) reliée par ids, avec un `root` obligatoire. Les enfants manquants s'affichent comme espaces réservés jusqu'à leur arrivée, d'où un rendu progressif. Contraintes `allowedParents` / `allowedChildren` — [A2UI v1.0 spec](https://a2ui.org/specification/v1.0-a2ui/)
- Liaison aux données par `{"@path": ...}` et `{"@call": ..., "args": {...}}`. Les gabarits itèrent sur un chemin de données. Les champs de saisie écrivent dans le modèle local. Rien ne part vers l'agent tant qu'aucune action ne se déclenche — [A2UI v1.0 spec](https://a2ui.org/specification/v1.0-a2ui/)
- Un catalogue est un document JSON Schema (`catalogId`, `instructions`, `components`, `functions`). Les fonctions déclarent `allowedCallers` (`rendererOnly`, `agentOnly`, `rendererOrAgent`). Le Basic Catalog est fourni — [A2UI v1.0 spec](https://a2ui.org/specification/v1.0-a2ui/)
- Événements renderer vers agent : `action` (`name`, `surfaceId`, `sourceComponentId`, `timestamp`, `context`), `callAgentFunction`, `rendererFunctionResponse`, `error` — [A2UI v1.0 spec](https://a2ui.org/specification/v1.0-a2ui/)
- Sécurité : `requiresUserActivation` (par ex. `openUrl` exige un geste de l'utilisateur), dialecte regex restreint, clés `@` réservées. Transport libre (AG-UI, extension A2A, MCP, SSE, WebSocket) — [A2UI v1.0 spec](https://a2ui.org/specification/v1.0-a2ui/)
- Renderers officiels : Flutter, Lit, Angular, React. Communautaires : React Native, Swift, Svelte 5. Négociation A2A via `a2uiRendererCapabilities` — [A2UI renderers](https://a2ui.org/ecosystem/renderers/) ; [A2UI v0.9 blog](https://developers.googleblog.com/en/a2ui-v0-9-generative-ui/)
- Renderer A2UI officiel pour Jetpack Compose (Android) — [Android Developers](https://developer.android.com/develop/ui/compose/agentic)
- Guide pour écrire un renderer — [A2UI renderer guide](https://a2ui.org/guides/renderer-development/) ; dépôt — [GitHub google/A2UI](https://github.com/google/A2UI)

**MCP Apps (SEP-1865, stable 2026-01-26)**
- Fusion de MCP-UI et d'OpenAI Apps SDK. Extension `io.modelcontextprotocol/ui`, négociée explicitement — [MCP blog 21/11/2025](https://blog.modelcontextprotocol.io/posts/2025-11-21-mcp-apps/) ; [SEP-1865](https://modelcontextprotocol.io/seps/1865-mcp-apps-interactive-user-interfaces-for-mcp)
- Ressources `ui://` de type MIME `text/html;profile=mcp-app`, liées à un outil par `_meta.ui.resourceUri`. `_meta.ui.visibility` vaut `["model","app"]` par défaut ; un outil réservé à l'app est caché au modèle — [Spec 2026-01-26](https://raw.githubusercontent.com/modelcontextprotocol/ext-apps/main/specification/2026-01-26/apps.mdx)
- Iframe sandboxée. CSP construite depuis `_meta.ui.csp` (`connectDomains`, `resourceDomains`, `frameDomains`), `default-src 'none'` par défaut. Permissions : camera, microphone, geolocation, clipboardWrite — [Spec 2026-01-26](https://raw.githubusercontent.com/modelcontextprotocol/ext-apps/main/specification/2026-01-26/apps.mdx)
- Pont JSON-RPC sur `postMessage`. Vue vers hôte : `ui/initialize`, `tools/call`, `resources/read`, `ui/message`, `ui/open-link`, `ui/request-display-mode`, `ui/update-model-context`. Hôte vers vue : `ui/notifications/tool-input-partial` (streaming des arguments), `tool-input`, `tool-result`, `tool-cancelled`, `host-context-changed`, `ui/resource-teardown`. Modes d'affichage : `inline`, `fullscreen`, `pip`. `hostContext` contient theme, styles, locale, timeZone, containerDimensions, safeAreaInsets — [Spec 2026-01-26](https://raw.githubusercontent.com/modelcontextprotocol/ext-apps/main/specification/2026-01-26/apps.mdx)
- Un outil avec UI doit quand même renvoyer un texte utile aux clients sans Apps — [SEP-1865](https://modelcontextprotocol.io/seps/1865-mcp-apps-interactive-user-interfaces-for-mcp)
- Implémentations Rust : crates `pmcp` (types `ui.rs` / `mcp_apps.rs`) et `mcpkit-core` — [docs.rs pmcp 2.9.0](https://docs.rs/crate/pmcp/2.9.0/source/src/types/mcp_apps.rs) ; [docs.rs mcpkit-core](https://docs.rs/mcpkit-core/0.5.0/src/mcpkit_core/extension/apps.rs.html)

**OpenAI Apps SDK**
- `window.openai.callTool(name, args)` appelle un outil MCP depuis le widget (l'outil doit autoriser l'appel par le composant). `displayMode`, `theme` et `maxHeight` sont en lecture seule. `requestDisplayMode` demande PiP ou plein écran — [Apps SDK reference](https://developers.openai.com/apps-sdk/reference)
- OpenAI recommande désormais le pont MCP Apps pour toute nouvelle UI. `window.openai` reste pour les extras propres à ChatGPT. Correspondances : `displayMode` vers `app.getHostContext()?.displayMode`, `callTool` vers `app.callServerTool` — [OpenAI plugins reference](https://developers.openai.com/plugins/reference.md) ; [ext-apps migration guide](https://apps.extensions.modelcontextprotocol.io/api/documents/Migrate_OpenAI_App.html)

**Vercel AI SDK**
- Depuis AI SDK 5, les parties d'outil sont typées `tool-${toolName}`, avec les états `input-available` et `output-available`. L'app associe chaque outil à un composant React dans `useChat` — [AI SDK docs (ai@7)](https://app.unpkg.com/ai@7.0.173/files/docs/04-ai-sdk-ui/04-generative-user-interfaces.mdx)
- `streamUI` (RSC) est expérimental, sans appels d'outils parallèles ni multi-étapes. Migration recommandée vers `streamText` + `useChat` — [Migrating RSC to UI](https://ai-sdk.dev/docs/ai-sdk-rsc/migrating-to-ui.md)

**AG-UI / CopilotKit**
- Protocole d'événements (SSE ou binaire). Familles d'événements : Lifecycle (RunStarted/Finished/Error, StepStarted/Finished) ; TextMessage* ; ToolCall* (Start, Args, End, Result, Chunk) ; StateSnapshot / StateDelta (JSON Patch RFC 6902) / MessagesSnapshot ; ActivitySnapshot / ActivityDelta ; Raw / Custom ; Reasoning* ; Subagent* — [AG-UI events](https://docs.ag-ui.com/concepts/events.md)
- StateSnapshot remplace tout l'état. StateDelta applique des patches. En cas d'incohérence, le client redemande un snapshot — [AG-UI events](https://docs.ag-ui.com/concepts/events.md)
- Frontend tools (actions exécutées côté client), interruptions avec humain dans la boucle (pause, approbation, édition), UI générative statique et déclarative — [AG-UI intro](https://docs.ag-ui.com/introduction.md)
- Typologie CopilotKit : UI générative contrôlée = AG-UI ; déclarative = A2UI / Open-JSON-UI ; ouverte = MCP Apps. AG-UI sert de couche d'exécution sous les trois — [CopilotKit generative-ui](https://github.com/CopilotKit/generative-ui) ; [Google Dev Blog A2UI + CopilotKit](https://developers.googleblog.com/build-generative-ui-apps-with-a2ui-copilotkit-agents/)
- Déploiement sur Amazon Bedrock AgentCore — [AWS ML blog](https://aws.amazon.com/blogs/machine-learning/build-generative-ui-for-ai-agents-on-amazon-bedrock-agentcore-with-the-ag-ui-protocol/)

### Inferences
- Pour un client natif (non web), A2UI est le seul des trois à viser un rendu natif à partir d'un catalogue de confiance : pas de HTML, pas d'iframe. Le modèle liste plate + `updateDataModel` par JSON Pointer se prête au streaming incrémental et aux espaces réservés. MCP Apps impose un moteur HTML (webview).
- Le modèle d'événements A2UI (`action` avec `context`, `requiresUserActivation`) répond directement à « clic, rejet, épingler » : chaque geste est une `action` nommée renvoyée à l'agent. Le « rejet » ou « épingler » reste à définir dans le catalogue.
- StateDelta en JSON Patch (AG-UI) et `updateDataModel` (A2UI) suivent la même logique : diffs ciblés plutôt que re-rendu complet.

### Gaps
- Claude artifacts : mécanisme interne non recherché ici. Claude Desktop rend les MCP Apps (cf. un bug signalé) — [ext-apps issue 671](https://github.com/modelcontextprotocol/ext-apps/issues/671)
- Une SEP a peut-être intégré MCP Apps dans la spec 2026-07-28. Ce n'est pas confirmé par une source primaire.
- Le contenu exact du Basic Catalog A2UI (liste des composants) n'a pas été extrait. Fichier `catalogs/basic/catalog.json` dans le dépôt.
