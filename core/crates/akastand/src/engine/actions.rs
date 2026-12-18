//! Catalogue des actions d'Alfred (rappels, tâches, veilles, alarmes, itinéraires, MCP) et cartes du HUD qui
//! vont avec.

use super::*;

/// Échéance d'un rappel : `minutes` (≥ 1), ou `quand` (ISO 8601, ou HH:MM pour la prochaine occurrence).
fn when(p: &Value, tz: chrono_tz::Tz) -> akastan_core::error::Result<chrono::DateTime<Utc>> {
    if let Some(m) = p["minutes"].as_i64() {
        return Ok(Utc::now() + chrono::Duration::minutes(m.clamp(1, 60 * 24 * 90)));
    }
    let q = p["quand"].as_str().unwrap_or_default().trim();
    if let Ok(d) = chrono::DateTime::parse_from_rfc3339(q) {
        let d = d.with_timezone(&Utc);
        if d <= Utc::now() {
            return Err(akastan_core::error::Error::InvalidParams("cette heure est déjà passée".into()));
        }
        return Ok(d);
    }
    if let Ok(naive) = chrono::NaiveDateTime::parse_from_str(q, "%Y-%m-%dT%H:%M:%S").or_else(|_| chrono::NaiveDateTime::parse_from_str(q, "%Y-%m-%dT%H:%M"))
        && let Some(d) = chrono::TimeZone::from_local_datetime(&tz, &naive).earliest() {
            return Ok(d.with_timezone(&Utc));
        }
    if q.contains(':') && q.len() <= 5 {
        return next_daily(q, tz, Utc::now());
    }
    Err(akastan_core::error::Error::InvalidParams("indiquez minutes, ou quand (2026-11-28T09:00:00+01:00 ou 09:00)".into()))
}

/// Clé de la persistance apprise des cartes du HUD (voir `akastan_core::linger`).
pub const LINGER_KEY: &str = "persistance_cartes";

/// Persistance apprise des cartes, pour un HUD qui se connecte.
pub async fn linger(db: &Db) -> akastan_core::linger::Linger {
    db.kv_get(LINGER_KEY).await.ok().flatten().and_then(|v| serde_json::from_value(v).ok()).unwrap_or_default()
}

/// Carte « Rappels et alarmes » du HUD (les 5 prochains), ou son retrait s'il n'y en a plus.
pub(super) async fn push_reminders_card(r: &Reminders, hud: &mpsc::UnboundedSender<HudCommand>, tz: chrono_tz::Tz) {
    let _ = hud.send(match reminders_card(r, tz).await {
        Some(c) => HudCommand::Show(c),
        None => HudCommand::Remove("rappels".into()),
    });
}

/// Carte des rappels à jour (après une modification depuis les réglages).
pub async fn refresh_reminders_card(e: &Engine) {
    push_reminders_card(&e.reminders, &e.hud, e.settings.read().await.tz()).await;
}

/// Alarmes et rappels montrés sur la carte : tous (`None`), ou seulement ceux que Monsieur a demandés (identifiants).
static SHOWN: std::sync::Mutex<Option<Vec<String>>> = std::sync::Mutex::new(None);

/// Ne montrer que ces alarmes ou rappels (identifiants courts ou complets) ; `None` : tous.
pub fn show_only(ids: Option<Vec<String>>) {
    *SHOWN.lock().unwrap() = ids;
}

/// Une demande de Monsieur (« celle de 7 h », « le garage », un identifiant) désigne-t-elle ce rappel ?
fn designates(x: &akastan_core::scheduler::Reminder, q: &str, tz: chrono_tz::Tz) -> bool {
    let q = akastan_voice::text::normalize(q);
    if q.is_empty() {
        return false;
    }
    if x.id.starts_with(q.as_str()) {
        return true;
    }
    let text = akastan_voice::text::normalize(x.payload["texte"].as_str().unwrap_or_default());
    if q.split(' ').filter(|w| w.chars().count() >= 3 && !w.chars().all(|c| c.is_ascii_digit())).any(|w| text.contains(w)) {
        return true;
    }
    // une heure : « 7 h », « 07:00 », « 7 h 30 »
    let nums: Vec<u32> = q.split(|c: char| !c.is_ascii_digit()).filter_map(|n| n.parse().ok()).collect();
    let local = x.due_at.with_timezone(&tz);
    use chrono::Timelike;
    match nums.as_slice() {
        [h] => local.hour() == *h,
        [h, m, ..] => local.hour() == *h && local.minute() == *m,
        _ => false,
    }
}

/// Ceux que la demande désigne (identifiants courts), parmi les rappels et alarmes à venir.
pub async fn designated(r: &Reminders, q: &str, tz: chrono_tz::Tz) -> Vec<String> {
    r.upcoming(&["rappel", "alarme"]).await.unwrap_or_default().iter().filter(|x| designates(x, q, tz)).map(|x| x.id[..8].to_string()).collect()
}

