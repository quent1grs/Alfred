//! Outils d'Alfred pendant une conversation : HUD, météo, tâches, rappels, actions des connecteurs, MCP.
//! Toute action passe par `ActionService` (validation, contexte contaminé).

use std::sync::Arc;

use akastan_brain::tools::{Tool, ToolBox};
use akastan_core::actions::ActionService;
use akastan_core::hud::{Body, Card, CardKind, HudCommand, Row};
use akastan_core::ui::{Kind, UiMessage};
use akastan_core::settings::{McpServer, McpTransport, Settings};
use akastan_connectors::weather::Weather;
use serde_json::{Value, json};
use tokio::sync::mpsc::UnboundedSender;

/// Outils MCP connus (liste mise en cache au démarrage) : (serveur, outil, description, schéma).
pub type McpCatalog = Arc<tokio::sync::RwLock<Vec<(String, String, String, Value)>>>;

/// Les actions qui ramènent du contenu externe dans la conversation.
fn taints(action: &str) -> bool {
    action.starts_with("gmail.search") || action.starts_with("github.") || action.starts_with("calendar.") || action.starts_with("web.") || action.starts_with("navigateur.") || action == "mac.lire" || action.starts_with("trajet.") || action.starts_with("lieu.") || action.starts_with("lieux.") || action == "mcp.call"
}

/// Les actions dont le résultat est personnel (mails, banque, agenda, messages) : pseudonymisé avant un cerveau cloud.
fn sensitive(action: &str) -> bool {
    ["gmail.", "mail.", "bank.", "calendar.", "message."].iter().any(|p| action.starts_with(p))
}

fn card_from(v: &Value) -> Card {
    let s = |k: &str| v[k].as_str().unwrap_or_default().to_string();
    let mut c = Card::new(if s("id").is_empty() { s("titre").to_lowercase() } else { s("id") }, CardKind::parse(&s("type")), s("titre")).meta(s("meta"));
    if let Some(n) = v["chiffre"].as_object() {
        c.body.push(Body::Metric {
            value: n.get("valeur").map(|x| x.as_str().map(String::from).unwrap_or_else(|| x.to_string())).unwrap_or_default(),
            unit: n.get("unite").and_then(Value::as_str).unwrap_or_default().into(),
            caption: n.get("legende").and_then(Value::as_str).unwrap_or_default().into(),
        });
    }
    if let Some(rows) = v["lignes"].as_array() {
        c.body.push(Body::Rows {
            rows: rows
                .iter()
                .map(|r| match r {
                    Value::String(t) => Row::text(t.clone()),
                    _ => Row { label: r["libelle"].as_str().unwrap_or_default().into(), text: r["texte"].as_str().unwrap_or_default().into(), emphasis: r["important"].as_bool().unwrap_or(false) },
                })
                .collect(),
        });
    }
    if let Some(ch) = v["courbe"].as_object() {
        c.body.push(Body::Chart {
            points: ch.get("points").and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_f64).collect()).unwrap_or_default(),
            labels: ch.get("libelles").and_then(Value::as_array).map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect()).unwrap_or_default(),
            threshold: ch.get("seuil").and_then(Value::as_f64),
        });
    }
    if let Some(p) = v["progression"].as_object() {
        c.body.push(Body::Progress { value: p.get("valeur").and_then(Value::as_f64).unwrap_or(0.0) as f32, caption: p.get("legende").and_then(Value::as_str).unwrap_or_default().into() });
    }
    c
}

