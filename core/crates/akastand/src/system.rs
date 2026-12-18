//! Alfred agit sur le Mac comme Siri : appeler quelqu'un, lui écrire, ouvrir une app, lancer un Raccourci, régler
//! le son, piloter la musique. Le noyau trouve la personne (Contacts du Mac) et décide avec `ActionService` ;
//! l'appareil où se trouve Monsieur exécute après revérification ([`akastan_core::system::execute`]).
//!
//! Accords : appeler, ouvrir, lancer un Raccourci, son et musique se font sur demande ; un message ne part
//! qu'après l'accord de Monsieur (carte du HUD ou « je confirme ») ; après un contenu externe (mail, page…), tout
//! ce qui sort du Mac redemande son accord.

use akastan_connectors::contacts_mac::{self, Person};
use akastan_core::actions::ActionSpec;
use akastan_core::error::Error;
use akastan_core::hud::HudCommand;
use akastan_core::system::{self, CallVia, MediaAction, Player, SystemCommand};
use serde_json::{Value, json};
use tokio::sync::mpsc::UnboundedSender;

async fn people(name: &str) -> Result<Vec<Person>, Error> {
    if !contacts_mac::request().await {
        return Err(Error::Other("accès aux contacts refusé : Réglages Système > Confidentialité et sécurité > Contacts > Akastan".into()));
    }
    let name = name.to_string();
    tokio::task::spawn_blocking(move || contacts_mac::find(&name)).await.map_err(|e| Error::Other(e.to_string()))?.map_err(Error::Other)
}

/// Le numéro à composer : celui donné, sinon celui de la personne (le libellé voulu, sinon le mobile, sinon le seul).
/// Plusieurs choix possibles : la liste revient au cerveau pour qu'il demande à Monsieur.
async fn resolve_number(p: &Value) -> Result<Result<(String, String), Value>, Error> {
    if let Some(n) = p["numero"].as_str().filter(|n| !n.trim().is_empty()) {
        let n = system::phone_number(n).map_err(Error::InvalidParams)?;
        return Ok(Ok((n.clone(), p["qui"].as_str().unwrap_or(&n).to_string())));
    }
    let who = p["qui"].as_str().unwrap_or_default();
    if who.trim().is_empty() {
        return Err(Error::InvalidParams("qui appeler ? (nom ou numéro)".into()));
    }
    let found = people(who).await?;
    let with_phone: Vec<&Person> = found.iter().filter(|x| !x.telephones.is_empty()).collect();
    match with_phone.as_slice() {
        [] if found.is_empty() => Err(Error::Other(format!("personne nommée « {who} » dans les contacts"))),
        [] => Err(Error::Other(format!("{} n'a pas de numéro dans les contacts", found[0].nom))),
        [one] => {
            let want = p["libelle"].as_str().unwrap_or_default().to_lowercase();
            let pick = (!want.is_empty()).then(|| one.telephones.iter().find(|(l, _)| l.to_lowercase().contains(&want))).flatten()
                .or_else(|| one.telephones.iter().find(|(l, _)| { let l = l.to_lowercase(); l.contains("mobile") || l.contains("portable") || l.contains("iphone") }))
                .or_else(|| (one.telephones.len() == 1).then(|| &one.telephones[0]));
            match pick {
                Some((_, n)) => Ok(Ok((system::phone_number(n).map_err(Error::Other)?, one.nom.clone()))),
                None => Ok(Err(json!({"choisir": "plusieurs numéros : demande à Monsieur lequel, puis rappelle avec « numero »", "personne": one}))),
            }
        }
        many => Ok(Err(json!({"choisir": "plusieurs personnes : demande à Monsieur laquelle, puis rappelle avec « numero »", "personnes": many}))),
    }
}

/// Geste exécuté sur l'appareil où se trouve Monsieur, dont on attend le résultat réel (`secs` au plus) : Alfred
/// ne dit jamais « envoyé » sur la foi d'un simple envoi de commande.
async fn on_device(cmd: SystemCommand, secs: u64) -> Result<(), Error> {
    crate::screen::ask_device(move |id| akastan_link::proto::ToClient::System { id, cmd }, secs).await.map(drop).map_err(|e| {
        Error::Other(match e.as_str() {
            "aucun appareil relié" => "aucun Mac relié : rien n'est parti".to_string(),
            "l'appareil n'a pas répondu" => "le Mac n'a pas confirmé : vérifiez avant de considérer que c'est fait".to_string(),
            _ => e,
        })
    })
}