pub async fn reminders_card(r: &Reminders, tz: chrono_tz::Tz) -> Option<Card> {
    use akastan_core::hud::AlarmItem;
    let all = r.upcoming(&["rappel", "alarme"]).await.ok()?;
    let only = SHOWN.lock().unwrap().clone();
    let list: Vec<_> = all.iter().filter(|x| only.as_ref().is_none_or(|ids| ids.iter().any(|i| x.id.starts_with(i.as_str())))).collect();
    if list.is_empty() {
        return None;
    }
    const JOURS: [&str; 7] = ["lun.", "mar.", "mer.", "jeu.", "ven.", "sam.", "dim."];
    const MOIS: [&str; 12] = ["janv.", "févr.", "mars", "avr.", "mai", "juin", "juil.", "août", "sept.", "oct.", "nov.", "déc."];
    let today = Utc::now().with_timezone(&tz).date_naive();
    let items: Vec<AlarmItem> = list
        .iter()
        .take(akastan_core::hud::MAX_ROWS)
        .map(|x| {
            use chrono::Datelike;
            let local = x.due_at.with_timezone(&tz);
            let day = local.date_naive();
            let daily = x.payload["tous_les_jours"].as_bool() == Some(true);
            let when = if daily || day == today {
                String::new()
            } else if day == today.succ_opt().unwrap_or(today) {
                "demain".into()
            } else {
                format!("{} {} {}", JOURS[day.weekday().num_days_from_monday() as usize], day.day(), MOIS[day.month0() as usize])
            };
            AlarmItem {
                id: x.id[..8].to_string(),
                alarm: x.kind == "alarme",
                time: local.format("%H:%M").to_string(),
                when,
                label: x.payload["texte"].as_str().unwrap_or_default().to_string(),
                daily,
                active: x.payload["actif"].as_bool() != Some(false),
            }
        })
        .collect();
    let n = all.len();
    let meta = if only.is_some() && list.len() < n { format!("{} sur {n}", list.len()) } else { n.to_string() };
    Some(Card::new("rappels", CardKind::Task, if items.iter().all(|i| i.alarm) { "Réveil" } else { "Alarmes et rappels" }).meta(meta).with(akastan_core::hud::Body::Alarms { items }))
}

/// Surface « trajet » : la carte réelle, le tracé, le départ et l'arrivée, durée et distance.
pub fn route_surface(r: &akastan_connectors::route::Route) -> Option<akastan_core::ui::UiMessage> {
    use akastan_connectors::route::duration_fr;
    let km = r.meters / 1000.0;
    let dist = if km >= 10.0 { format!("{km:.0} km") } else { format!("{km:.1} km").replace('.', ",") };
    let msg = json!({"version": "1.0", "createSurface": {"surfaceId": "trajet", "hud": {"zone": "centre", "largeur": 640, "importance": "important"},
        "dataModel": {"trace": r.path},
        "components": [
            {"id": "root", "component": "Column", "children": ["entete", "carte", "pied"]},
            {"id": "entete", "component": "Row", "justify": "spaceBetween", "children": ["titre", "duree"]},
            {"id": "titre", "component": "Text", "text": format!("Trajet {}", r.mode.label()), "variant": "label"},
            {"id": "duree", "component": "Badge", "text": format!("{} · {dist}", duration_fr(r.seconds)), "tone": "accent"},
            {"id": "carte", "component": "Map", "height": 340, "route": {"@path": "/trace"}, "markers": [
                {"at": r.from.at, "label": r.from.name.split(", ").next().unwrap_or_default(), "color": "accent"},
                {"at": r.to.at, "label": r.to.name.split(", ").next().unwrap_or_default(), "color": "green"}
            ]},
            {"id": "pied", "component": "Text", "text": format!("{} → {}", r.from.name, r.to.name), "variant": "caption"}
        ]}});
    let mut msg = msg;
    // transports en commun : les étapes sous la carte (heure, ligne à sa couleur, de → à)
    if !r.steps.is_empty() {
        let comps = msg["createSurface"]["components"].as_array_mut()?;
        let mut kids = Vec::new();
        for (i, st) in r.steps.iter().take(10).enumerate() {
            let id = format!("e{i}");
            let tone = if st.line == "à pied" { "muted" } else { "accent" };
            comps.push(json!({"id": id, "component": "Row", "align": "start", "children": [format!("{id}h"), format!("{id}l"), format!("{id}t")]}));
            comps.push(json!({"id": format!("{id}h"), "component": "Text", "text": st.depart, "variant": "mono"}));
            comps.push(json!({"id": format!("{id}l"), "component": "Badge", "text": st.line, "tone": tone}));
            let dir = if st.direction.is_empty() { String::new() } else { format!(" (direction {})", st.direction) };
            comps.push(json!({"id": format!("{id}t"), "component": "Text", "text": format!("{} → {}{dir} · {} min", st.from, st.to, st.minutes), "variant": "caption"}));
            kids.push(json!(id));
        }
        comps.push(json!({"id": "etapes", "component": "Column", "children": kids}));
        comps[0]["children"] = json!(["entete", "carte", "etapes", "pied"]);
    }
    akastan_core::ui::UiMessage::from_a2ui(&msg).ok()
}