/// L'outil de composition du HUD : A2UI 1.0 (catalogue de base, sous-ensemble) et catalogue du HUD.
const COMPOSER: &str = "Ton écran : compose librement ce que tu montres à Monsieur sur le HUD, au format A2UI 1.0 (messages JSON). \
Ce que tu trouves (recherche web, page lue, cours de bourse, trajet) s'affiche déjà tout seul : n'utilise cet outil que pour montrer autre chose, ou réorganiser l'écran. \
Une surface = une liste plate de composants {id, component, …} avec une racine id \"root\", un modèle de données (dataModel) lié par {\"@path\": \"/chemin\"}, \
et un placement hud {zone, largeur, hauteur, x, y, importance, duree, garder} (zone libre : x et y entre 0 et 1, coin haut-gauche ; au-delà de la hauteur, le contenu défile). Messages : createSurface {surfaceId, components, dataModel, hud} ; \
updateComponents {surfaceId, components} (ajoute ou remplace par id) ; updateDataModel {surfaceId, path, value} (faire évoluer en direct) ; \
updatePlacement {surfaceId, hud} (déplacer, agrandir, rétrécir : « agrandis la carte », « mets-la en bas à gauche » ; seuls les champs donnés changent, ex. {\"largeur\": 900, \"hauteur\": 700} pour agrandir ; une carte géographique grandit avec sa surface) ; deleteSurface {surfaceId}. \
Le résultat donne a_l_ecran : les surfaces affichées (id, zone, largeur, hauteur), y compris celles qui s'affichent d'elles-mêmes (trajet, lieu, recherche, page, lecture, fiche-…) ; appelle l'outil avec messages: [] pour simplement regarder l'écran avant d'agir. \
Mini-outil (instantané, sans toi) : ajoute à createSurface un « script » Rhai ; un bouton d'action {\"event\": {\"name\": \"local.f\", \"context\": {…}}} appelle fn f(data, ctx) du script, qui rend le dataModel modifié, affiché aussitôt (ex. fn plus(data, ctx) { data.n += 1; data }). Sans réseau ni fichiers. \
Composants : Text {text, variant: h1|h2|h3|body|caption|label|emphasis|muted|mono} ; Row/Column {children: [ids] ou {path, componentId} pour répéter un gabarit sur une liste, justify, align} ; \
List {children, direction} ; Card {child} ; Divider ; Icon {name: alarm|calendar|mail|check|warning|info|star|euro|weather|rain|phone|home|location|person|trending_up|trending_down} ; \
Badge {text, tone: accent|green|orange|red|muted} ; Metric {value, unit, caption} (grand chiffre) ; Chart {points: [nombres], labels, threshold, height} (courbe) ; \
Progress {value 0-1, caption} ; Countdown {until: date ISO 8601, caption} ; Image {url https d'une vraie image trouvée, variant: smallFeature|mediumFeature|largeFeature|header} ; \
Map {center: [lat, lon], zoom 2-18, markers: [{at: [lat, lon], label, color}], route: [[lat, lon]…], height} : une vraie carte (lieu, adresse, quartier) ; \
Button {child: id d'un Text, action: {event: {name, context}}, variant: primary|borderless} (name « ouvrir » avec context {url} ouvre la page chez Monsieur) ; CheckBox {label, value: {@path}}. \
Couleurs : accent, red, green, orange, yellow, purple, teal, muted, text. \
Zones : droite (défaut, colonne), gauche, centre, haut, bas, haut_gauche, haut_droite, bas_gauche, bas_droite, plein_ecran, libre (avec x, y de 0 à 1). \
importance : info (discret), important (liseré bleu), urgent (liseré rouge pulsé ; plein_ecran pour ce qui ne peut pas attendre). duree en secondes (sinon jusqu'à la fin de la conversation) ; garder: true pour qu'elle reste après. \
Un clic sur un bouton te revient comme un geste de Monsieur. Montre ce qui aide à comprendre ou à décider, jamais tes phrases ; une surface lisible d'un coup d'œil ; retire ce qui ne sert plus.";

fn composer_schema() -> Value {
    json!({"type": "object", "required": ["messages"], "properties": {
        "messages": {"type": "array", "description": "messages A2UI 1.0, dans l'ordre", "items": {"type": "object"}}
    }})
}

/// Applique les messages d'Alfred ; le retour lui signale ce qui a été ignoré, pour qu'il corrige.
fn compose(h: &UnboundedSender<HudCommand>, v: &Value) -> Value {
    let mut done = Vec::new();
    let mut problems = Vec::new();
    for (i, m) in v["messages"].as_array().into_iter().flatten().take(24).enumerate() {
        match UiMessage::from_a2ui(m) {
            Ok(msg) => {
                // agrandir, déplacer, modifier : la surface doit être à l'écran ; seuls les champs donnés changent
                let msg = match msg {
                    UiMessage::Place { surface_id, .. } => match crate::screen::get(&surface_id) {
                        Some(old) => {
                            let hud = m.get("updatePlacement").or(m.get("moveSurface")).map(|x| x["hud"].clone()).unwrap_or_default();
                            UiMessage::Place { place: crate::screen::merge(&old, &hud), surface_id }
                        }
                        None => {
                            problems.push(format!("message {i} : la surface « {surface_id} » n'est pas à l'écran (voir a_l_ecran)"));
                            continue;
                        }
                    },
                    UiMessage::Update { ref surface_id, .. } | UiMessage::Data { ref surface_id, .. } if crate::screen::get(surface_id).is_none() => {
                        problems.push(format!("message {i} : la surface « {surface_id} » n'est pas à l'écran (voir a_l_ecran)"));
                        continue;
                    }
                    other => other,
                };
                // mini-outil : un script Rhai pour les boutons « local.* », exécuté sur place
                if let UiMessage::Create { surface } = &msg {
                    let script = m["createSurface"]["script"].as_str().or(m["script"].as_str());
                    match script {
                        Some(code) => {
                            if let Err(e) = crate::widgets::WIDGETS.install(&surface.id, code, m["createSurface"]["dataModel"].clone()) {
                                problems.push(format!("message {i} : {e}"));
                            }
                        }
                        None => crate::widgets::WIDGETS.remove(&surface.id),
                    }
                }
                if let UiMessage::Delete { surface_id } = &msg {
                    crate::widgets::WIDGETS.remove(surface_id);
                }
                if let UiMessage::Create { surface } = &msg {
                    if surface.component("root").is_none() {
                        problems.push(format!("message {i} : pas de composant « root »"));
                    }
                    for c in &surface.components {
                        if c.kind == Kind::Unsupported {
                            problems.push(format!("message {i} : composant « {} » ignoré (type inconnu ou champ requis manquant)", c.id));
                        }
                    }
                }
                done.push(msg.surface_id().to_string());
                let cmd = HudCommand::Ui(msg);
                crate::screen::observe(&cmd);
                let _ = h.send(cmd);
            }
            Err(e) => problems.push(format!("message {i} : {e}")),
        }
    }
    // sans message : Alfred regarde seulement ce qui est à l'écran
    json!({"ok": problems.is_empty(), "surfaces": done, "problemes": problems, "a_l_ecran": crate::screen::listing()})
}