/// Le contact est-il dans la liste « toujours en SMS » (nom ou numéro) ?
async fn sms_listed(settings: &Settings, name: &str, number: &str) -> bool {
    let list = settings.read().await.messages.sms_contacts.clone();
    let norm = |t: &str| akastan_voice::text::normalize(t);
    let digits = |t: &str| t.chars().filter(|c| c.is_ascii_digit()).collect::<String>();
    let (n, d) = (norm(name), digits(number));
    list.iter().any(|x| {
        let (xn, xd) = (norm(x), digits(x));
        (!xn.is_empty() && (n == xn || n.starts_with(&format!("{xn} ")))) || (xd.len() >= 8 && d.ends_with(&xd[xd.len() - 8..]))
    })
}

type Settings = std::sync::Arc<tokio::sync::RwLock<akastan_core::settings::Settings>>;

pub fn actions(hud: &UnboundedSender<HudCommand>, settings: &Settings, settings_path: &std::path::Path) -> Vec<ActionSpec> {
    let (st_msg, st_list, path) = (settings.clone(), settings.clone(), settings_path.to_path_buf());
    let send = |h: &UnboundedSender<HudCommand>, c: SystemCommand| {
        let _ = h.send(HudCommand::System(c));
    };
    let (h3, h5, h6, h7) = (hud.clone(), hud.clone(), hud.clone(), hud.clone());
    vec![
        ActionSpec::new(
            "contacts.chercher",
            "Trouver une personne dans les contacts du Mac de Monsieur par son nom : numéros (avec libellé) et adresses. Seules les personnes correspondantes sont rendues.",
            json!({"type": "object", "required": ["nom"], "properties": {"nom": {"type": "string", "description": "prénom, nom, surnom ou société"}}}),
            |p: Value| async move { Ok(json!({"personnes": people(p["nom"].as_str().unwrap_or_default()).await?})) },
        )
        .read_only(),
        ActionSpec::new(
            "telephone.appeler",
            "Appeler quelqu'un pour Monsieur depuis le Mac (par son iPhone, ou FaceTime) : « appelle Marie », « appelle maman sur son fixe », « FaceTime avec Paul ». Pour qu'Alfred appelle Monsieur lui-même, c'est appel__lancer.",
            json!({"type": "object", "properties": {
                "qui": {"type": "string", "description": "nom tel que dans les contacts"},
                "numero": {"type": "string", "description": "si Monsieur le dicte, ou choisi parmi ceux de contacts__chercher"},
                "libelle": {"type": "string", "description": "mobile, domicile, travail…"},
                "facon": {"type": "string", "enum": ["telephone", "facetime_audio", "facetime_video"], "description": "telephone (défaut)"}
            }}),
            move |p: Value| {
                async move {
                    let (number, name) = match resolve_number(&p).await? {
                        Ok(x) => x,
                        Err(choices) => return Ok(choices),
                    };
                    let via = match p["facon"].as_str() {
                        Some("facetime_audio") => CallVia::FacetimeAudio,
                        Some("facetime_video") => CallVia::FacetimeVideo,
                        _ => CallVia::Phone,
                    };
                    on_device(SystemCommand::Call { number: number.clone(), via }, 20).await?;
                    Ok(json!({"ok": true, "appel": name, "numero": number, "a_dire": "Le Mac compose : macOS peut demander à Monsieur de confirmer d'un clic. Dis-le brièvement, puis termine la conversation pour libérer le micro."}))
                }
            },
        )
        .autonomous(),
        ActionSpec::new(
            "message.envoyer",
            "Envoyer un message par l'app Messages du Mac à quelqu'un des contacts (ou à un numéro dicté) : iMessage par défaut ; SMS (sms: true) quand Monsieur le demande. Les contacts retenus sans iPhone (message__contact_sms) partent d'office en SMS. Monsieur valide toujours le texte avant l'envoi.",
            json!({"type": "object", "required": ["texte"], "properties": {
                "qui": {"type": "string"}, "numero": {"type": "string", "description": "ou adresse iMessage"}, "libelle": {"type": "string"},
                "sms": {"type": "boolean", "description": "envoyer en SMS (contact sans iPhone) plutôt qu'en iMessage"},
                "texte": {"type": "string", "description": "le message exact, tel que Monsieur l'a voulu"}
            }}),
            move |p: Value| {
                let st = st_msg.clone();
                async move {
                    let (to, name) = match p["numero"].as_str().filter(|n| n.contains('@')) {
                        Some(mail) => (system::recipient(mail).map_err(Error::InvalidParams)?, p["qui"].as_str().unwrap_or(mail).to_string()),
                        None => match resolve_number(&p).await? {
                            Ok(x) => x,
                            Err(choices) => return Ok(choices),
                        },
                    };
                    // SMS demandé, ou contact connu pour ne pas avoir d'iPhone (liste des réglages)
                    let listed = sms_listed(&st, &name, &to).await;
                    let sms = p["sms"].as_bool().unwrap_or(false) || listed;
                    on_device(SystemCommand::Message { to, body: p["texte"].as_str().unwrap_or_default().to_string(), sms }, 40).await?;
                    Ok(json!({"ok": true, "envoye_a": name, "par": if sms { "SMS" } else { "iMessage" }}))
                }
            },
        )
        .outward()
        .summary(|p| format!("Envoyer {}à {} : « {} »", if p["sms"].as_bool() == Some(true) { "par SMS " } else { "" }, p["qui"].as_str().or(p["numero"].as_str()).unwrap_or("?"), p["texte"].as_str().unwrap_or_default().chars().take(160).collect::<String>())),
        ActionSpec::new(
            "message.contact_sms",
            "Retenir qu'un contact n'a pas d'iPhone (sms: true) : ses messages partiront toujours en SMS ; ou l'oublier (sms: false). À appeler dès que Monsieur le dit.",
            json!({"type": "object", "required": ["qui", "sms"], "properties": {"qui": {"type": "string", "description": "nom du contact ou numéro"}, "sms": {"type": "boolean"}}}),
            move |p: Value| {
                let (st, path) = (st_list.clone(), path.clone());
                async move {
                    let who: String = p["qui"].as_str().unwrap_or_default().trim().chars().take(80).collect();
                    if who.is_empty() {
                        return Err(Error::InvalidParams("qui ?".into()));
                    }
                    let on = p["sms"].as_bool().unwrap_or(true);
                    // fichier relu : une modification faite dans la fenêtre des réglages n'est pas écrasée
                    let mut s = akastan_core::settings::Settings::load(&path).map_err(|e| Error::Other(e.to_string()))?;
                    let key = akastan_voice::text::normalize(&who);
                    s.messages.sms_contacts.retain(|x| akastan_voice::text::normalize(x) != key);
                    if on {
                        s.messages.sms_contacts.push(who.clone());
                    }
                    s.messages.sms_contacts.truncate(200);
                    s.save(&path).map_err(|e| Error::Other(e.to_string()))?;
                    *st.write().await = s;
                    Ok(json!({"ok": true, "qui": who, "toujours_en_sms": on}))
                }
            },
        )
        .autonomous(),
        ActionSpec::new(
            "app.ouvrir",
            "Ouvrir une application du Mac par son nom (Notes, Safari, Musique, Plans…). Sans nom exact : app__lister.",
            json!({"type": "object", "required": ["nom"], "properties": {"nom": {"type": "string"}}}),
            move |p: Value| {
                let h = h3.clone();
                async move {
                    let name = system::plain_name(p["nom"].as_str().unwrap_or_default()).map_err(Error::InvalidParams)?;
                    let path = system::find_app(&name).ok_or_else(|| Error::Other(format!("aucune app « {name} » : vois app__lister")))?;
                    let real = path.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or(name);
                    send(&h, SystemCommand::OpenApp { name: real.clone() });
                    Ok(json!({"ok": true, "ouverte": real}))
                }
            },
        )
        .autonomous(),
        ActionSpec::new("app.lister", "Applications installées sur le Mac (noms).", json!({"type": "object", "properties": {}}), |_| async {
            Ok(json!({"apps": tokio::task::spawn_blocking(system::installed_apps).await.unwrap_or_default()}))
        })
        .read_only(),
        ActionSpec::new(
            "raccourcis.lister",
            "Raccourcis d'Apple de Monsieur (app Raccourcis) : ce qu'il a préparé pour sa maison, ses apps, ses routines. Un raccourci ouvre presque tout (HomeKit, apps tierces).",
            json!({"type": "object", "properties": {}}),
            |_| async { Ok(json!({"raccourcis": tokio::task::spawn_blocking(system::shortcuts).await.map_err(|e| Error::Other(e.to_string()))?.map_err(Error::Other)?})) },
        )
        .read_only(),
        ActionSpec::new(
            "raccourci.lancer",
            "Lancer un Raccourci d'Apple de Monsieur par son nom exact (vois raccourcis__lister) : « lance mon raccourci Bonne nuit », « allume le salon » s'il existe un raccourci pour ça.",
            json!({"type": "object", "required": ["nom"], "properties": {"nom": {"type": "string"}}}),
            move |p: Value| {
                async move {
                    let name = system::plain_name(p["nom"].as_str().unwrap_or_default()).map_err(Error::InvalidParams)?;
                    let list = tokio::task::spawn_blocking(system::shortcuts).await.map_err(|e| Error::Other(e.to_string()))?.map_err(Error::Other)?;
                    let Some(real) = list.iter().find(|s| s.eq_ignore_ascii_case(&name)).cloned() else {
                        return Err(Error::Other(format!("aucun raccourci « {name} » : vois raccourcis__lister")));
                    };
                    on_device(SystemCommand::Shortcut { name: real.clone() }, 70).await?;
                    Ok(json!({"ok": true, "lance": real}))
                }
            },
        )
        .autonomous(),
        ActionSpec::new(
            "son.regler",
            "Régler le volume du Mac (0 à 100), le couper ou le rétablir.",
            json!({"type": "object", "properties": {"volume": {"type": "integer", "description": "0 à 100"}, "muet": {"type": "boolean"}}}),
            move |p: Value| {
                let h = h5.clone();
                async move {
                    if let Some(m) = p["muet"].as_bool() {
                        send(&h, SystemCommand::Mute { on: m });
                    }
                    if let Some(v) = p["volume"].as_u64() {
                        send(&h, SystemCommand::Volume { percent: v.min(100) as u8 });
                    }
                    Ok(json!({"ok": true}))
                }
            },
        )
        .autonomous()
        .taint_safe(),
        ActionSpec::new(
            "musique.piloter",
            "Lecture, pause, morceau suivant ou précédent dans Musique (Apple Music) ou Spotify.",
            json!({"type": "object", "required": ["action"], "properties": {
                "action": {"type": "string", "enum": ["lecture", "pause", "basculer", "suivant", "precedent"]},
                "lecteur": {"type": "string", "enum": ["musique", "spotify"], "description": "musique (défaut)"}
            }}),
            move |p: Value| {
                let h = h6.clone();
                async move {
                    let action = match p["action"].as_str().unwrap_or("basculer") {
                        "lecture" => MediaAction::Play,
                        "pause" => MediaAction::Pause,
                        "suivant" => MediaAction::Next,
                        "precedent" => MediaAction::Previous,
                        _ => MediaAction::Toggle,
                    };
                    let player = if p["lecteur"].as_str() == Some("spotify") { Player::Spotify } else { Player::Music };
                    send(&h, SystemCommand::Media { player, action });
                    Ok(json!({"ok": true}))
                }
            },
        )
        .autonomous()
        .taint_safe(),
        ActionSpec::new(
            "url.ouvrir",
            "Ouvrir une adresse web dans le navigateur de Monsieur (sur sa demande : « ouvre-la dans Safari »).",
            json!({"type": "object", "required": ["url"], "properties": {"url": {"type": "string", "description": "https://…"}}}),
            move |p: Value| {
                let h = h7.clone();
                async move {
                    let url = system::web_url(p["url"].as_str().unwrap_or_default()).map_err(Error::InvalidParams)?;
                    send(&h, SystemCommand::OpenUrl { url });
                    Ok(json!({"ok": true}))
                }
            },
        )
        .autonomous(),
    ]
}