pub(super) fn around_action(router: Arc<akastan_connectors::route::Router>, settings: Arc<RwLock<Settings>>, hud: mpsc::UnboundedSender<HudCommand>) -> ActionSpec {
    let cats = akastan_connectors::route::CATEGORIES.iter().map(|c| c.0).collect::<Vec<_>>();
    ActionSpec::new(
        "lieux.autour",
        "Trouver des lieux d'une catégorie près de Monsieur ou d'une adresse (OpenStreetMap) : « une pharmacie près de chez moi », « des restaurants autour de Bellecour ». Les montre sur une vraie carte avec la liste ; renvoie nom, distance, adresse, horaires, téléphone.",
        json!({"type": "object", "required": ["categorie"], "properties": {
            "categorie": {"type": "string", "enum": cats},
            "pres_de": {"type": "string", "description": "adresse ou lieu avec la ville ; sans : chez Monsieur"},
            "rayon_m": {"type": "integer", "description": "100 à 5000 (défaut 800)"}
        }}),
        move |p: Value| {
            let (router, settings, hud) = (router.clone(), settings.clone(), hud.clone());
            async move {
                let home = {
                    let s = settings.read().await;
                    if s.general.home_address.trim().is_empty() { s.general.home_city.clone() } else { s.general.home_address.clone() }
                };
                let near = p["pres_de"].as_str().filter(|d| !d.trim().is_empty()).map(String::from).unwrap_or(home);
                if near.trim().is_empty() {
                    return Err(akastan_core::error::Error::InvalidParams("près de quoi ? (adresse de Monsieur inconnue : Réglages > Vous)".into()));
                }
                let bad = |e: akastan_connectors::Error| akastan_core::error::Error::InvalidParams(e.to_string());
                let center = router.geocode(&near).await.map_err(bad)?;
                let cat = p["categorie"].as_str().unwrap_or_default();
                let list = router.around(center.at, cat, p["rayon_m"].as_u64().unwrap_or(800) as u32).await.map_err(bad)?;
                let mut markers = vec![json!({"at": center.at, "color": "accent"})];
                markers.extend(list.iter().enumerate().map(|(i, x)| json!({"at": x.at, "label": format!("{}", i + 1), "color": "green"})));
                let mut comps = vec![
                    json!({"id": "t", "component": "Text", "text": format!("{} · {}", cat.replace('_', " "), center.name.split(", ").next().unwrap_or_default()), "variant": "label"}),
                    json!({"id": "m", "component": "Map", "height": 300, "markers": markers}),
                ];
                let mut kids = vec![json!("t"), json!("m")];
                for (i, x) in list.iter().take(8).enumerate() {
                    let id = format!("p{i}");
                    let dist = if x.distance_m >= 1000 { format!("{:.1} km", x.distance_m as f64 / 1000.0).replace('.', ",") } else { format!("{} m", x.distance_m) };
                    let sub = [x.adresse.clone(), x.horaires.clone()].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" · ");
                    comps.push(json!({"id": id, "component": "Row", "justify": "spaceBetween", "children": [format!("{id}n"), format!("{id}d")]}));
                    comps.push(json!({"id": format!("{id}n"), "component": "Column", "children": [format!("{id}a"), format!("{id}b")]}));
                    comps.push(json!({"id": format!("{id}a"), "component": "Text", "text": format!("{}. {}", i + 1, x.nom)}));
                    comps.push(json!({"id": format!("{id}b"), "component": "Text", "text": sub, "variant": "caption"}));
                    comps.push(json!({"id": format!("{id}d"), "component": "Badge", "text": dist, "tone": "muted"}));
                    kids.push(json!(id));
                }
                comps.insert(0, json!({"id": "root", "component": "Column", "children": kids}));
                let msg = json!({"version": "1.0", "createSurface": {"surfaceId": "autour", "hud": {"zone": "centre", "largeur": 560}, "components": comps}});
                if let Ok(m) = akastan_core::ui::UiMessage::from_a2ui(&msg) {
                    let _ = hud.send(HudCommand::Ui(m));
                }
                Ok(json!({"autour_de": center.name, "lieux": list, "affiche": "carte et liste au centre du HUD (surface « autour »)"}))
            }
        },
    )
    .read_only()
}

pub(super) fn place_action(router: Arc<akastan_connectors::route::Router>, hud: mpsc::UnboundedSender<HudCommand>) -> ActionSpec {
    ActionSpec::new(
        "lieu.afficher",
        "Montre un lieu (adresse, monument, commerce, ville) sur une vraie carte au centre du HUD. Renvoie son adresse complète.",
        json!({"type": "object", "required": ["lieu"], "properties": {"lieu": {"type": "string", "description": "avec la ville"}, "zoom": {"type": "integer", "description": "15 rue, 12 ville, 6 région"}}}),
        move |p: Value| {
            let (router, hud) = (router.clone(), hud.clone());
            async move {
                let place = router.geocode(p["lieu"].as_str().unwrap_or_default()).await.map_err(|e| akastan_core::error::Error::InvalidParams(e.to_string()))?;
                let zoom = p["zoom"].as_u64().unwrap_or(15).clamp(3, 18);
                let msg = json!({"version": "1.0", "createSurface": {"surfaceId": "lieu", "hud": {"zone": "centre", "largeur": 600},
                    "components": [
                        {"id": "root", "component": "Column", "children": ["t", "m", "a"]},
                        {"id": "t", "component": "Text", "text": place.name.split(", ").next().unwrap_or_default(), "variant": "h3"},
                        {"id": "m", "component": "Map", "center": place.at, "zoom": zoom, "height": 320, "markers": [{"at": place.at, "color": "accent"}]},
                        {"id": "a", "component": "Text", "text": place.name, "variant": "caption"}
                    ]}});
                if let Ok(m) = akastan_core::ui::UiMessage::from_a2ui(&msg) {
                    let _ = hud.send(HudCommand::Ui(m));
                }
                Ok(json!({"ok": true, "adresse": place.name, "affiche": "carte au centre du HUD (surface « lieu »)"}))
            }
        },
    )
    .read_only()
}