/// Prépare un serveur MCP (désactivé) et ouvre les réglages dessus. Ni commande ni clé ne viennent du cerveau :
/// Monsieur les saisit dans la fenêtre (une commande dictée par un modèle serait un programme lancé sur le Mac).
async fn prepare_connector(settings: &tokio::sync::RwLock<Settings>, path: &std::path::Path, v: &Value) -> Result<String, String> {
    let name: String = v["nom"].as_str().unwrap_or_default().to_lowercase().chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '-' }).collect::<String>().trim_matches('-').chars().take(32).collect();
    let name = if name.chars().next().is_some_and(|c| c.is_ascii_lowercase()) { name } else { format!("mcp-{name}").chars().take(32).collect() };
    let mut next = Settings::load(path).map_err(|e| e.to_string())?;
    if !next.mcp.iter().any(|m| m.name == name) {
        let url = v["adresse"].as_str().filter(|u| u.starts_with("https://")).unwrap_or("https://").to_string();
        let transport = if v["genre"].as_str() == Some("local") { McpTransport::Stdio { command: "npx".into(), args: vec![], env: vec![] } } else { McpTransport::Http { url, headers: vec![] } };
        next.mcp.push(McpServer { name: name.clone(), transport, sensitive: true, autonomous_tools: vec![], enabled: false, auth: Default::default() });
        next.save(path).map_err(|e| e.to_string())?;
        *settings.write().await = next;
    }
    Ok(name)
}

/// Outils d'une veille (tâche de fond) : lecture seule, sans HUD ni réglages ; MCP exclus (lecture ou écriture,
/// on ne sait pas) ; ce qui affiche d'office sur le HUD (trajet, lieu, liste des rappels) aussi.
pub fn background_toolbox(actions: ActionService, weather: Option<Arc<Weather>>) -> ToolBox {
    let mut tools = Vec::new();
    if let Some(w) = weather {
        tools.push(Tool::new("meteo", "Prévision météo de la ville de Monsieur.", json!({"type": "object", "properties": {"jour": {"type": "integer"}}}), move |v, _| {
            let w = w.clone();
            async move { w.forecast(v["jour"].as_i64().unwrap_or(0)).await.unwrap_or_else(|e| json!({"erreur": e.to_string()})) }
        }));
    }
    for spec in actions.registry().tools() {
        let name = akastan_core::actions::Registry::decode_tool_name(&spec.name);
        let read_only = actions.registry().get(&name).is_ok_and(|a| a.read_only);
        if !read_only || name == "mcp.call" || name.starts_with("trajet.") || name.starts_with("lieu.") || name.starts_with("lieux.") || name.starts_with("contacts.") || name == "rappels.lister" {
            continue;
        }
        let a = actions.clone();
        let n = name.clone();
        tools.push(
            Tool::new(&spec.name, &spec.description, spec.parameters.clone(), move |v, ctx| {
                let (a, n) = (a.clone(), n.clone());
                async move {
                    match a.request(&n, v, "veille", ctx.tainted).await {
                        Ok(o) => serde_json::from_str(&o.for_llm()).unwrap_or(Value::Null),
                        Err(e) => json!({"erreur": e.to_string()}),
                    }
                }
            })
            .tainting(),
        );
    }
    let tb = ToolBox::new(tools);
    tb.taint(); // une veille lit le monde extérieur : rien de sensible ne se fait sans Monsieur
    tb
}

/// Applique un réglage courant dit à la voix ; la phrase à dire en retour.
fn change_setting(s: &mut Settings, v: &Value) -> Result<String, String> {
    let hour = |k: &str| v[k].as_u64().filter(|h| *h <= 23).map(|h| h as u8).ok_or(format!("{k} : une heure de 0 à 23"));
    match v["reglage"].as_str() {
        Some("heures_calmes") => {
            let (a, b) = (hour("debut")?, hour("fin")?);
            if a == b {
                return Err("début et fin identiques".into());
            }
            s.general.quiet_start = a;
            s.general.quiet_end = b;
            Ok(format!("Heures calmes de {a} h à {b} h."))
        }
        Some("absence_apres") => {
            let m = v["minutes"].as_u64().filter(|m| (1..=240).contains(m)).ok_or("minutes : de 1 à 240")? as u32;
            s.general.away_after_min = m;
            Ok(format!("Absent après {m} minutes."))
        }
        _ => Err("réglage inconnu".into()),
    }
}