#[cfg(test)]
mod device_tests {
    use super::*;

    /// Le message n'est dit « envoyé » que sur la confirmation réelle du Mac : refus de Messages et absence de Mac
    /// remontent en erreur.
    #[tokio::test]
    async fn message_waits_for_the_real_outcome() {
        let (hud, _rx) = tokio::sync::mpsc::unbounded_channel();
        let settings: Settings = Default::default();
        let path = std::env::temp_dir().join(format!("akastan-sys-{}.toml", std::process::id()));
        let send = actions(&hud, &settings, &path).into_iter().find(|a| a.name == "message.envoyer").unwrap().handler;
        let params = json!({"numero": "06 12 34 56 78", "texte": "J'arrive dans dix minutes"});
        // aucun Mac relié : rien n'est dit parti
        let e = send(params.clone()).await.unwrap_err().to_string();
        assert!(e.contains("aucun Mac relié"), "{e}");
        // le Mac répond : erreur réelle de Messages, puis succès
        for (reply, ok) in [(Err("Messages a refusé : compte iMessage absent".to_string()), false), (Ok(json!({"ok": true})), true)] {
            let r = std::sync::Arc::new(std::sync::Mutex::new(Some(reply)));
            let id = crate::screen::set_asker(
                "test-systeme",
                std::sync::Arc::new(move |msg| {
                    if let akastan_link::proto::ToClient::System { id, cmd: SystemCommand::Message { body, .. } } = msg {
                        assert_eq!(body, "J'arrive dans dix minutes");
                        let reply = r.lock().unwrap().take().unwrap();
                        tokio::spawn(async move { crate::screen::screen_reply(id, reply) });
                    }
                }),
            );
            let out = send(params.clone()).await;
            crate::screen::clear_asker("test-systeme", id);
            match ok {
                true => assert_eq!(out.unwrap()["envoye_a"], "0612345678"),
                false => assert!(out.unwrap_err().to_string().contains("compte iMessage absent")),
            }
        }
    }
}