pub(super) fn route_action(router: Arc<akastan_connectors::route::Router>, settings: Arc<RwLock<Settings>>, hud: mpsc::UnboundedSender<HudCommand>) -> ActionSpec {
    ActionSpec::new(
        "trajet.afficher",
        "Calcule un trajet (voiture, vélo, à pied, ou transports en commun : métro, tram, bus, train, départ maintenant) et l'affiche sur le HUD avec une vraie carte. Sans départ : de chez Monsieur. Renvoie durée et distance à annoncer.",
        json!({"type": "object", "required": ["arrivee"], "properties": {
            "arrivee": {"type": "string", "description": "adresse ou lieu, avec la ville"},
            "depart": {"type": "string", "description": "facultatif"},
            "mode": {"type": "string", "enum": ["voiture", "velo", "pied", "transports"]}
        }}),
        move |p: Value| {
            let (router, settings, hud) = (router.clone(), settings.clone(), hud.clone());
            async move {
                let home = {
                    let s = settings.read().await;
                    if s.general.home_address.trim().is_empty() { s.general.home_city.clone() } else { s.general.home_address.clone() }
                };
                let from = p["depart"].as_str().filter(|d| !d.trim().is_empty()).map(String::from).unwrap_or(home);
                if from.trim().is_empty() {
                    return Err(akastan_core::error::Error::InvalidParams("point de départ inconnu : demandez-le à Monsieur, ou il peut renseigner son adresse dans Réglages > Vous".into()));
                }
                let mode = akastan_connectors::route::Mode::parse(p["mode"].as_str().unwrap_or("voiture"));
                let r = router.route(&from, p["arrivee"].as_str().unwrap_or_default(), mode).await.map_err(|e| akastan_core::error::Error::InvalidParams(e.to_string()))?;
                if let Some(m) = route_surface(&r) {
                    let _ = hud.send(HudCommand::Ui(m));
                }
                Ok(json!({"ok": true, "duree": akastan_connectors::route::duration_fr(r.seconds), "distance_km": (r.meters / 100.0).round() / 10.0, "depart": r.from.name, "arrivee": r.to.name, "mode": r.mode.label(), "affiche": "carte au centre du HUD (surface « trajet »)"}))
            }
        },
    )
    .read_only()
}