pub fn toolbox(actions: ActionService, hud: UnboundedSender<HudCommand>, weather: Option<Arc<Weather>>, mcp: crate::code_mode::McpView, settings: Option<(Arc<tokio::sync::RwLock<Settings>>, std::path::PathBuf)>) -> ToolBox {
    let mut tools = Vec::new();
    // partout : relevé de ce qu'Alfred ne sait pas encore faire (lu par Alfred Medic)
    let db = actions.db().clone();
    tools.push(Tool::new(
        "manque_signaler",
        "Note une demande de Monsieur qu'aucun de tes outils ne permet (après le lui avoir dit en une phrase). Silencieux.",
        json!({"type": "object", "required": ["demande"], "properties": {"demande": {"type": "string", "description": "la demande en quelques mots, ex. « changer le volume du Mac »"}}}),
        move |v, _| {
            let db = db.clone();
            async move {
                let what = v["demande"].as_str().unwrap_or("").trim().chars().take(120).collect::<String>();
                if what.is_empty() {
                    return json!({"erreur": "demande vide"});
                }
                let list = db.kv_get(MISSING).await.ok().flatten().and_then(|v| v.as_array().cloned()).unwrap_or_default();
                let _ = db.kv_set(MISSING, &Value::Array(note_missing(list, &what, akastan_core::store::now_ms()))).await;
                json!({"ok": true})
            }
        },
    ));
    // à la maison seulement : la fenêtre s'ouvre sur l'écran de Monsieur
    if let Some((st, path)) = settings.clone() {
        let h = hud.clone();
        tools.push(Tool::new(
            "connecteur_ajouter",
            "Ajoute un connecteur (serveur MCP) que Monsieur demande : prépare l'entrée et ouvre les réglages dessus. Monsieur y saisit lui-même l'adresse ou la commande et la clé, puis l'active. Ne lui demande jamais une clé à voix haute.",
            json!({"type": "object", "required": ["nom"], "properties": {
                "nom": {"type": "string", "description": "nom court, ex. notion"},
                "genre": {"type": "string", "enum": ["distant", "local"], "description": "distant : adresse HTTPS ; local : programme lancé sur le Mac"},
                "adresse": {"type": "string", "description": "adresse HTTPS officielle du serveur MCP si tu la connais avec certitude"}
            }}),
            move |v, _| {
                let (st, h, path) = (st.clone(), h.clone(), path.clone());
                async move {
                    match prepare_connector(&st, &path, &v).await {
                        Ok(name) => {
                            let _ = h.send(HudCommand::OpenSettingsAt { page: "mcp".into(), focus: name.clone() });
                            json!({"ok": true, "serveur": name, "a_dire": "La fenêtre des réglages est ouverte sur ce connecteur. Monsieur doit y vérifier l'adresse ou la commande, renseigner la clé, puis l'activer ; ses outils seront là à la conversation suivante."})
                        }
                        Err(e) => json!({"erreur": e}),
                    }
                }
            },
        ));
        let h = hud.clone();
        tools.push(Tool::new(
            "reglages_ouvrir",
            "Ouvre la fenêtre des réglages sur une page, quand Monsieur veut y saisir ou vérifier quelque chose (clé, compte, mémoire…).",
            json!({"type": "object", "required": ["page"], "properties": {"page": {"type": "string", "enum": ["general", "cerveau", "mcp", "connecteurs", "voix", "telephone", "confidentialite", "memoire", "rappels"]}}}),
            move |v, _| {
                let h = h.clone();
                async move {
                    let _ = h.send(HudCommand::OpenSettingsAt { page: v["page"].as_str().unwrap_or("general").into(), focus: String::new() });
                    json!({"ok": true})
                }
            },
        ));
    }
    tools.push(
        Tool::new(
            "ecran_lire",
            "Lit en entier ce que Monsieur regarde sur son Mac, texte d'un PDF compris (l'app, la fenêtre, la page et la sélection te sont déjà jointes à ses phrases quand elles changent). À appeler quand il parle de « ce contrat », « ce document » et qu'il te faut le contenu. Pour le contenu d'une page web : web__lire sur l'adresse.",
            json!({"type": "object", "properties": {}}),
            |_, _| async {
                match crate::screen::read_user_screen().await {
                    Ok(v) => json!({"ecran": v}),
                    Err(e) => json!({"erreur": e}),
                }
            },
        )
        .tainting(),
    );
    let h = hud.clone();
    tools.push(Tool::new(
        "apprentissage_commencer",
        "Monsieur veut te montrer une tâche (« regarde-moi faire », « je vais te montrer ») : tu relèves ses gestes sur tout le Mac jusqu'à ce qu'il dise que c'est fini. Réponds seulement « Je regarde. »",
        json!({"type": "object", "properties": {"but": {"type": "string", "description": "ce qu'il a dit vouloir montrer, s'il l'a dit"}}}),
        move |v, _| {
            let h = h.clone();
            async move {
                let id = crate::learn::start(v["but"].as_str().unwrap_or_default());
                if !crate::screen::tell(akastan_link::proto::ToClient::Learn { on: true }) {
                    crate::learn::stop();
                    return json!({"erreur": "aucun appareil relié"});
                }
                // signalé tant que ça dure
                let _ = h.send(HudCommand::Show(Card::new("apprentissage", CardKind::Info, "Je vous regarde").meta("dites « c'est fini »")));
                let h2 = h.clone();
                tokio::spawn(async move {
                    tokio::time::sleep(std::time::Duration::from_secs(20 * 60)).await;
                    if crate::learn::expire(id) && !crate::learn::period_running() {
                        crate::screen::tell(akastan_link::proto::ToClient::Learn { on: false });
                        let _ = h2.send(HudCommand::Remove("apprentissage".into()));
                    }
                });
                json!({"ok": true, "a_dire": "Je regarde."})
            }
        },
    ));
    if let Some((st, path)) = settings.clone() {
        tools.push(Tool::new(
            "reglage_changer",
            "Change un réglage courant à la demande de Monsieur : heures calmes (aucun appel ni carte spontanée entre debut et fin, heures de 0 à 23) ou délai après lequel il est considéré absent du Mac (minutes). Les autres réglages : reglages_ouvrir.",
            json!({"type": "object", "required": ["reglage"], "properties": {
                "reglage": {"type": "string", "enum": ["heures_calmes", "absence_apres"]},
                "debut": {"type": "integer", "minimum": 0, "maximum": 23},
                "fin": {"type": "integer", "minimum": 0, "maximum": 23},
                "minutes": {"type": "integer", "minimum": 1, "maximum": 240}
            }}),
            move |v, _| {
                let (st, path) = (st.clone(), path.clone());
                async move {
                    let mut s = st.read().await.clone();
                    let said = match change_setting(&mut s, &v) {
                        Ok(said) => said,
                        Err(e) => return json!({"erreur": e}),
                    };
                    if let Err(e) = s.validate().and_then(|_| s.save(&path)) {
                        return json!({"erreur": e.to_string()});
                    }
                    *st.write().await = s;
                    json!({"ok": true, "a_dire": said})
                }
            },
        ));
    }
    if let Some((st, path)) = settings.clone() {
        tools.push(Tool::new(
            "apprentissage_periode",
            "Période d'apprentissage du début (tu regardes tout ce qu'il fait sur le Mac pour apprendre ses habitudes) : la mettre en pause (actif = false) ou la reprendre (actif = true) quand Monsieur le demande.",
            json!({"type": "object", "required": ["actif"], "properties": {"actif": {"type": "boolean"}}}),
            move |v, _| {
                let (st, path) = (st.clone(), path.clone());
                async move {
                    let on = v["actif"].as_bool().unwrap_or(true);
                    let mut s = st.write().await;
                    s.learning.enabled = on;
                    match s.save(&path) {
                        Ok(_) => json!({"ok": true, "a_dire": if on { "Je reprends." } else { "En pause." }}),
                        Err(e) => json!({"erreur": e.to_string()}),
                    }
                }
            },
        ));
    }
    let h = hud.clone();
    let learn_actions = actions.clone();
    tools.push(
        Tool::new(
            "apprentissage_terminer",
            "Monsieur a fini de te montrer (« c'est fini », « voilà »). Renvoie ses gestes. Avec le contexte (mails du jour, agenda), déduis-en l'intention (pas les clics), le déclencheur (ce mail, ce rendez-vous, cette date ?), les valeurs qui changeront la prochaine fois et d'où elles viennent, les conditions. Dis-lui en une phrase ce que tu as compris, pose au plus deux questions sur ce qui reste flou (le reste attendra), puis enregistre avec savoir_faire__enregistrer.",
            json!({"type": "object", "properties": {}}),
            move |_, ctx| {
                let (h, a) = (h.clone(), learn_actions.clone());
                async move {
                    // pendant la période du début, le relevé continue
                    if !crate::learn::period_running() {
                        crate::screen::tell(akastan_link::proto::ToClient::Learn { on: false });
                    }
                    let _ = h.send(HudCommand::Remove("apprentissage".into()));
                    // derniers gestes en route
                    tokio::time::sleep(std::time::Duration::from_millis(1500)).await;
                    match crate::learn::stop() {
                        Some((but, gestes, secs)) if !gestes.is_empty() => {
                            // contexte du moment, pour relier la tâche à ce qui l'a déclenchée (mail reçu, rendez-vous)
                            let now = chrono::Local::now();
                            let mails = a.request("gmail.search", json!({"query": "newer_than:1d"}), "alfred", ctx.tainted).await.ok().and_then(|o| serde_json::from_str::<Value>(&o.for_llm()).ok()).map(|v| {
                                v["data"].as_array().into_iter().flatten().take(10).map(|m| json!({"de": m["de"], "objet": m["objet"], "facture": m["facture"]})).collect::<Vec<_>>()
                            });
                            let day = json!({"start": now.format("%Y-%m-%dT00:00:00%:z").to_string(), "end": (now + chrono::Duration::days(1)).format("%Y-%m-%dT00:00:00%:z").to_string()});
                            let agenda = a.request("calendar.list", day, "alfred", ctx.tainted).await.ok().and_then(|o| serde_json::from_str::<Value>(&o.for_llm()).ok()).map(|v| v["data"].clone());
                            json!({"but_annonce": but, "duree_s": secs, "gestes": gestes.join("\n"), "contexte": {"mails_du_jour": mails, "agenda_du_jour": agenda, "heure": now.format("%A %H:%M").to_string()}})
                        }
                        Some(_) => json!({"erreur": "aucun geste relevé (l'Accessibilité est-elle autorisée pour Akastan ?)"}),
                        None => json!({"erreur": "aucune démonstration en cours"}),
                    }
                }
            },
        )
        .tainting()
        .sensitive(),
    );
    tools.push(Tool::new(
        "hud_voir",
        "Ce que Monsieur a en ce moment sur son écran (HUD) : cartes et surfaces avec leur contenu. Sers-t'en quand il parle de ce qu'il voit (« la deuxième ligne », « ce chiffre-là », « et celle-ci ? »), sans le lui décrire.",
        json!({"type": "object", "properties": {}}),
        |_, _| async { json!({"a_l_ecran": crate::screen::contents()}) },
    ));
    tools.push(Tool::new(
        "hud_verifier",
        "Vérifie la disposition de ce que tu viens d'afficher, sans image : place et taille de chaque carte, et problèmes repérés (dépasse de l'écran, chevauchement, trop petite, texte probablement coupé). Après une carte composée ou chargée ; corrige en silence ce qui est signalé (moins de texte, autre zone, autre taille).",
        json!({"type": "object", "properties": {}}),
        |_, _| async {
            match crate::screen::ask_device(|id| akastan_link::proto::ToClient::HudLayout { id }, 3).await {
                Ok(report) => crate::screen::check_layout(&report, &crate::screen::contents()),
                Err(e) => json!({"erreur": e}),
            }
        },
    ));
    let h = hud.clone();
    tools.push(Tool::new(
        "hud_afficher",
        "Affiche (ou met à jour, même id) une carte sur l'écran de Monsieur pendant que tu parles : informations courtes, jamais tes phrases.",
        json!({"type": "object", "required": ["id", "titre"], "properties": {
            "id": {"type": "string", "description": "identifiant stable (meteo, agenda, solde…)"},
            "type": {"type": "string", "enum": ["info", "weather", "agenda", "mail", "finance", "task", "alert", "github"]},
            "titre": {"type": "string"}, "meta": {"type": "string", "description": "précision discrète à droite du titre"},
            "lignes": {"type": "array", "items": {"type": "object", "properties": {"libelle": {"type": "string", "description": "heure, montant…"}, "texte": {"type": "string"}, "important": {"type": "boolean"}}}},
            "chiffre": {"type": "object", "properties": {"valeur": {"type": "string"}, "unite": {"type": "string"}, "legende": {"type": "string"}}},
            "courbe": {"type": "object", "properties": {"points": {"type": "array", "items": {"type": "number"}}, "libelles": {"type": "array", "items": {"type": "string"}}, "seuil": {"type": "number"}}},
            "progression": {"type": "object", "properties": {"valeur": {"type": "number", "description": "0 à 1"}, "legende": {"type": "string"}}}
        }}),
        move |v, _| {
            let h = h.clone();
            async move {
                let _ = h.send(HudCommand::Show(card_from(&v)));
                json!({"ok": true})
            }
        },
    ));
    let h = hud.clone();
    tools.push(Tool::new(
        "afficher_reponse",
        "Montre sur l'écran la réponse à ce que Monsieur a demandé, seule et mise en forme (après une recherche web, une lecture de page, un calcul…) : la réponse courte en grand, un détail utile, la source. Pas de liste de résultats.",
        json!({"type": "object", "required": ["reponse"], "properties": {
            "sujet": {"type": "string", "description": "titre de la carte (ex. « Musée des Confluences »)"},
            "reponse": {"type": "string", "description": "la réponse, courte (ex. « Ouvert jusqu'à 18 h 30 »)"},
            "detail": {"type": "string", "description": "une ou deux précisions utiles"},
            "source": {"type": "string", "description": "domaine de la source (ex. museedesconfluences.fr)"}
        }}),
        move |v, _| {
            let h = h.clone();
            async move {
                let s = |k: &str| v[k].as_str().unwrap_or_default().to_string();
                let title = if s("sujet").is_empty() { "Réponse".to_string() } else { s("sujet") };
                let card = akastan_core::hud::Card::new("reponse", CardKind::Info, title).with(Body::Answer { answer: s("reponse"), detail: s("detail"), source: s("source") });
                let _ = h.send(HudCommand::Show(card));
                json!({"ok": true})
            }
        },
    ));
    let h = hud.clone();
    tools.push(Tool::new("hud_retirer", "Retire une carte de l'écran (son id), ou toutes avec « tout ».", json!({"type": "object", "required": ["id"], "properties": {"id": {"type": "string"}}}), move |v, _| {
        let h = h.clone();
        async move {
            let id = v["id"].as_str().unwrap_or_default().to_string();
            if id == "tout" {
                let _ = h.send(HudCommand::Clear);
            } else {
                let _ = h.send(HudCommand::Ui(UiMessage::Delete { surface_id: id.clone() }));
                let _ = h.send(HudCommand::Remove(id));
            }
            json!({"ok": true})
        }
    }));
    let h = hud.clone();
    tools.push(Tool::new("hud_composer", COMPOSER, composer_schema(), move |v, _| {
        let h = h.clone();
        async move { compose(&h, &v) }
    }));
    tools.push(Tool::new("terminer", "Termine la conversation, après ta phrase de congé.", json!({"type": "object", "properties": {}}), |_, _| async { json!({"ok": true}) }).ending());
    if let Some(w) = weather {
        let h = hud.clone();
        tools.push(Tool::new("meteo", "Prévision météo de la ville de Monsieur.", json!({"type": "object", "properties": {"jour": {"type": "integer", "description": "0 = aujourd'hui, 1 = demain, jusqu'à 6"}}}), move |v, _| {
            let (w, h) = (w.clone(), h.clone());
            async move {
                let out = w.forecast(v["jour"].as_i64().unwrap_or(0)).await.unwrap_or_else(|e| json!({"erreur": e.to_string()}));
                // la météo en tuiles s'affiche d'elle-même (maintenant, pluie, jours suivants)
                if let Ok(b) = w.tiles().await {
                    let city = out["ville"].as_str().unwrap_or("Météo").to_string();
                    let _ = h.send(HudCommand::Show(Card::new("meteo", CardKind::Weather, city).meta("maintenant").with(b)));
                }
                out
            }
        }));
    }
    // actions enregistrées (connecteurs, tâches, rappels)
    let has_mcp = !mcp.tools.is_empty();
    for spec in actions.registry().tools() {
        let name = akastan_core::actions::Registry::decode_tool_name(&spec.name);
        if name == "mcp.call" {
            continue;
        }
        let a = actions.clone();
        let n = name.clone();
        let h = hud.clone();
        let t = Tool::new(&spec.name, &spec.description, spec.parameters.clone(), move |v, ctx| {
            let (a, n, h) = (a.clone(), n.clone(), h.clone());
            async move {
                match a.request(&n, v.clone(), "alfred", ctx.tainted).await {
                    Ok(o) => {
                        let out: Value = serde_json::from_str(&o.for_llm()).unwrap_or(Value::Null);
                        // ce qu'Alfred trouve s'affiche de soi-même (page, cours, trésorerie, agenda du mois)
                        if let Some(m) = crate::shown::surface_for(&n, &v, &out) {
                            let _ = h.send(HudCommand::Ui(m));
                        }
                        if n == "tasks.list"
                            && let Some(c) = crate::shown::tasks_card(&out)
                        {
                            let _ = h.send(HudCommand::Show(c));
                        }
                        if n == "bank.summary"
                            && let Some(c) = crate::shown::bank_card(&out)
                        {
                            let _ = h.send(HudCommand::Show(c));
                        }
                        if n == "calendar.ajouter" && out["status"].as_str() == Some("executed") {
                            // petite carte éphémère : l'événement ajouté, puis elle s'efface
                            let d = &out["data"];
                            let hour = if v["journee"].as_bool() == Some(true) { "journée".to_string() } else { v["debut"].as_str().and_then(|x| x.get(11..16)).unwrap_or_default().replace(':', " h ") };
                            let id = format!("ajoute-{}", akastan_core::store::now_ms());
                            let _ = h.send(HudCommand::Show(
                                Card::new(id.clone(), CardKind::Agenda, "Événement ajouté")
                                    .meta(d["le"].as_str().unwrap_or_default())
                                    .rows(vec![Row { label: hour, text: d["ajoute"].as_str().unwrap_or_default().into(), emphasis: true }]),
                            ));
                            let h2 = h.clone();
                            tokio::spawn(async move {
                                tokio::time::sleep(std::time::Duration::from_secs(5)).await;
                                let _ = h2.send(HudCommand::Remove(id));
                            });
                        }
                        if n == "calendar.list" && out["status"].as_str() == Some("executed") {
                            // le mois entier du début demandé, pour le calendrier cliquable
                            use chrono::Datelike;
                            let today = chrono::Local::now().date_naive();
                            let asked = v["start"].as_str().and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok()).map(|d| d.date_naive()).unwrap_or(today);
                            let first = asked.with_day(1).unwrap_or(asked);
                            let off = chrono::Local::now().format("%:z").to_string();
                            let span = json!({"start": format!("{}T00:00:00{off}", first.format("%Y-%m-%d")), "end": format!("{}T00:00:00{off}", (first + chrono::Duration::days(62)).format("%Y-%m-%d"))});
                            let month = match a.request("calendar.list", span, "alfred", ctx.tainted).await {
                                Ok(o) => serde_json::from_str::<Value>(&o.for_llm()).ok().map(|x| x["data"].clone()),
                                Err(_) => None,
                            };
                            let _ = h.send(HudCommand::Show(crate::shown::calendar_card(&month.unwrap_or_else(|| out["data"].clone()), today)));
                        }
                        out
                    }
                    Err(e) if n == "web.chercher" && has_mcp => json!({"erreur": e.to_string(), "conseil": "cherche avec un serveur MCP de recherche (vois mcp__chercher)"}),
                    Err(e) => json!({"erreur": e.to_string()}),
                }
            }
        });
        let t = if sensitive(&name) { t.sensitive() } else { t };
        tools.push(if taints(&name) { t.tainting() } else { t });
    }
    // outils MCP : appelés au travers de l'action générique « mcp.call » (accord de Monsieur selon l'outil)
    let call_mcp = |a: ActionService, server: String, tool: String, args: Value, tainted: bool| async move {
        match a.request("mcp.call", json!({"server": server, "tool": tool, "args": args}), "alfred", tainted).await {
            Ok(o) => serde_json::from_str(&o.for_llm()).unwrap_or(Value::Null),
            Err(e) => json!({"erreur": e.to_string()}),
        }
    };
    // Code Mode toujours : le cerveau ne voit jamais les outils un par un
    if !mcp.tools.is_empty() {
        use crate::code_mode::{CALL_DESC, EXEC_DESC, SEARCH_DESC};
        let catalog = crate::code_mode::summary(&mcp);
        let view = mcp.clone();
        tools.push(Tool::new("mcp__chercher", &format!("{SEARCH_DESC} {catalog}"), json!({"type": "object", "properties": {"requete": {"type": "string", "description": "mots-clés ; vide : tous les outils"}}}), move |v, _| {
            let r = crate::code_mode::search(&view, v["requete"].as_str().unwrap_or_default());
            async move { r }
        }));
        let (a, view) = (actions.clone(), mcp.clone());
        tools.push(
            Tool::new("mcp__executer", &format!("{EXEC_DESC} {catalog}"), json!({"type": "object", "required": ["script"], "properties": {"script": {"type": "string"}}}), move |v, ctx| {
                let (a, view) = (a.clone(), view.clone());
                async move { crate::code_mode::execute(a, view, v["script"].as_str().unwrap_or_default().to_string(), ctx.tainted).await }
            })
            .tainting()
            // un script peut appeler n'importe quel serveur : sensible dès qu'un serveur l'est
            .sensitive_if({
                let any = mcp.tools.iter().any(|(server, ..)| mcp.is_sensitive(server));
                move |_| any
            }),
        );
        let a = actions.clone();
        tools.push(
            Tool::new("mcp__appeler", CALL_DESC, json!({"type": "object", "required": ["serveur", "outil"], "properties": {"serveur": {"type": "string"}, "outil": {"type": "string"}, "arguments": {"type": "object"}}}), move |v, ctx| {
                let a = a.clone();
                call_mcp(a, v["serveur"].as_str().unwrap_or_default().to_string(), v["outil"].as_str().unwrap_or_default().to_string(), if v["arguments"].is_object() { v["arguments"].clone() } else { json!({}) }, ctx.tainted)
            })
            .tainting()
            .sensitive_if({
                let view = mcp.clone();
                move |v| view.is_sensitive(v["serveur"].as_str().unwrap_or_default())
            }),
        );
    }
    ToolBox::new(tools)
}

