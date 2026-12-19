//! Appareils de la maison : Chromecast (réseau local) et litière PetKit (service en ligne de PetKit).
//!
//! Accords : regarder l'état ne demande rien ; piloter le Chromecast (lecture, pause, volume…) et nettoyer,
//! désodoriser, niveler, mettre en pause la litière se font sur demande ; vider entièrement la litière, l'éteindre
//! ou la passer en maintenance demandent l'accord de Monsieur.

use std::sync::Arc;
use std::time::{Duration, Instant};

use akastan_connectors::cast::{self, Device};
use akastan_connectors::petkit::{self, Litter, Petkit};
use akastan_core::actions::{ActionSpec, Policy};
use akastan_core::error::Error;
use serde_json::{Value, json};
use tokio::sync::Mutex;

static FOUND: Mutex<Option<(Instant, Vec<Device>)>> = Mutex::const_new(None);

/// Appareils Cast du réseau (gardés deux minutes : la découverte prend trois secondes).
async fn casts(refresh: bool) -> Result<Vec<Device>, Error> {
    let mut g = FOUND.lock().await;
    if let Some((at, list)) = g.as_ref()
        && !refresh
        && at.elapsed() < Duration::from_secs(120)
        && !list.is_empty()
    {
        return Ok(list.clone());
    }
    let list = cast::discover(Duration::from_secs(3)).await.map_err(Error::Other)?;
    *g = Some((Instant::now(), list.clone()));
    Ok(list)
}

fn norm(s: &str) -> String {
    s.to_lowercase().replace(['é', 'è', 'ê'], "e").replace('à', "a")
}

/// L'appareil nommé (ou le seul) ; sinon la liste revient au cerveau pour qu'il demande lequel.
fn pick<'a, T>(items: &'a [T], name: Option<&str>, label: impl Fn(&T) -> &str) -> Result<&'a T, Value> {
    let want = name.map(norm).filter(|n| !n.trim().is_empty());
    let hits: Vec<&T> = match &want {
        Some(w) => items.iter().filter(|x| norm(label(x)).contains(w.as_str())).collect(),
        None => items.iter().collect(),
    };
    match hits.as_slice() {
        [one] => Ok(one),
        [] if items.is_empty() => Err(json!({"erreur": "aucun appareil trouvé"})),
        [] => Err(json!({"erreur": "aucun appareil de ce nom", "appareils": items.iter().map(|x| label(x).to_string()).collect::<Vec<_>>()})),
        _ => Err(json!({"choisir": "plusieurs appareils : demande à Monsieur lequel, puis rappelle avec « appareil »", "appareils": hits.iter().map(|x| label(x).to_string()).collect::<Vec<_>>()})),
    }
}

async fn one_cast(p: &Value) -> Result<Result<Device, Value>, Error> {
    let mut list = casts(false).await?;
    if list.is_empty() {
        list = casts(true).await?;
    }
    if list.is_empty() {
        return Err(Error::Other("aucun Chromecast sur le réseau (allumé ? même Wi-Fi que le Mac ?)".into()));
    }
    Ok(pick(&list, p["appareil"].as_str(), |d| &d.nom).cloned())
}

async fn one_litter(kit: &Petkit, p: &Value) -> Result<Result<Litter, Value>, Error> {
    let list = kit.litters().await.map_err(Error::Other)?;
    if list.is_empty() {
        return Err(Error::Other("aucune litière sur ce compte PetKit (partagez-la depuis l'application)".into()));
    }
    Ok(pick(&list, p["litiere"].as_str(), |l| &l.nom).cloned())
}