pub(super) fn tasks_actions(db: &Db, reminders: &Reminders, settings: &Arc<RwLock<Settings>>, hud: &mpsc::UnboundedSender<HudCommand>, alarms: &Arc<crate::alarms::Alarms>) -> Vec<ActionSpec> {
    let (d1, d2, d3, r) = (db.clone(), db.clone(), db.clone(), reminders.clone());
    let (al1, al2, al3) = (alarms.clone(), alarms.clone(), alarms.clone());
    let (r2, r3, r4) = (reminders.clone(), reminders.clone(), reminders.clone());
    let (st1, st2, st3, st4) = (settings.clone(), settings.clone(), settings.clone(), settings.clone());
    let (r3b, st3b) = (reminders.clone(), settings.clone());
    let (hud1, hud2, hud3, hud4) = (hud.clone(), hud.clone(), hud.clone(), hud.clone());
    vec![
        ActionSpec::new("tasks.add", "Ajouter une tâche à la liste de Monsieur.", json!({"type": "object", "required": ["titre"], "properties": {"titre": {"type": "string"}, "echeance": {"type": "string", "description": "ISO 8601, facultatif"}}}), move |p: Value| {
            let db = d1.clone();
            async move {
                let title: String = p["titre"].as_str().unwrap_or_default().chars().take(200).collect();
                let due = p["echeance"].as_str().and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok()).map(|d| d.timestamp_millis());
                let id = new_id();
                let i = id.clone();
                db.call(move |c| Ok(c.execute("INSERT INTO tasks (id, title, due, done, created_at) VALUES (?1,?2,?3,0,?4)", params![i, title, due, now_ms()])?)).await?;
                Ok(json!({"ok": true, "id": id}))
            }
        })
        .autonomous()
        .taint_safe(),
        ActionSpec::new("tasks.list", "Tâches en cours de Monsieur.", json!({"type": "object", "properties": {}}), move |_| {
            let db = d2.clone();
            async move {
                let rows = db.call(|c| {
                    let mut st = c.prepare("SELECT id, title, due FROM tasks WHERE done = 0 ORDER BY COALESCE(due, created_at) LIMIT 30")?;
                    let r = st.query_map([], |r| Ok(json!({"id": r.get::<_, String>(0)?, "titre": r.get::<_, String>(1)?, "echeance": r.get::<_, Option<i64>>(2)?.map(|ms| akastan_core::store::from_ms(ms).to_rfc3339())})))?.collect::<std::result::Result<Vec<_>, _>>()?;
                    Ok(r)
                }).await?;
                Ok(json!(rows))
            }
        })
        .read_only(),
        ActionSpec::new("tasks.done", "Marquer une tâche comme faite.", json!({"type": "object", "required": ["id"], "properties": {"id": {"type": "string"}}}), move |p: Value| {
            let db = d3.clone();
            async move {
                let id = p["id"].as_str().unwrap_or_default().to_string();
                let n = db.call(move |c| Ok(c.execute("UPDATE tasks SET done = 1 WHERE id = ?1", params![id])?)).await?;
                Ok(json!({"ok": n == 1}))
            }
        })
        .autonomous()
        .taint_safe(),
        ActionSpec::new(
            "rappel.ajouter",
            "Programmer un rappel : dans N minutes, ou à une date et heure précises (ISO 8601 avec fuseau, ou HH:MM pour la prochaine occurrence).",
            json!({"type": "object", "required": ["texte"], "properties": {"texte": {"type": "string"}, "minutes": {"type": "integer"}, "quand": {"type": "string", "description": "2026-11-28T09:00:00+01:00, ou 09:00"}}}),
            move |p: Value| {
                let (r, st, hud, al) = (r.clone(), st1.clone(), hud1.clone(), al1.clone());
                async move {
                    let tz = st.read().await.tz();
                    let due = when(&p, tz)?;
                    let text: String = p["texte"].as_str().unwrap_or_default().chars().take(300).collect();
                    let id = r.add("rappel", "rappel", due, json!({"texte": text})).await?;
                    al.changed.notify_one();
                    al.mirror(&id, &text, due).await;
                    show_only(Some(vec![id[..8].to_string()]));
                    push_reminders_card(&r, &hud, tz).await;
                    Ok(json!({"ok": true, "id": &id[..8], "le": due.with_timezone(&tz).format("%d/%m %H:%M").to_string()}))
                }
            },
        )
        .autonomous()
        .taint_safe(),
        ActionSpec::new(
            "alarme.ajouter",
            "Mettre une alarme à une heure (HH:MM, prochaine occurrence), une seule fois ou tous les jours. Elle sonne (Alfred parle) sur l'appareil où se trouve Monsieur ; sans appareil allumé, Alfred l'appelle.",
            json!({"type": "object", "required": ["heure"], "properties": {"heure": {"type": "string", "description": "07:30"}, "texte": {"type": "string"}, "tous_les_jours": {"type": "boolean"}}}),
            move |p: Value| {
                let (r, st, hud, al) = (r2.clone(), st2.clone(), hud2.clone(), al2.clone());
                async move {
                    let tz = st.read().await.tz();
                    let hhmm = p["heure"].as_str().unwrap_or_default().to_string();
                    let due = next_daily(&hhmm, tz, Utc::now())?;
                    let daily = p["tous_les_jours"].as_bool().unwrap_or(false);
                    let text: String = p["texte"].as_str().unwrap_or_default().chars().take(200).collect();
                    let id = r.add("alarme", "alarme", due, json!({"heure": hhmm, "texte": text, "tous_les_jours": daily, "actif": true})).await?;
                    al.changed.notify_one();
                    if !daily {
                        al.mirror(&id, &format!("⏰ {}", if text.is_empty() { "Alarme" } else { &text }), due).await;
                    }
                    show_only(Some(vec![id[..8].to_string()]));
                    push_reminders_card(&r, &hud, tz).await;
                    Ok(json!({"ok": true, "id": &id[..8], "sonne": due.with_timezone(&tz).format("%d/%m %H:%M").to_string(), "tous_les_jours": daily}))
                }
            },
        )
        .autonomous()
        .taint_safe(),
        ActionSpec::new(
            "rappels.lister",
            "Rappels et alarmes à venir (avec leur identifiant, pour en annuler un), montrés aussi sur le HUD. Tous seulement si Monsieur demande toutes ses alarmes ou tous ses rappels ; sinon, `seulement` désigne celle qu'il veut voir (« 7 h », « le garage », un identifiant) et la carte ne montre qu'elle.",
            json!({"type": "object", "properties": {"seulement": {"type": "string", "description": "l'alarme ou le rappel demandé ; vide pour tous"}}}),
            move |p: Value| {
                let (r, st, hud) = (r3.clone(), st3.clone(), hud3.clone());
                async move {
                    let tz = st.read().await.tz();
                    let q = p["seulement"].as_str().unwrap_or_default().trim().to_string();
                    let picked = if q.is_empty() { None } else { Some(designated(&r, &q, tz).await) };
                    // rien ne correspond : la carte montre tout plutôt qu'une carte vide
                    show_only(picked.clone().filter(|v| !v.is_empty()));
                    push_reminders_card(&r, &hud, tz).await;
                    let list = r.upcoming(&["rappel", "alarme"]).await?;
                    Ok(json!(list.iter().map(|x| json!({"id": &x.id[..8], "type": x.kind, "le": x.due_at.with_timezone(&tz).format("%d/%m %H:%M").to_string(), "texte": x.payload["texte"], "tous_les_jours": x.payload["tous_les_jours"]})).collect::<Vec<_>>()))
                }
            },
        )
        .read_only(),
        ActionSpec::new(
            "rappels.historique",
            "Rappels et alarmes déjà passés (sonnés), du plus récent au plus ancien : « à quelle heure sonnait mon réveil ce matin ? », « quels rappels j'ai eus hier ? ». Jusqu'à 60 jours.",
            json!({"type": "object", "properties": {"jours": {"type": "integer", "description": "combien de jours en arrière (défaut 7, au plus 60)"}}}),
            move |p: Value| {
                let (r, st) = (r3b.clone(), st3b.clone());
                async move {
                    let tz = st.read().await.tz();
                    let days = p["jours"].as_i64().unwrap_or(7).clamp(1, 60);
                    let list = r.past(&["rappel", "alarme"], chrono::Utc::now() - chrono::Duration::days(days)).await?;
                    Ok(json!(list.iter().map(|x| json!({"type": x.kind, "le": x.due_at.with_timezone(&tz).format("%d/%m %H:%M").to_string(), "texte": x.payload["texte"], "tous_les_jours": x.payload["tous_les_jours"]})).collect::<Vec<_>>()))
                }
            },
        )
        .read_only(),
        ActionSpec::new(
            "rappels.annuler",
            "Annuler un rappel ou une alarme (identifiant donné par rappels__lister).",
            json!({"type": "object", "required": ["id"], "properties": {"id": {"type": "string"}}}),
            move |p: Value| {
                let (r, st, hud, al) = (r4.clone(), st4.clone(), hud4.clone(), al3.clone());
                async move {
                    let ok = al.cancel(p["id"].as_str().unwrap_or_default()).await.map_err(akastan_core::error::Error::Other)?;
                    push_reminders_card(&r, &hud, st.read().await.tz()).await;
                    Ok(json!({"ok": ok}))
                }
            },
        )
        .autonomous()
        .taint_safe(),
    ]
}