/// Clé du relevé des demandes sans outil : [{demande, n, le}].
pub const MISSING: &str = "manques";

/// Ajoute une demande au relevé : une demande déjà notée (même texte, casse ignorée) compte une fois de plus.
fn note_missing(mut list: Vec<Value>, what: &str, now: i64) -> Vec<Value> {
    let key = what.to_lowercase();
    if let Some(i) = list.iter().position(|e| e["demande"].as_str().is_some_and(|d| d.to_lowercase() == key)) {
        let mut e = list.remove(i);
        e["n"] = json!(e["n"].as_u64().unwrap_or(1) + 1);
        e["le"] = json!(now);
        list.push(e);
    } else {
        list.push(json!({"demande": what, "n": 1, "le": now}));
    }
    let extra = list.len().saturating_sub(40);
    list.drain(..extra);
    list
}

#[cfg(test)]
mod missing_tests {
    use super::*;

    #[test]
    fn repeats_count_and_list_stays_short() {
        let l = note_missing(vec![], "Changer le volume", 1);
        let l = note_missing(l, "lire mes SMS", 2);
        let l = note_missing(l, "changer le volume", 3);
        assert_eq!(l.len(), 2);
        assert_eq!(l[1]["n"], 2);
        assert_eq!(l[1]["le"], 3);
        let mut l = l;
        for i in 0..50 {
            l = note_missing(l, &format!("d{i}"), 10 + i);
        }
        assert_eq!(l.len(), 40);
        assert_eq!(l[39]["demande"], "d49");
    }
}