pub fn actions(kit: Arc<Petkit>) -> Vec<ActionSpec> {
    // litière : montrée au cerveau seulement si un compte PetKit est enregistré (relu à chaque conversation)
    let (c1, c2) = (kit.clone(), kit.clone());
    let (k1, k2) = (kit.clone(), kit);
    vec![
        ActionSpec::new(
            "chromecast.etat",
            "Voir les Chromecast et enceintes Google de la maison et ce qu'ils jouent (application, titre, lecture ou pause, position, volume). Sans « appareil » : tous.",
            json!({"type": "object", "properties": {"appareil": {"type": "string", "description": "nom de l'appareil (ex. « salon »)"}}}),
            |p: Value| async move {
                let list = casts(true).await?;
                let want = p["appareil"].as_str().map(norm);
                let mut out = Vec::new();
                for d in list.iter().filter(|d| want.as_ref().is_none_or(|w| norm(&d.nom).contains(w.as_str()))) {
                    out.push(cast::status(d).await.unwrap_or_else(|e| json!({"appareil": d.nom, "erreur": e})));
                }
                if out.is_empty() {
                    return Err(Error::Other("aucun Chromecast sur le réseau (allumé ? même Wi-Fi que le Mac ?)".into()));
                }
                Ok(json!({"appareils": out}))
            },
        )
        .read_only(),
        ActionSpec::new(
            "chromecast.commande",
            "Piloter un Chromecast : lecture, pause, stop, avancer / reculer (secondes), suivant, precedent, volume (0 à 100), muet, son (couper le muet), quitter (fermer l'application en cours).",
            json!({"type": "object", "required": ["commande"], "properties": {
                "commande": {"type": "string", "enum": cast::COMMANDS},
                "valeur": {"type": "number", "description": "secondes pour avancer/reculer, 0–100 pour le volume"},
                "appareil": {"type": "string", "description": "nom de l'appareil s'il y en a plusieurs"}
            }}),
            |p: Value| async move {
                let d = match one_cast(&p).await? {
                    Ok(d) => d,
                    Err(choice) => return Ok(choice),
                };
                cast::command(&d, p["commande"].as_str().unwrap_or_default(), p["valeur"].as_f64()).await.map_err(Error::Other)
            },
        )
        .autonomous()
        .summary(|p| format!("Chromecast : {}", p["commande"].as_str().unwrap_or_default())),
        ActionSpec::new(
            "chromecast.diffuser",
            "Diffuser sur un Chromecast un lien direct vers un média (vidéo .mp4, musique .mp3, flux .m3u8, image). Pas une page web ni YouTube : un fichier ou un flux.",
            json!({"type": "object", "required": ["lien"], "properties": {
                "lien": {"type": "string", "description": "adresse http(s) du média"},
                "titre": {"type": "string"},
                "appareil": {"type": "string"}
            }}),
            |p: Value| async move {
                let d = match one_cast(&p).await? {
                    Ok(d) => d,
                    Err(choice) => return Ok(choice),
                };
                cast::play_url(&d, p["lien"].as_str().unwrap_or_default(), p["titre"].as_str()).await.map_err(Error::Other)
            },
        )
        .policy(|_| Policy::Autonomous)
        .summary(|p| format!("Diffuser {} sur le Chromecast", p["lien"].as_str().unwrap_or_default())),
        ActionSpec::new(
            "litiere.etat",
            "État de la litière PetKit (Pura Max…) : en marche, nettoyage en cours, niveau de litière, bac à déchets plein, passages du chat aujourd'hui et dernier passage, jours de désodorisant restants, erreur.",
            json!({"type": "object", "properties": {"litiere": {"type": "string", "description": "nom, s'il y en a plusieurs"}}}),
            move |p: Value| {
                let kit = k1.clone();
                async move {
                    let l = match one_litter(&kit, &p).await? {
                        Ok(l) => l,
                        Err(choice) => return Ok(choice),
                    };
                    kit.status(&l).await.map_err(Error::Other)
                }
            },
        )
        .read_only()
        .available_if(move || c1.configured()),
        ActionSpec::new(
            "litiere.commande",
            "Commander la litière PetKit : nettoyer (ramasser maintenant), desodoriser, niveler, pause, reprendre, arreter (le travail en cours), vider (jette TOUTE la litière), maintenance / fin_maintenance, allumer, eteindre.",
            json!({"type": "object", "required": ["commande"], "properties": {
                "commande": {"type": "string", "enum": petkit::COMMANDS},
                "litiere": {"type": "string"}
            }}),
            move |p: Value| {
                let kit = k2.clone();
                async move {
                    let l = match one_litter(&kit, &p).await? {
                        Ok(l) => l,
                        Err(choice) => return Ok(choice),
                    };
                    kit.command(&l, p["commande"].as_str().unwrap_or_default()).await.map_err(Error::Other)
                }
            },
        )
        .irreversible()
        .policy(|p| match p["commande"].as_str() {
            Some("vider" | "eteindre" | "maintenance") => Policy::Approval,
            _ => Policy::Autonomous,
        })
        .summary(|p| match p["commande"].as_str().unwrap_or_default() {
            "vider" => "Vider entièrement la litière (toute la litière part à la poubelle)".to_string(),
            "eteindre" => "Éteindre la litière".to_string(),
            "maintenance" => "Passer la litière en mode maintenance".to_string(),
            c => format!("Litière : {c}"),
        })
        .available_if(move || c2.configured()),
    ]
}