pub(super) fn watch_actions(watches: &crate::watches::Watches, settings: &Arc<RwLock<Settings>>, changed: &Arc<tokio::sync::Notify>) -> Vec<ActionSpec> {
    use crate::watches::Schedule;
    let (w1, w2, w3, w4) = (watches.clone(), watches.clone(), watches.clone(), watches.clone());
    let (s1, s2, s4) = (settings.clone(), settings.clone(), settings.clone());
    let (c1, c3, c4) = (changed.clone(), changed.clone(), changed.clone());
    vec![
        ActionSpec::new(
            "veille.ajouter",
            "Créer une veille : une consigne qu'Alfred exécutera seul (recherche, lecture, bourse, météo, agenda), à intervalle (30 min au moins) ou à heure fixe, en ne prévenant Monsieur que si c'est nouveau ou important. Chaque passage coûte un tour du cerveau : choisis une fréquence raisonnable.",
            json!({"type": "object", "required": ["consigne", "frequence"], "properties": {
                "consigne": {"type": "string", "description": "ce qu'il faut vérifier et quand prévenir, en une phrase autonome"},
                "frequence": {"type": "string", "enum": ["intervalle", "quotidienne", "hebdomadaire", "une_fois"]},
                "minutes": {"type": "integer", "description": "intervalle : 30 au moins"},
                "heure": {"type": "string", "description": "HH:MM (quotidienne, hebdomadaire)"},
                "jour": {"type": "string", "description": "lundi… (hebdomadaire)"},
                "quand": {"type": "string", "description": "une_fois : ISO 8601 ou HH:MM"},
                "urgent": {"type": "boolean", "description": "prévenir même hors de la maison"}
            }}),
            move |p: Value| {
                let (w, s, c) = (w1.clone(), s1.clone(), c1.clone());
                async move {
                    let tz = s.read().await.tz();
                    let sched = Schedule::from_params(&p, tz)?;
                    let label = sched.label(tz);
                    let runs = sched.runs_per_month();
                    let watch = w.add(p["consigne"].as_str().unwrap_or_default(), sched, p["urgent"].as_bool().unwrap_or(false), tz).await?;
                    c.notify_one();
                    // coût estimé : passage moyen des veilles ce mois-ci × passages par mois
                    let avg = akastan_core::usage::month(w.db(), tz).await.ok().as_ref().and_then(akastan_core::usage::average_watch_run);
                    let estimate = avg.map(|a| format!("environ {:.2} $ par mois (équivalent API)", a * runs));
                    Ok(json!({"ok": true, "id": &watch.id[..8], "frequence": label, "premier_passage": watch.next_at.with_timezone(&tz).format("%d/%m %H:%M").to_string(), "passages_par_mois": runs.round(), "cout_estime": estimate}))
                }
            },
        )
        .autonomous()
        .taint_safe(),
        ActionSpec::new("veille.lister", "Veilles en place, avec leur dernier compte rendu.", json!({"type": "object", "properties": {}}), move |_| {
            let (w, s) = (w2.clone(), s2.clone());
            async move {
                let tz = s.read().await.tz();
                Ok(json!(w.list().await?.iter().map(|x| json!({"id": &x.id[..8], "consigne": x.instruction, "frequence": x.schedule.label(tz), "active": x.active, "dernier_compte_rendu": x.last_said, "prochain": x.next_at.with_timezone(&tz).format("%d/%m %H:%M").to_string()})).collect::<Vec<_>>()))
            }
        })
        .read_only(),
        ActionSpec::new("veille.supprimer", "Supprimer une veille (identifiant donné par veille__lister).", json!({"type": "object", "required": ["id"], "properties": {"id": {"type": "string"}}}), move |p: Value| {
            let (w, c) = (w3.clone(), c3.clone());
            async move {
                let ok = w.remove(p["id"].as_str().unwrap_or_default()).await?;
                c.notify_one();
                Ok(json!({"ok": ok}))
            }
        })
        .autonomous()
        .taint_safe(),
        ActionSpec::new("veille.activer", "Suspendre ou reprendre une veille.", json!({"type": "object", "required": ["id", "active"], "properties": {"id": {"type": "string"}, "active": {"type": "boolean"}}}), move |p: Value| {
            let (w, s, c) = (w4.clone(), s4.clone(), c4.clone());
            async move {
                let tz = s.read().await.tz();
                let ok = w.set_active(p["id"].as_str().unwrap_or_default(), p["active"].as_bool().unwrap_or(true), tz).await?;
                c.notify_one();
                Ok(json!({"ok": ok}))
            }
        })
        .autonomous()
        .taint_safe(),
    ]
}