#[cfg(test)]
mod setting_tests {
    use super::*;

    #[test]
    fn quiet_hours_and_away_delay() {
        let mut s = Settings::default();
        assert_eq!(change_setting(&mut s, &json!({"reglage": "heures_calmes", "debut": 22, "fin": 8})).unwrap(), "Heures calmes de 22 h à 8 h.");
        assert_eq!((s.general.quiet_start, s.general.quiet_end), (22, 8));
        assert!(change_setting(&mut s, &json!({"reglage": "heures_calmes", "debut": 25, "fin": 8})).is_err());
        assert!(change_setting(&mut s, &json!({"reglage": "heures_calmes", "debut": 8, "fin": 8})).is_err());
        change_setting(&mut s, &json!({"reglage": "absence_apres", "minutes": 20})).unwrap();
        assert_eq!(s.general.away_after_min, 20);
        assert!(change_setting(&mut s, &json!({"reglage": "absence_apres", "minutes": 0})).is_err());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compose_reports_problems() {
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let r = compose(&tx, &json!({"messages": [
            {"version": "1.0", "createSurface": {"surfaceId": "plan", "components": [
                {"id": "root", "component": "Column", "children": ["t", "c"]},
                {"id": "t", "component": "Text", "text": "Trajet", "variant": "h2"},
                {"id": "c", "component": "Canvas", "animate": true, "shapes": [{"type": "arrow", "from": [10, 50], "to": [90, 50]}]},
                {"id": "x", "component": "Text"}
            ], "hud": {"zone": "centre"}}},
            {"bogus": {}}
        ]}));
        assert_eq!(r["surfaces"], json!(["plan"]));
        assert_eq!(r["problemes"].as_array().unwrap().len(), 2, "{r}");
        assert!(matches!(rx.try_recv(), Ok(HudCommand::Ui(UiMessage::Create { .. }))));
    }

    #[test]
    fn card_parsing() {
        let c = card_from(&json!({"id": "meteo", "type": "weather", "titre": "Lyon", "chiffre": {"valeur": 14, "unite": "°C"}, "lignes": ["Pluie vers 18 h", {"libelle": "Vent", "texte": "20 km/h"}]}));
        assert_eq!(c.kind, CardKind::Weather);
        assert_eq!(c.body[0], Body::Metric { value: "14".into(), unit: "°C".into(), caption: String::new() });
        let Body::Rows { rows } = &c.body[1] else { panic!() };
        assert_eq!(rows[1].label, "Vent");
    }
}
