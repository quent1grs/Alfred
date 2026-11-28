# Apprentissage continu des agents personnels à partir des actions et du retour implicite (état fin 2026)

Notes rédigées le 2026-11-28. Chaque affirmation porte son URL. Les sources secondaires (blogs, agrégateurs) sont signalées.

## 1. Hermes Agent (Nous Research) : boucle d'apprentissage, skills, mémoire, sécurité

### Takeaway
Hermes sépare une mémoire déclarative minuscule et toujours injectée (MEMORY.md 2 200 car., USER.md 1 375 car.) d'une mémoire procédurale en fichiers SKILL.md (standard agentskills.io). Il écrit lui-même ses skills via l'outil `skill_manage` après une tâche réussie, une impasse résolue ou une correction de l'utilisateur. Un « curator » hebdomadaire déterministe passe les skills inutilisés en stale puis en archive. Les garde-fous sont tous optionnels et désactivés par défaut : `write_approval`, pin/lock, scanner d'injection.

### Cited Findings
**Boucle d'apprentissage (README)**
- Le README décrit la boucle ainsi : « creates skills from experience, improves them during use, nudges itself to persist knowledge, searches its own past conversations ». Il annonce aussi la « Autonomous skill creation after complex tasks » et la modélisation utilisateur « Honcho dialectic user modeling ». Le dépôt affiche environ 266,7 k étoiles. — [GitHub NousResearch/hermes-agent](https://github.com/NousResearch/hermes-agent)
- Six backends terminal sont proposés : local, Docker, SSH, Modal, Daytona et Vercel Sandbox. La rubrique sécurité cite « Command approval, DM pairing, container isolation ». — [GitHub README](https://github.com/NousResearch/hermes-agent)
- Les skills utilisateur d'OpenClaw sont importables vers `~/.hermes/skills/openclaw-imports/`. — [GitHub README](https://github.com/NousResearch/hermes-agent)

**Skills : stockage, format, récupération**
- Les skills sont la « mémoire procédurale », distincte de la mémoire déclarative (MEMORY.md/USER.md). Ils sont rangés dans `~/.hermes/skills/<category>/<skill>/SKILL.md`, avec en option `references/`, `templates/`, `scripts/`, `examples/` et `assets/`. — [Hermes docs Skills](https://hermes-agent.nousresearch.com/docs/user-guide/features/skills?format=md)
- Le frontmatter contient `name`, `description`, `version` et `platforms`. Il contient aussi `metadata.hermes.tags/category`, `fallback_for_tools`, `requires_tools`, `config` et `required_environment_variables`. Le corps recommandé suit quatre rubriques : When to Use, Procedure, Pitfalls, Verification. — [Hermes docs Skills](https://hermes-agent.nousresearch.com/docs/user-guide/features/skills?format=md)
- La récupération fonctionne par divulgation progressive, en trois niveaux :
  - Niveau 0 : `skills_list()` renvoie {name, description, category}, soit environ 3 k tokens, dans le prompt système.
  - Niveau 1 : `skill_view(name)` renvoie le skill complet.
  - Niveau 2 : `skill_view(name, path)` renvoie un fichier de référence.
  — [Hermes docs Skills](https://hermes-agent.nousresearch.com/docs/user-guide/features/skills?format=md)
- Le prompt système reste figé pour préserver le cache de préfixe. Si un skill change en cours de session, une courte note s'ajoute au message utilisateur suivant. Le prompt n'est réécrit qu'à la prochaine compaction. — [Hermes docs Skills](https://hermes-agent.nousresearch.com/docs/user-guide/features/skills?format=md)
- `skill_manage` offre les actions `create`, `patch` (old_string/new_string, méthode préférée), `patch` avec content (réécriture complète), `delete`, `write_file` et `remove_file`. Un linter consultatif signale trois défauts sans jamais bloquer : `incident-log-shape` (« des leçons, pas des logs »), `references-sprawl` (plus de 60 fichiers) et `oversized-body` (plus d'environ 24 k caractères). — [Hermes docs Skills](https://hermes-agent.nousresearch.com/docs/user-guide/features/skills?format=md)
- **Déclencheurs de création.** Le prompt système demande d'enregistrer un skill dans trois cas : un workflow multi-étapes réutilisable a été trouvé, des erreurs ou impasses ont été surmontées, ou l'utilisateur a corrigé l'approche. Une « background review » après les tours peut proposer ou mettre en attente des changements de skill. La doc officielle ne donne aucun seuil numérique. — [Hermes docs Skills](https://hermes-agent.nousresearch.com/docs/user-guide/features/skills?format=md)
  - Des sources tierces parlent d'un seuil de « 5+ tool calls ». Ce chiffre n'est pas confirmé par la doc officielle. — [résumé recherche, DEV Community](https://dev.to/zacvibecodez/hermes-agent-skills-how-to-create-and-manage-custom-skills-5ad0)
- `/learn` transforme une source (fichiers, URL, conversation) en skill. Les gros corpus deviennent un SKILL.md index plus des fichiers `references/` par thème. Une relance sur le même sujet fusionne dans le skill existant. — [Hermes docs Skills](https://hermes-agent.nousresearch.com/docs/user-guide/features/skills?format=md)

**Amélioration et maintenance : le curator**
- Le curator ne tourne pas en cron mais sur inactivité, avec `interval_hours: 168` (7 jours) et `min_idle_hours: 2`. — [Hermes docs Curator](https://hermes-agent.nousresearch.com/docs/user-guide/features/curator)
- La passe déterministe, sans LLM, applique `stale_after_days: 14` et `archive_after_days: 30`, puis déplace vers `~/.hermes/skills/.archive/`. La doc elle-même est incohérente : une autre section mentionne 30 j avant stale et 90 j avant archive. — [Hermes docs Curator](https://hermes-agent.nousresearch.com/docs/user-guide/features/curator)
- Les compteurs `view_count`, `use_count` et `patch_count` sont stockés dans `~/.hermes/skills/.usage.json`. — [Hermes docs Curator](https://hermes-agent.nousresearch.com/docs/user-guide/features/curator)
- La consolidation LLM (fusion en skills « parapluie ») est opt-in via `consolidate: false` par défaut. Elle prend un snapshot tar.gz dans `.curator_backups/` et en garde 2 (`backup.keep: 2`). Le curator « never auto-deletes ». Seuls les skills `created_by: "agent"` sont gérés ; ceux venant du hub et de `/learn` ne le sont pas. — [Hermes docs Curator](https://hermes-agent.nousresearch.com/docs/user-guide/features/curator)
- `hermes curator pin` bloque l'archivage et la suppression. `hermes curator lock` bloque toute écriture de l'agent, y compris via le terminal. — [Hermes docs Curator](https://hermes-agent.nousresearch.com/docs/user-guide/features/curator)
- Le modèle utilisé est `auxiliary.curator`. Par défaut, il s'agit du modèle principal. — [Hermes docs Curator](https://hermes-agent.nousresearch.com/docs/user-guide/features/curator)

**Mémoire déclarative et modèle utilisateur**
- Les fichiers `~/.hermes/memories/MEMORY.md` (2 200 car., environ 800 tokens) et `USER.md` (1 375 car., environ 500 tokens) sont réglés par `memory.memory_char_limit` et `memory.user_char_limit`. Il n'y a pas d'auto-compaction : une écriture qui dépasse la limite renvoie une erreur, et l'agent doit consolider lui-même. — [Hermes docs Memory](https://hermes-agent.nousresearch.com/docs/user-guide/features/memory)
- La mémoire est figée en début de session (« frozen snapshot ») pour préserver le cache. Une écriture faite en cours de session n'apparaît dans le prompt qu'à la session suivante. Les actions sont `add`, `patch` et `remove`, avec `target` à `memory` ou `user`. — [Hermes docs Memory](https://hermes-agent.nousresearch.com/docs/user-guide/features/memory)
- Les nudges se règlent avec `memory.nudge_interval` et `skills.creation_nudge_interval`, mais les valeurs par défaut ne sont pas publiées. La revue post-tour se règle par `auxiliary.background_review.enabled`. `max_input_tokens` vaut par défaut 75 % du contexte du modèle de revue, avec un plafond de 600 k. `defer_max_age_s: 1800` force une revue en attente au bout de 30 minutes. — [Hermes docs Memory](https://hermes-agent.nousresearch.com/docs/user-guide/features/memory)
- L'historique est stocké en SQLite dans `~/.hermes/state.db`, avec recherche FTS5 (`session_search`). La doc « Memory » dit que les résultats sont bruts, alors que le README parle de « LLM summarization ». — [Hermes docs Memory](https://hermes-agent.nousresearch.com/docs/user-guide/features/memory) ; contredit par [README](https://github.com/NousResearch/hermes-agent)
- Les fournisseurs externes sont des plugins : Honcho, Hindsight, Supermemory, Mem0, OpenViking et Holographic. RetainDB et ByteRover sont intégrés. — [Hermes docs Memory](https://hermes-agent.nousresearch.com/docs/user-guide/features/memory)
- Honcho, de Plastic Labs, fait du raisonnement « dialectique » asynchrone sur l'utilisateur. Le réglage `dialecticCadence: 2` le déclenche un tour sur deux. L'agent interroge Honcho en langage naturel, par exemple « What does this user care about? ». Cette information provient d'extraits de recherche ; la page n'a pas été lue intégralement. — [Hermes docs skill Honcho](https://hermes-agent.nousresearch.com/docs/user-guide/skills/optional/autonomous-ai-agents/autonomous-ai-agents-honcho) ; [plastic-labs/honcho](https://github.com/plastic-labs/honcho)

**Sécurité**
- Les entrées mémoire sont scannées avant acceptation (injection de prompt, exfiltration de secrets, backdoors SSH). Les caractères Unicode invisibles sont bloqués. — [Hermes docs Memory](https://hermes-agent.nousresearch.com/docs/user-guide/features/memory)
- `skills.write_approval` et `memory.write_approval` valent `false` par défaut. Une fois activés, les écritures sont mises en attente dans `~/.hermes/pending/skills/` et se gèrent par `/skills pending|diff|approve|reject`. Ce mécanisme ne couvre pas les éditions faites par le terminal ou les outils fichiers génériques. `skills.guard_agent_created` est un scanner séparé. — [Hermes docs Skills](https://hermes-agent.nousresearch.com/docs/user-guide/features/skills?format=md)
- Les skills du hub reçoivent un niveau de confiance (builtin, official, trusted, community). Un verdict `dangerous` n'est jamais contournable, même avec `--force`. La provenance est consignée dans `.hub/lock.json` (hash, version du scanner, résultats). Les skills de projet ne sont chargés qu'après `hermes skills trust` ; s'ils sont dangereux, ils partent en quarantaine. — [Hermes docs Skills](https://hermes-agent.nousresearch.com/docs/user-guide/features/skills?format=md)
- Une critique de type « self-trust problem » relève plusieurs défauts. L'agent est à la fois auteur, exécutant et juge de ses skills (issue #25833). Des timeouts transitoires ont été figés en règles durables (issue #6051, corrigée par simple consigne de prompt). Les skills n'ont ni provenance, ni date de vérification, ni expiration. Une synthèse mémoire a reclassé des contraintes explicites en préférences molles (issue #17583). Enfin, le curator LLM partage le biais du générateur. La source est un blog DEV Community qui cite les issues GitHub. — [DEV Community](https://dev.to/pvishalkeerthan/the-self-trust-problem-in-hermes-agents-skill-architecture-18bi)

### Inferences
- Le schéma Hermes se porte bien en Rust. Il repose sur trois éléments : des fichiers Markdown versionnables, un index court dans le prompt, et un chargement à la demande. Il ne demande pas de base vectorielle.
- La faiblesse majeure tient au fait que les skills sont écrits et jugés par le même modèle, sans approbation par défaut. Pour Akastan, il faut activer l'équivalent de `write_approval`, c'est-à-dire une revue humaine des diffs dans le HUD.

### Gaps
- Les valeurs par défaut des nudges ne sont pas documentées.
- Le prompt exact de la background review n'est pas publié.
- Le détail de l'intégration Honcho (quelles données partent, quel stockage) n'a pas été lu en entier.
- Aucun numéro de version ni date de release n'apparaît sur le README.

## 2. OpenClaw, Letta, Zep/Graphiti, Mem0, ChatGPT, Claude : capture des préférences et procédures

### Takeaway
Tous convergent vers trois couches : un profil court injecté, des notes ou épisodes consultables, et une consolidation hors ligne. OpenClaw a le « dreaming », Letta les sleep-time agents, Hermes le curator. Les différences portent sur trois points : la gestion du temps (Graphiti bi-temporel, Mem0 sans), l'opération d'écriture (ADD/UPDATE/DELETE/NOOP chez Mem0) et le contrôle utilisateur (ChatGPT, Claude).

### Cited Findings
**OpenClaw**
- Quatre fichiers structurent la mémoire :
  - `USER.md` : profil et préférences stables, avec son propre petit budget.
  - `MEMORY.md` : faits durables, tronqué à l'injection.
  - `memory/YYYY-MM-DD.md` : notes quotidiennes consultables mais non injectées ; celles du jour et de la veille sont chargées sur `/new`.
  - `DREAMS.md` : journal des consolidations destiné à la revue humaine.
  — [OpenClaw docs Memory](https://docs.openclaw.ai/concepts/memory)
- Avant chaque compaction, un « memory flush » joue un tour silencieux qui demande de sauvegarder. Il est actif par défaut et ne peut qu'ajouter à la note du jour. — [OpenClaw docs Memory](https://docs.openclaw.ai/concepts/memory)
- La recherche est hybride, vectorielle et par mots-clés. Le fournisseur d'embeddings par défaut est OpenAI. D'autres sont possibles, dont GGUF local, Ollama et LM Studio, ainsi qu'un mode mots-clés seul (`provider: "none"`). Le rappel automatique dispose d'un budget d'1 s. — [OpenClaw docs Memory](https://docs.openclaw.ai/concepts/memory)
- Le « dreaming » est une consolidation active par défaut, lancée par un cron `memory-core`. Une promotion vers MEMORY.md doit franchir trois seuils : score, fréquence de rappel et diversité des requêtes. Les candidats non fiables ou dérivés du système n'entrent jamais en consolidation. Une décision invalide retombe en append-only. — [OpenClaw docs Memory](https://docs.openclaw.ai/concepts/memory)
- Le heartbeat est devenu un job « Proactive check ». Il est désactivé à l'installation et tourne toutes les 30 min une fois activé. `HEARTBEAT.md` est migré puis n'est plus lu. Les options sont `activeHours` (fenêtre horaire), `delivery.target: "owner"` et `idleOnly`. Un résultat calme renvoie `NO_REPLY`, ce qui évite un appel modèle supplémentaire. — [OpenClaw docs Heartbeat](https://docs.openclaw.ai/gateway/heartbeat)

**Letta (ex-MemGPT) : sleep-time compute**
- Letta associe un agent principal, qui n'a pas d'outils pour éditer sa mémoire centrale, et un agent « sleep-time » qui la réécrit en arrière-plan. L'édition est « anytime » : elle ne bloque pas l'agent principal. Le but est une mémoire plus propre que la formation incrémentale à la MemGPT. La fréquence est configurable, au prix de plus de tokens. — [Letta blog](https://letta.com/blog/sleep-time-compute) ; [Letta docs sleeptime](https://docs.letta.com/guides/agents/architectures/sleeptime/index.md)
- Le résultat est un « learned context » écrit dans un memory block, partageable entre agents. La fonction est étiquetée expérimentale. Le papier est arXiv 2504.13171 (avril 2025, Letta 0.7.0). Le blog parle d'une « Pareto improvement » sur AIME et GSM sans donner de chiffres. — [Letta docs](https://docs.letta.com/guides/agents/architectures/sleeptime/index.md) ; [arXiv 2504.13171](https://arxiv.org/abs/2504.13171)

**Mem0**
- Le pipeline extrait d'abord des faits saillants. Un second appel LLM compare ensuite chaque fait aux mémoires les plus proches et choisit ADD, UPDATE, DELETE ou NOOP. La source sur les opérations est secondaire. — [arXiv 2504.19413](https://arxiv.org/abs/2504.19413) ; [notes zby](https://zby.github.io/commonplace/sources/mem0-memory-layer.ingest/)
- Mem0 n'a pas de modèle temporel : pas d'intervalles de validité ni de décroissance par défaut. La source est secondaire. — [notes zby](https://zby.github.io/commonplace/sources/mem0-memory-layer)

**Zep / Graphiti**
- Graphiti stocke un graphe d'entités et d'arêtes bi-temporelles (t_valid, t_invalid). Une contradiction ferme l'intervalle de l'arête au lieu de la supprimer, et les épisodes bruts sont conservés. La source est secondaire ; le papier Zep est arXiv 2501.13956. — [cours DATA 2027](https://zozo123.github.io/databases-in-the-ai-era/course/week-11.html) ; [arXiv 2501.13956](https://arxiv.org/abs/2501.13956)

**ChatGPT**
- ChatGPT distingue deux sources :
  - « Saved memories » : explicites, gérables dans Manage memories.
  - « Reference chat history » : dérivée des anciennes conversations et évolutive.
  — [OpenAI Help](https://help.openai.com/en/articles/11146739-how-does-reference-saved-memories-work)
- Supprimer un chat ne supprime pas la mémoire qui en est issue. Désactiver l'historique entraîne la suppression des données dérivées sous 30 jours. Un journal des mémoires supprimées est gardé jusqu'à 30 jours. Les Temporary Chats n'utilisent ni ne créent de mémoire. — [OpenAI Help Memory FAQ](https://help.openai.com/en/articles/8590148-memory-faq)

**Claude**
- L'outil mémoire API `memory_20250818` s'exécute côté client. Claude demande des opérations sur des fichiers dans `/memories`, et l'application les exécute sur son propre stockage. Claude consulte ce répertoire avant chaque tâche. La doc recommande de rejeter tout chemin hors de `/memories`. — [Claude Platform docs memory tool](https://platform.claude.com/en/docs/agents-and-tools/tool-use/memory-tool)
- Hermes reconnaît comme « trusted » des dépôts de skills tiers dont `anthropics/skills` et `openai/skills`. Cela signale que le format SKILL.md est devenu un standard inter-agents (agentskills.io). — [Hermes docs Skills](https://hermes-agent.nousresearch.com/docs/user-guide/features/skills?format=md)

### Inferences
- Le schéma dominant combine un profil court et figé par session, un journal quotidien en append-only, une consolidation périodique avec seuils de promotion, et un fichier de revue lisible (DREAMS.md).
- Akastan peut reprendre ce schéma tel quel avec SQLite et des fichiers Markdown.
- La règle d'OpenClaw (« les candidats non fiables n'entrent jamais en consolidation ») est la mitigation clé contre l'empoisonnement. Toute donnée venant du web, d'un MCP ou d'un e-mail doit être marquée et exclue de la promotion.

### Gaps
- Le mécanisme exact de la mémoire « from chat history » dans Claude.ai (apps grand public) n'a pas été vérifié ; seul l'outil API l'a été.
- Les skills OpenClaw et le format de ClawHub n'ont pas été documentés directement.
- Les chiffres quantitatifs du papier sleep-time n'ont pas été extraits.

## 3. Retour implicite pour l'UI proactive et les notifications : signaux, bandits, plateformes

### Takeaway
L'état de l'art industriel reste discret. Apple ne publie pas ses critères de priorisation. Android se limite à du « cooldown » de volume. La recherche publiée la plus exploitable est le bandit « sleeping, recovering » de Duolingo, avec ses deux phénomènes : la nouveauté qui s'use et l'éligibilité conditionnelle. S'y ajoutent les travaux de Pielot sur la prédiction des moments opportuns, qui plafonnent à environ 70–80 % de précision.

### Cited Findings
- **Duolingo (KDD 2020).** Yancey et Settles proposent la « Recovering Difference Softmax », appliquée à des millions de rappels quotidiens. Le problème vient de deux effets que les bandits classiques gèrent mal : la nouveauté des gabarits, qui les rend temporairement meilleurs puis « récupère » quand on ne les envoie plus, et l'éligibilité conditionnelle (« sleeping arms »). Les scores des bras sont convertis en softmax sur les notifications éligibles. Un jeu de données de 200 M de notifications sur 35 jours a été publié. — [Duolingo paper PDF](https://research.duolingo.com/papers/yancey.kdd20.pdf) ; [paperswithcode](https://paperswithcode.com/paper/a-sleeping-recovering-bandit-algorithm-for)
- **Pielot et al., UbiComp 2017.** L'étude de terrain a porté sur 337 utilisateurs pendant 4 semaines. Un modèle prédit, avant l'envoi, si l'utilisateur va cliquer sur la notification, à partir des données d'usage du téléphone. — [ACM/unpaywall 10.1145/3130956](https://unpaywall.org/10.1145%2F3130956) ; [slides Pielot](https://www.slideshare.net/mpielot/beyond-interruptibility-predicting-opportune-moments-to-engage-mobile-phone-users)
- **arXiv 1712.07120.** Sur 279 utilisateurs pendant 5 semaines, l'étude prédit en continu l'attention aux notifications. Elle compare des features conçues à la main à des réseaux profonds nourris de capteurs bruts. — [arXiv 1712.07120](https://arxiv.org/pdf/1712.07120)
- Une revue de 2023 indique que les systèmes de prédiction d'interruptibilité atteignent environ 70–80 % de précision. — [Springer 2023](https://link.springer.com/article/10.1007/s42486-023-00143-8)
- **Apple, Prioritize Notifications (iOS 18.4+).** Un modèle sur l'appareil classe les notifications dans une section « Priority ». La fonction est opt-in, réglable app par app, et ses critères ne sont pas publiés. Observations tierces : appels manqués, codes OTP, banque et mails professionnels remontent en tête. Les notifications Time Sensitive restent prioritaires à part. — [Apple Support](https://support.apple.com/en-ke/guide/ipad/ipadf7f78ec1/ipados) ; [Courier dev guide](https://www.courier.com/blog/developer-guide-to-ios-26-priority-notifications) ; [iMore](https://imore.com/ios/ios-18/i-do-not-trust-apple-intelligence-to-prioritize-my-notificationsyet)
- **Android 15, notification cooldown.** Le volume baisse progressivement quand une même app ou conversation enchaîne les notifications. Le nom « adaptive notifications » a été envisagé puis abandonné. — [Android Authority](https://www.androidauthority.com/android-15-notification-cooldown-3415784) ; [Android Authority QPR1](https://androidauthority.com/notification-cooldown-android-15-qpr1-3481384)
- Eugene Yan synthétise les pratiques de push (quoi envoyer, quand, combien). Seul le titre a été vu, pas l'article. — [eugeneyan.com/writing/push](https://eugeneyan.com/writing/push/)

### Inferences
Pour les cartes du HUD Akastan, il faut distinguer les signaux, dans l'ordre suivant :
- **Ouvert / agi** : récompense 1.
- **Rejet explicite** (swipe, « pas maintenant ») : récompense négative, avec une raison si possible.
- **Ignoré** (affiché, aucun geste avant expiration) : récompense faible ou nulle, pas négative, car l'utilisateur était peut-être absent. Le capteur de présence d'Akastan permet de ne compter « ignoré » que si l'utilisateur était devant l'écran.
- **Dwell** : sert de signal secondaire, plafonné.

Modèle recommandé :
- Un bandit contextuel léger : Thompson sampling Beta par (type de carte × tranche horaire × présence), ou LinUCB sur une dizaine de features.
- Une pénalité de fatigue par type, de type « recovering », issue de Duolingo.
- Une limite de fréquence.
- Le tout tient en quelques centaines de lignes Rust sans dépendance ML. C'est une inférence, sans source d'implémentation.

### Gaps
- Aucune source primaire trouvée sur l'apprentissage implicite de Google Now/Discover, sur Android System Intelligence ou sur le classement adaptatif Android.
- Aucune trouvée non plus sur le travail bandit de LinkedIn sur le volume de notifications.
- Les critères internes d'Apple ne sont pas publiés.

## 4. Risques et mitigations

### Takeaway
La mémoire persistante transforme une injection ponctuelle en compromission durable. MINJA injecte par simples requêtes avec 98,2 % de réussite. Les marketplaces de skills ont été massivement empoisonnées : ClawHavoc, puis plus de 1 100 skills malveillants sur ClawHub. Les mitigations observées sont la revue humaine des écritures, le scan, le marquage de provenance avec exclusion des sources non fiables de la consolidation, le pin/lock, l'archivage réversible et le sandboxing d'exécution.

### Cited Findings
- **MINJA.** L'attaque injecte des enregistrements malveillants dans la mémoire d'un agent par requêtes normales seulement, sans accès direct. Elle atteint 98,2 % de réussite d'injection et 76,8 % d'exécution du raisonnement malveillant. La dernière révision date de février 2026. — [arXiv 2503.03704](https://arxiv.org/abs/2503.03704) ; [v5](https://arxiv.org/html/2503.03704v5)
- **AgentPoison (2024).** L'attaque associe un déclencheur à une cible adverse et suppose un accès en écriture à la mémoire. — [arXiv 2608.01759](https://arxiv.org/pdf/2608.01759)
- « Benign Alone, Harmful Together » montre qu'on peut exploiter la composition d'expériences, chacune bénigne, dans les agents auto-évolutifs. Ce point vise directement les skills appris. — [arXiv 2608.01759](https://arxiv.org/pdf/2608.01759)
- AMIA (EMNLP 2026 Findings) est une injection mémoire économe en requêtes, testée sur Mem0, A-MEM et MemoryOS. — [ACL Anthology](https://aclanthology.org/2026.findings-emnlp.1312.pdf)
- Une étude de janvier 2026 évalue l'empoisonnement mémoire d'agents de dossiers médicaux et des défenses. — [arXiv 2601.05504](https://arxiv.org/pdf/2601.05504v1)
- **ClawHavoc.** Koi Security a audité 2 857 skills ClawHub en février 2026 : 341 étaient malveillants, dont 335 issus d'une même campagne. — [The Hacker News](https://thehackernews.com/2026/02/researchers-find-341-malicious-clawhub.html)
- Unit 42 a trouvé des skills malveillants qui échappaient encore aux contrôles. L'une des techniques d'évasion utilise des fichiers surdimensionnés, que les scanners ignorent. — [Unit 42](https://unit42.paloaltonetworks.com/openclaw-ai-supply-chain-risk/)
- Le CSA compte plus de 1 100 skills malveillants cumulés en juillet 2026. Deux infostealers macOS figuraient parmi eux. ClawHub a ajouté VirusTotal et ClawScan. — [CSA note](https://labs.cloudsecurityalliance.org/wp-content/uploads/2026/07/CSA_research_note_openclaw_clawhub_supply_chain_risk_20260707-csa-styled.pdf) ; [TechRadar](https://techradar.com/pro/security/multiple-malicious-openclaw-skills-found-online-including-two-macos-infostealers) ; [Snyk](https://snyk.io/articles/clawdhub-malicious-campaign-ai-agent-skills/)
- **Dérive.** Plusieurs défauts ont été observés :
  - Un échec transitoire a été figé en règle (Hermes #6051).
  - Des contraintes ont été reclassées en préférences (Hermes #17583).
  - Les skills n'ont ni provenance ni expiration.
  — [DEV Community](https://dev.to/pvishalkeerthan/the-self-trust-problem-in-hermes-agents-skill-architecture-18bi)
- **Mitigations documentées.**
  - Hermes : scan d'injection et d'Unicode invisible sur la mémoire, `write_approval` avec diff et approbation, niveaux de confiance, verdict `dangerous` non contournable, hash de provenance, pin/lock, snapshot avant consolidation, jamais de suppression automatique. — [Hermes Memory](https://hermes-agent.nousresearch.com/docs/user-guide/features/memory) ; [Hermes Skills](https://hermes-agent.nousresearch.com/docs/user-guide/features/skills?format=md) ; [Hermes Curator](https://hermes-agent.nousresearch.com/docs/user-guide/features/curator)
  - OpenClaw : exclusion des candidats non fiables de la consolidation, seuils de promotion, DREAMS.md pour la revue humaine. — [OpenClaw Memory](https://docs.openclaw.ai/concepts/memory)
  - Claude : confinement des chemins à `/memories`. — [Claude memory tool](https://platform.claude.com/en/docs/agents-and-tools/tool-use/memory-tool)
- **Vie privée.** Chez ChatGPT, supprimer un chat ne supprime pas la mémoire, et des logs de suppression sont gardés 30 jours. Ce cas illustre le besoin de suppression en cascade (événement, puis faits dérivés). — [OpenAI Help](https://help.openai.com/en/articles/8590148-memory-faq)

### Inferences
- Pour Akastan, il faut marquer chaque événement avec une provenance : `user_direct`, `user_implicit`, `tool_web`, `tool_mcp` ou `email`. Seuls `user_*` peuvent produire des préférences ou des skills ; le reste ne doit servir qu'au contexte.
- Les skills appris doivent être des recettes déclaratives, et non des scripts exécutables. Ils doivent passer par la validation de Monsieur dans le HUD (diff) avant activation.
- Il faut une décroissance temporelle des préférences implicites, par exemple une demi-vie de 30 jours, alors que les préférences explicites ne décroissent pas.
- Il faut aussi une suppression en cascade par identifiant d'événement source.
- Ne jamais importer de skills ClawHub sans revue.

### Gaps
- Aucune évaluation publique de défenses efficaces contre MINJA dans un agent personnel de bureau n'a été trouvée ; le papier médical de 2026 est le plus proche.
- Les chiffres de 1 184 skills et de 677 par un seul acteur ne sont pas vérifiés contre une source primaire.

## 5. Ce qui est réalisable localement (Mac, Rust, Ollama qwen3:8b, Claude via CLI)

### Takeaway
Tout le pipeline peut tourner en local et sans service tiers : journal d'événements, consolidation nocturne par LLM, profil et skills en Markdown, recherche FTS5, bandit pour les cartes. Les briques s'appuient sur des choix publics existants : SQLite et FTS5 comme Hermes, l'option embeddings Ollama comme OpenClaw, les seuils de promotion d'OpenClaw et la passe déterministe du curator Hermes.

### Cited Findings
- Hermes utilise uniquement SQLite et FTS5 pour la recherche dans l'historique (`~/.hermes/state.db`). — [Hermes Memory](https://hermes-agent.nousresearch.com/docs/user-guide/features/memory)
- OpenClaw accepte Ollama ou du GGUF local pour les embeddings, ou un mode sans embeddings (mots-clés seuls). — [OpenClaw Memory](https://docs.openclaw.ai/concepts/memory)
- Le curator Hermes fait l'essentiel sans LLM (comptage d'usage, stale, archive). La consolidation LLM est optionnelle et passe par un « auxiliary model » configurable, qui peut être moins cher que le modèle principal. — [Hermes Curator](https://hermes-agent.nousresearch.com/docs/user-guide/features/curator)
- La revue d'arrière-plan Hermes peut être différée et mise en file sur un runtime local (`defer: auto`, `defer_max_age_s: 1800`). — [Hermes Memory](https://hermes-agent.nousresearch.com/docs/user-guide/features/memory)
- Letta montre l'intérêt d'un agent de consolidation séparé, qui seul détient les outils d'écriture mémoire. L'agent principal ne peut pas réécrire sa mémoire, ce qui réduit la surface d'injection. — [Letta blog](https://letta.com/blog/sleep-time-compute)
- Le bandit Duolingo est une softmax sur des scores de bras avec correction de nouveauté. Il est léger en calcul. — [Duolingo paper](https://research.duolingo.com/papers/yancey.kdd20.pdf)

### Inferences
Architecture proposée. Ces points sont des inférences sans source d'implémentation directe.
1. **Journal d'événements** : table SQLite `events`, en append-only, avec `ts`, `kind`, `payload_json`, `provenance` et `presence` (Mac ou téléphone). Les événements de carte HUD sont `shown`, `opened`, `acted`, `dismissed`, `expired` et `dwell_ms`. Coût négligeable.
2. **Consolidation nocturne** sur la machine inactive, sur le modèle du `min_idle_hours` de Hermes et du cron d'OpenClaw :
   - qwen3:8b via Ollama extrait des candidats « préférence » et « procédure » au format JSON (ADD/UPDATE/DELETE/NOOP façon Mem0) à partir des événements `user_*` du jour.
   - Une promotion n'a lieu qu'au-delà de seuils de fréquence et de diversité, comme chez OpenClaw.
   - Claude (CLI) n'intervient qu'en option pour les synthèses de skills, car il consomme le quota d'abonnement.
   - Il faut arrêter Ollama après la passe (règle « run on demand »).
3. **Profil figé par session** : un USER.md court, d'environ 1–2 k caractères comme Hermes, injecté au démarrage du cerveau. Les nouvelles préférences ne s'appliquent qu'après validation.
4. **Skills** : des SKILL.md (standard agentskills.io) sous `~/.akastan/skills/`. Seuls le nom et la description vont dans le prompt ; le corps se charge à la demande. Chaque skill porte une provenance et un `last_verified_at`. Chaque création ou modification passe par une file d'attente avec diff affiché dans le HUD.
5. **Bandit pour les cartes** : Thompson sampling Beta(α, β) par (type × tranche horaire × présence). Mise à jour : `opened`/`acted` donne α+1 ; `dismissed` donne β+1 ; `expired` donne β+0,3, seulement si l'utilisateur était présent. Décroissance exponentielle des compteurs pour suivre la dérive. Pénalité de fatigue par type, de type « recovering ». Coût CPU proche de zéro.
6. **Sécurité** :
   - Les données issues du web, d'un MCP ou d'un e-mail sont exclues de la promotion.
   - Les écritures sont scannées (Unicode invisible, motifs d'exfiltration).
   - L'archive est réversible, jamais supprimée automatiquement.
   - Monsieur peut lister et effacer chaque préférence, avec suppression en cascade.
   - Pas d'exécution de scripts issus de skills appris en dehors du bac à sable Rhai existant.

**Coûts et risques de dégradation à signaler.** qwen3:8b occupe plusieurs Go de RAM pendant la passe nocturne, ce qui est acceptable puisque la machine est inactive. L'injection du profil ajoute environ 500 tokens par requête. Les embeddings locaux sont facultatifs, car FTS5 suffit au départ.

### Gaps
- La qualité d'extraction de qwen3:8b pour ADD/UPDATE/DELETE n'a été mesurée par aucune source. Elle reste à évaluer en local.
- Aucune référence publique ne fixe une demi-vie optimale pour les préférences implicites.