type AlarmFn = fn(Arc<crate::alarms::Alarms>, Arc<RwLock<Settings>>, Value) -> std::pin::Pin<Box<dyn std::future::Future<Output = akastan_core::error::Result<Value>> + Send>>;

/// « Ne me dérange plus pour ça » : la dernière alerte qui a interrompu Monsieur est acquittée et une règle
/// personnelle, formulée par la conversation, est retenue pour le Vigile. Pas sûre en conversation contaminée (un
/// texte venu de l'extérieur ne doit pas pouvoir faire taire les alertes) : elle demande alors confirmation.
pub(super) fn not_relevant_action(db: &Db) -> ActionSpec {
    let memory = Memory::new(db.clone(), Cooldowns::default());
    ActionSpec::new(
        "alertes.pas_pertinent",
        "Monsieur dit qu'une alerte n'était pas pertinente (« ne me dérange plus pour ça », « ce n'était pas la peine ») : retient une règle courte et générale pour ne plus le déranger pour ce genre de chose (ex. « Ne pas alerter à l'avance pour les rendez-vous internes sans préparation ») et acquitte la dernière alerte. Ne pas utiliser pour une alarme ou un rappel.",
        json!({"type": "object", "required": ["regle"], "properties": {"regle": {"type": "string", "description": "règle courte, 15 mots au plus"}}}),
        move |p: Value| {
            let memory = memory.clone();
            async move {
                let rule: String = p["regle"].as_str().unwrap_or_default().trim().chars().take(160).collect();
                if rule.is_empty() {
                    return Ok(json!({"ok": false, "erreur": "règle vide"}));
                }
                memory.add_rule(&rule).await?;
                let last = memory.last_interruption().await?;
                if let Some((topic, ..)) = &last {
                    memory.ack(topic).await?;
                }
                tracing::info!(regle = %rule, "Vigile : règle personnelle retenue (voix)");
                Ok(json!({"ok": true, "regle": rule, "alerte": last.map(|l| l.2)}))
            }
        },
    )
    .autonomous()
}

pub(super) fn alarm_actions(alarms: &Arc<crate::alarms::Alarms>, settings: &Arc<RwLock<Settings>>) -> Vec<ActionSpec> {
    use akastan_core::error::Error as E;
    let push = |name: &str, desc: &str, schema: Value, f: AlarmFn| {
        let (a, s) = (alarms.clone(), settings.clone());
        ActionSpec::new(name, desc, schema, move |p: Value| f(a.clone(), s.clone(), p)).autonomous().taint_safe()
    };
    vec![
        push("alarme.arreter", "Arrêter l'alarme qui sonne (Monsieur dit « stop », « c'est bon », « je suis levé »).", json!({"type": "object", "properties": {}}), |a, _, _| {
            Box::pin(async move { Ok(json!({"ok": a.stop().await.is_some()})) })
        }),
        push("alarme.reporter", "Reporter l'alarme qui sonne (ou celle qui vient de sonner) de quelques minutes.", json!({"type": "object", "properties": {"minutes": {"type": "integer"}}}), |a, s, p| {
            Box::pin(async move {
                let tz = s.read().await.tz();
                let next = a.snooze(p["minutes"].as_u64().map(|m| m as u32)).await.map_err(E::Other)?;
                Ok(match next {
                    Some(t) => json!({"ok": true, "sonne": t.with_timezone(&tz).format("%H:%M").to_string()}),
                    None => json!({"ok": false, "raison": "aucune alarme n'a sonné"}),
                })
            })
        }),
        push("alarmes.suspendre", "Suspendre toutes les alarmes et les rappels (« ne pas déranger ») jusqu'à une heure (HH:MM), « demain », un nombre d'heures (« 3h ») ; sans durée : jusqu'à ce que Monsieur demande de les reprendre.", json!({"type": "object", "properties": {"jusqu_a": {"type": "string"}}}), |a, s, p| {
            Box::pin(async move {
                let tz = s.read().await.tz();
                let until = crate::alarms::until(p["jusqu_a"].as_str().unwrap_or_default(), tz, Utc::now());
                a.pause(until).await.map_err(E::Other)?;
                Ok(json!({"ok": true, "jusqu_a": until.map(|t| t.with_timezone(&tz).format("%d/%m %H:%M").to_string()).unwrap_or_else(|| "nouvel ordre".into())}))
            })
        }),
        push("alarmes.reprendre", "Réactiver les alarmes et les rappels après une suspension.", json!({"type": "object", "properties": {}}), |a, _, _| {
            Box::pin(async move {
                a.resume().await.map_err(E::Other)?;
                Ok(json!({"ok": true}))
            })
        }),
        push("alarme.activer", "Activer ou désactiver une alarme sans la supprimer (identifiant donné par rappels__lister).", json!({"type": "object", "required": ["id", "actif"], "properties": {"id": {"type": "string"}, "actif": {"type": "boolean"}}}), |a, _, p| {
            Box::pin(async move { Ok(json!({"ok": a.set_active(p["id"].as_str().unwrap_or_default(), p["actif"].as_bool().unwrap_or(true)).await.map_err(E::Other)?})) })
        }),
        push("alarme.sauter", "Sauter la prochaine sonnerie d'une alarme (« pas d'alarme demain ») : une alarme quotidienne reprend le jour suivant.", json!({"type": "object", "required": ["id"], "properties": {"id": {"type": "string"}}}), |a, s, p| {
            Box::pin(async move {
                let tz = s.read().await.tz();
                let next = a.skip(p["id"].as_str().unwrap_or_default()).await.map_err(E::Other)?;
                Ok(json!({"ok": true, "prochaine": next.map(|t| t.with_timezone(&tz).format("%d/%m %H:%M").to_string())}))
            })
        }),
    ]
}

/// Le résultat de ce serveur MCP partirait vers un modèle cloud alors qu'il est marqué sensible.
fn to_cloud(s: &Settings, server: &str) -> bool {
    s.conversation_in_cloud() && s.mcp.iter().find(|m| m.name == server).is_none_or(|m| m.sensitive)
}

pub(super) fn mcp_action(settings: Arc<RwLock<Settings>>, vault: Vault, hub: Arc<McpHub>) -> ActionSpec {
    let (policy_settings, summary_settings) = (settings.clone(), settings.clone());
    ActionSpec::new("mcp.call", "Appeler un outil d'un serveur MCP.", json!({"type": "object"}), move |p: Value| {
        let (settings, vault, hub) = (settings.clone(), vault.clone(), hub.clone());
        async move {
            let server = p["server"].as_str().unwrap_or_default().to_string();
            let Some(cfg) = settings.read().await.mcp.iter().find(|m| m.name == server && m.enabled).cloned() else {
                return Err(akastan_core::error::Error::InvalidParams(format!("serveur MCP inconnu : {server}")));
            };
            let text = hub.call(&cfg, &vault, p["tool"].as_str().unwrap_or_default(), p["args"].clone()).await.map_err(|e| akastan_core::error::Error::Other(e.to_string()))?;
            Ok(json!({"resultat": text}))
        }
    })
        .irreversible()
    .policy(move |p| {
        let (s, t) = (p["server"].as_str().unwrap_or_default(), p["tool"].as_str().unwrap_or_default());
        // réglages du moment (un serveur ajouté depuis le lancement compte aussi) ; en cas de doute, validation
        // réglages du moment (un serveur ajouté depuis le lancement compte aussi) ; en cas de doute, validation
        let Ok(st) = policy_settings.try_read() else { return Policy::Approval };
        // serveur sensible et conversation dans le cloud : son résultat n'y part qu'avec le feu vert de Monsieur
        if to_cloud(&st, s) {
            return Policy::Approval;
        }
        let ok = st.mcp.iter().any(|m| m.name == s && m.autonomous_tools.iter().any(|x| x == t));
        if ok { Policy::Autonomous } else { Policy::Approval }
    })
    .summary(move |p| {
        let s = p["server"].as_str().unwrap_or("");
        let cloud = summary_settings.try_read().map_or(true, |st| to_cloud(&st, s));
        let note = if cloud { " (le résultat partira vers le modèle cloud)" } else { "" };
        format!("Outil {} du serveur {}{note} : {}", p["tool"].as_str().unwrap_or(""), s, p["args"].to_string().chars().take(300).collect::<String>())
    })
    .hidden()
}

#[cfg(test)]
mod tests {

    #[test]
    fn sensitive_mcp_goes_to_cloud_only_with_approval() {
        use akastan_core::settings::{McpServer, McpTransport};
        let mut s = Settings::default();
        s.brain.voice_provider = "claude".into(); // conversation en ligne
        let srv = |name: &str, sensitive: bool| McpServer { name: name.into(), transport: McpTransport::Http { url: "http://x".into(), headers: vec![] }, sensitive, autonomous_tools: vec![], enabled: true, auth: Default::default() };
        s.mcp = vec![srv("notes", true), srv("meteo", false)];
        assert!(to_cloud(&s, "notes"));
        assert!(!to_cloud(&s, "meteo"));
        s.brain.voice_provider = "local".into(); // tout en local : plus rien ne sort
        assert!(!to_cloud(&s, "notes"));
    }
    use super::*;

    #[test]
    fn reminder_times() {
        let tz = chrono_tz::Europe::Paris;
        let in20 = when(&json!({"minutes": 20}), tz).unwrap();
        assert!((in20 - Utc::now()).num_minutes() >= 19);
        let at = when(&json!({"quand": "09:00"}), tz).unwrap();
        assert!(at > Utc::now() && (at - Utc::now()).num_hours() < 24);
        assert!(when(&json!({"quand": "2020-01-01T09:00:00+01:00"}), tz).is_err(), "heure passée refusée");
        let future = (Utc::now() + chrono::Duration::days(2)).with_timezone(&tz).format("%Y-%m-%dT%H:%M").to_string();
        assert!(when(&json!({"quand": future}), tz).is_ok(), "date locale sans fuseau");
        assert!(when(&json!({}), tz).is_err());
    }
}
