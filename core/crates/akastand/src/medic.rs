//! Alfred Medic côté noyau : état et latence de chaque service du profil, et essais à la demande.
//! (L'appareil ajoute ses propres lignes : micro, modèles, transcription, fin de parole.)

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use akastan_core::secrets::names;
use akastan_core::settings::{ProviderKind, SttMode};
use akastan_core::store::now_ms;
use akastan_link::proto::{Check, Health, MedicReport, Response};
use akastan_voice::audio::AudioOut;

use crate::devices::Device;
use crate::hub::Hub;

const NOYAU: &str = "noyau";

fn check(group: &str, name: &str, cloud: bool, health: Health, latency_ms: Option<u32>, detail: impl Into<String>) -> Check {
    Check { group: group.into(), name: name.into(), place: NOYAU.into(), cloud, health, latency_ms, detail: detail.into() }
}

fn ago(ms: i64) -> String {
    let s = ((now_ms() - ms).max(0) / 1000) as u64;
    match s {
        0..=59 => format!("il y a {s} s"),
        60..=3599 => format!("il y a {} min", s / 60),
        _ => format!("il y a {} h", s / 3600),
    }
}

/// Ligne d'Alfred Medic pour la surveillance Gmail en temps réel.
fn gmail_watch(w: &akastan_connectors::gmail::WatchHealth) -> (Health, Option<u32>, String) {
    use akastan_connectors::gmail::WatchState;
    match w.state {
        WatchState::Starting => (Health::Warn, None, "connexion en cours".into()),
        WatchState::Watching => (Health::Ok, w.latency_ms, format!("à l'écoute {}", ago(w.since_ms))),
        WatchState::Retrying => (Health::Warn, None, format!("reconnexion (essai {}) · {}", w.failures, w.error.chars().take(100).collect::<String>())),
        WatchState::Denied => (Health::Down, None, format!("accès refusé {} : reliez Gmail (Réglages → E-mails et agenda)", ago(w.since_ms))),
    }
}

pub async fn report(hub: &Arc<Hub>, device: &Device) -> MedicReport {
    let e = &hub.engine;
    let s = e.settings.read().await.clone();
    let lat = e.latency.lock().await.clone();
    let mut checks = Vec::new();

    // liaison
    checks.push(check("système", "Liaison avec le noyau", false, Health::Ok, hub.rtt_ms(&device.id), format!("{} appareil(s) connecté(s)", hub.online().len())));

    // cerveau
    match s.provider(&s.brain.voice_provider) {
        Some(p) => {
            let cloud = !(p.kind == ProviderKind::Ollama || p.local);
            let ready = match p.kind {
                ProviderKind::ClaudeCli => akastan_brain::claude::find_claude().is_some(),
                ProviderKind::OpenAi => e.vault.has(&akastan_core::secrets::provider_key(&p.id)) || p.local,
                ProviderKind::Anthropic => e.vault.has(&akastan_core::secrets::provider_key(&p.id)),
                ProviderKind::Ollama => true,
            };
            let detail = format!("{} · {}{}", p.label, p.model, lat.get("brain_open").map(|o| format!(" · ouverture {o} ms")).unwrap_or_default());
            let health = if !ready { Health::Down } else if lat.contains_key("brain_first_word") { Health::Ok } else { Health::Warn };
            checks.push(check("cerveau", "Conversation", cloud, health, lat.get("brain_first_word").copied(), if ready { detail } else { format!("{detail} · non prêt (programme ou clé manquante)") }));
        }
        None => checks.push(check("cerveau", "Conversation", false, Health::Down, None, "aucun fournisseur choisi")),
    }
    let ollama_up = ollama_up(&s).await;
    let farm = s.provider(&s.brain.local_provider).filter(|p| p.kind != akastan_core::settings::ProviderKind::Ollama);
    let detail = match &farm {
        Some(p) => format!("{} · {} · {}", p.label, p.model, if ollama_up.is_some() { "serveur en marche" } else { "serveur injoignable" }),
        None => format!("{} · {}", s.brain.vigile_model, if ollama_up.is_some() { "Ollama en marche" } else { "Ollama arrêté (lancé à la demande)" }),
    };
    let health = match (ollama_up.is_some(), farm.is_some()) {
        (true, _) => Health::Ok,
        (false, true) => Health::Down,
        (false, false) => Health::Off,
    };
    checks.push(check("cerveau", "Vigile (tri local)", false, health, ollama_up, detail));

    // voix
    let voice_ok = e.vault.has(names::ELEVENLABS_API_KEY) && !s.voice.elevenlabs_voice_id.is_empty();
    checks.push(check("voix", "Voix d'Alfred (ElevenLabs)", true, if voice_ok { Health::Ok } else { Health::Down }, lat.get("voice_first_audio").copied(), if voice_ok { format!("voix {}", s.voice.elevenlabs_voice_id) } else { "clé ou voix manquante".into() }));
    let scribe = s.voice.stt_after_unlock == SttMode::Elevenlabs;
    checks.push(check("voix", "Reconnaissance des appels", scribe, Health::Ok, None, if scribe { "ElevenLabs Scribe après la phrase secrète" } else { "Whisper local" }));

    // connecteurs
    let status = e.status.lock().await.clone();
    let mut names_: Vec<&String> = status.keys().collect();
    names_.sort();
    for n in names_ {
        let st = &status[n];
        let label = match n.as_str() {
            "gmail" => "Gmail",
            "calendar" => "Agenda",
            "bank" => "Banque",
            "github" => "GitHub",
            "markets" => "Marchés",
            other => other,
        };
        checks.push(check("connecteurs", label, true, if st.ok { Health::Ok } else { Health::Down }, Some(st.latency_ms), if st.ok { format!("relevé {}", ago(st.at)) } else { format!("{} · {}", ago(st.at), st.error.chars().take(120).collect::<String>()) }));
    }
    // Gmail en temps réel : état de la surveillance, durée de la dernière connexion
    for g in e.gmail.iter().chain(e.more_gmail.iter()) {
        let (health, lat, detail) = gmail_watch(&g.watch_health());
        checks.push(check("connecteurs", &format!("Gmail en direct · {}", g.address()), true, health, lat, detail));
    }
    {
        let engines: Vec<String> = e.web.usable().into_iter().map(|g| g.label).collect();
        let (health, lat, detail) = match e.web.last() {
            _ if engines.is_empty() => (Health::Off, None, "lecture de pages seulement (aucun moteur de recherche)".to_string()),
            Some(l) if l.ok => (Health::Ok, Some(l.latency_ms), format!("{} · dernière recherche {} ({})", engines.join(" puis "), ago(l.at), l.detail)),
            Some(l) => (Health::Down, None, format!("{} · {}", ago(l.at), l.detail.chars().take(120).collect::<String>())),
            None => (Health::Ok, None, format!("{} · pas encore de recherche", engines.join(" puis "))),
        };
        checks.push(check("connecteurs", "Internet", true, health, lat, detail));
    }
    if e.connectors.is_empty() {
        checks.push(check("connecteurs", "Connecteurs", false, Health::Off, None, "aucun configuré"));
    }
    for m in s.mcp.iter() {
        let (health, lat, detail) = match (m.enabled, e.mcp.status(&m.name).await) {
            (false, _) => (Health::Off, None, "désactivé".to_string()),
            (true, Some(st)) if st.ok => (Health::Ok, Some(st.latency_ms), format!("{} outil(s) · {}", st.tools, ago(st.at))),
            (true, Some(st)) => (Health::Down, None, format!("{} · {}", ago(st.at), st.error.chars().take(120).collect::<String>())),
            (true, None) => (Health::Ok, None, "activé · lancé à la première utilisation".to_string()),
        };
        checks.push(check("connecteurs", &format!("MCP {}", m.name), true, health, lat, detail));
    }

    // téléphone
    if s.phone.linphone_to.trim().is_empty() {
        checks.push(check("téléphone", "Linphone", true, Health::Off, None, "non configuré"));
    } else {
        let t0 = Instant::now();
        match tokio::time::timeout(Duration::from_secs(4), akastan_voice::sip::probe_linphone()).await {
            Ok(Ok(code)) => checks.push(check("téléphone", "Linphone (TLS)", true, if code == 200 { Health::Ok } else { Health::Warn }, Some(t0.elapsed().as_millis() as u32), format!("OPTIONS → {code}"))),
            Ok(Err(x)) => checks.push(check("téléphone", "Linphone (TLS)", true, Health::Down, None, x.to_string())),
            Err(_) => checks.push(check("téléphone", "Linphone (TLS)", true, Health::Down, None, "pas de réponse en 4 s")),
        }
    }
    let ovh = !s.phone.ovh_login.is_empty() && e.vault.has(names::OVH_SIP_PASSWORD);
    checks.push(check("téléphone", "Ligne OVH de secours", true, if ovh { Health::Ok } else { Health::Off }, None, if ovh { format!("vers {}", s.phone.mobile_to) } else { "non configurée".into() }));
    checks.push(check("téléphone", "Présence", false, Health::Ok, None, if e.presence.is_home() { "là : Alfred parle sur l'appareil actif" } else { "absent : Alfred appelle" }));

    // mémoire et noyau
    let notes = e.notes.list().await.map(|n| n.len()).unwrap_or(0);
    let eps = e.journal.episodes(0).await.map(|n| n.len()).unwrap_or(0);
    checks.push(if crate::browser::available() {
        check("système", "Navigateur d'Alfred", false, Health::Ok, None, crate::browser::installed().map(|p| p.display().to_string()).unwrap_or_else(|| "Chromium téléchargé à la première page".into()))
    } else {
        check("système", "Navigateur d'Alfred", false, Health::Off, None, "indisponible : Chromium absent sur ce serveur")
    });
    checks.push(check("système", "Mémoire d'Alfred", false, Health::Ok, None, format!("{notes} note(s), {eps} résumé(s)")));
    checks.push(check("système", "Noyau", false, Health::Ok, None, format!("version {} · {}", env!("CARGO_PKG_VERSION"), system_detail(&e.settings_path))));
    let upd = e.db.kv_get("update").await.ok().flatten();
    let signed = !akastan_link::update::PUBLIC_KEY.trim().is_empty();
    checks.push(check("système", "Mises à jour signées", false, if upd.is_some() { Health::Warn } else if signed && !s.general.update_url.is_empty() { Health::Ok } else { Health::Off }, None, match upd {
        Some(u) => format!("version {} disponible", u["version"].as_str().unwrap_or("?")),
        None if !signed => "aucune clé de signature livrée".into(),
        None if s.general.update_url.is_empty() => "adresse non réglée".into(),
        None => "à jour".into(),
    }));
    if s.voice.stt_device == "scribe" {
        checks.push(check("voix", "Transcription de l'appareil (Scribe)", true, if e.vault.has(names::ELEVENLABS_API_KEY) { Health::Ok } else { Health::Down }, lat.get("scribe").copied(), "via le noyau, après « Alfred »"));
    }
    // longueur des répliques : cette semaine et la précédente (on vise court)
    let now = chrono::Utc::now();
    let avg = |v: Option<serde_json::Value>| v.and_then(|v| Some((v["mots"].as_u64()? as f64 / v["n"].as_u64().filter(|n| *n > 0)? as f64, v["n"].as_u64()?)));
    let this = avg(e.db.kv_get(&format!("repliques:{}", now.format("%G-S%V"))).await.ok().flatten());
    let last = avg(e.db.kv_get(&format!("repliques:{}", (now - chrono::Duration::days(7)).format("%G-S%V"))).await.ok().flatten());
    if let Some((a, n)) = this {
        let trend = last.map(|(b, _)| format!(" · semaine dernière {b:.0} mots")).unwrap_or_default();
        checks.push(check("voix", "Longueur des réponses", true, if a > 40.0 { Health::Warn } else { Health::Ok }, None, format!("{a:.0} mots en moyenne ({n} réponses){trend}")));
    }
    // fiabilité sur 7 jours : actions d'Alfred réussies du premier coup, erreurs d'outils, cartes refusées
    let r = reliability(e).await;
    if r.total > 0 {
        let pct = |a: usize, b: usize| if b == 0 { 0.0 } else { a as f64 * 100.0 / b as f64 };
        let first = pct(r.executed.saturating_sub(r.corrected), r.total);
        checks.push(check("fiabilité", "Réussies du premier coup", false, if first < 80.0 { Health::Warn } else { Health::Ok }, None, format!("{first:.0} % sur 7 jours ({} actions, {} corrigées aussitôt)", r.total, r.corrected)));
        let fail = pct(r.failed, r.total);
        checks.push(check("fiabilité", "Erreurs d'outils", false, if fail > 10.0 { Health::Warn } else { Health::Ok }, None, format!("{fail:.0} % ({} sur {})", r.failed, r.total)));
        if r.asked > 0 {
            let refused = pct(r.rejected, r.asked);
            checks.push(check("fiabilité", "Cartes refusées", false, if refused > 30.0 { Health::Warn } else { Health::Ok }, None, format!("{refused:.0} % ({} sur {} cartes Valider)", r.rejected, r.asked)));
        }
    }
    let lat_avg = |v: Option<serde_json::Value>| v.and_then(|v| Some(v["ms"].as_u64()? / v["n"].as_u64().filter(|n| *n > 0)?));
    if let Some(ms) = lat_avg(e.db.kv_get(&format!("latence:{}", now.format("%G-S%V"))).await.ok().flatten()) {
        let before = lat_avg(e.db.kv_get(&format!("latence:{}", (now - chrono::Duration::days(7)).format("%G-S%V"))).await.ok().flatten()).map(|b| format!(" · semaine dernière {:.1} s", b as f64 / 1000.0)).unwrap_or_default();
        checks.push(check("fiabilité", "Délai jusqu'au premier mot", true, if ms > 2500 { Health::Warn } else { Health::Ok }, Some(ms as u32), format!("{:.1} s en moyenne cette semaine{before}", ms as f64 / 1000.0)));
    }
    // demandes qu'aucun outil ne permettait, 7 derniers jours (les plus fréquentes d'abord)
    let week = akastan_core::store::now_ms() - 7 * 24 * 3600 * 1000;
    let mut missing: Vec<(String, u64)> = e.db.kv_get(crate::alfred::MISSING).await.ok().flatten().and_then(|v| v.as_array().cloned()).unwrap_or_default().iter()
        .filter(|m| m["le"].as_i64().unwrap_or(0) >= week)
        .filter_map(|m| Some((m["demande"].as_str()?.to_string(), m["n"].as_u64().unwrap_or(1))))
        .collect();
    if !missing.is_empty() {
        missing.sort_by_key(|m| std::cmp::Reverse(m.1));
        let list = missing.iter().take(5).map(|(d, n)| if *n > 1 { format!("{d} (×{n})") } else { d.clone() }).collect::<Vec<_>>().join(" ; ");
        checks.push(check("fiabilité", "Demandes sans outil", false, Health::Ok, None, format!("{} cette semaine : {list}", missing.len())));
    }
    // coûts du cerveau (équivalent API avec l'abonnement Claude)
    let tz = s.tz();
    let m = akastan_core::usage::month(&e.db, tz).await.unwrap_or_default();
    let usd = |v: &serde_json::Value| v["usd"].as_f64().unwrap_or(0.0);
    let tours = |v: &serde_json::Value| v["tours"].as_f64().unwrap_or(0.0) as u64;
    let today = chrono::Utc::now().with_timezone(&tz).format("%Y-%m-%d").to_string();
    let budget = s.brain.monthly_budget_usd;
    let over = budget > 0.0 && usd(&m["total"]) >= budget;
    let month_detail = format!(
        "{:.2} $ · {} tours{}",
        usd(&m["total"]),
        tours(&m["total"]),
        if budget > 0.0 { format!(" · plafond {budget:.0} $ {}", if over { "atteint : veilles suspendues" } else { "" }) } else { String::new() }
    );
    checks.push(check("coûts", "Ce mois-ci", true, if over { Health::Warn } else { Health::Ok }, None, month_detail));
    checks.push(check("coûts", "Aujourd'hui", true, Health::Ok, None, format!("{:.2} $ · {} tours", usd(&m["jours"][&today]), tours(&m["jours"][&today]))));
    if let Some(o) = m["origines"].as_object() {
        let parts: Vec<String> = o.iter().map(|(k, v)| format!("{k} {:.2} $", usd(v))).collect();
        checks.push(check("coûts", "Par origine", true, Health::Ok, None, parts.join(" · ")));
    }
    for w in e.watches.list().await.unwrap_or_default() {
        let slot = &m["veilles"][&w.id[..8]];
        let runs = tours(slot);
        let estimate = if runs > 0 { format!(" · ≈ {:.2} $ par mois", usd(slot) / runs as f64 * w.schedule.runs_per_month()) } else { String::new() };
        let name: String = w.instruction.chars().take(40).collect();
        checks.push(check("coûts", &format!("Veille : {name}"), true, if w.active { Health::Ok } else { Health::Off }, None, format!("{} · {:.2} $ ce mois-ci ({runs} passages){estimate}", w.schedule.label(tz), usd(slot))));
    }
    MedicReport { checks, at: now_ms() }
}

async fn ollama_up(s: &akastan_core::settings::Settings) -> Option<u32> {
    let p = s.provider(&s.brain.local_provider)?;
    let base = p.base_url.trim_end_matches('/').to_string();
    // Ollama : sa version ; serveur compatible OpenAI : la liste des modèles (répond sans clé sur la plupart)
    let path = if p.kind == akastan_core::settings::ProviderKind::Ollama { "/api/version" } else { "/models" };
    let http = akastan_connectors::reqwest::Client::builder().timeout(Duration::from_millis(800)).no_proxy().build().ok()?;
    let t0 = Instant::now();
    http.get(format!("{base}{path}")).send().await.ok().filter(|r| r.status().is_success() || r.status().as_u16() == 401).map(|_| t0.elapsed().as_millis() as u32)
}

/// Modèles proposés par un fournisseur (son API) : `GET /models` (compatible OpenAI) ou `/api/tags` (Ollama).
pub async fn provider_models(p: &akastan_core::settings::Provider, key: Option<String>) -> Result<Vec<String>, String> {
    use akastan_core::settings::ProviderKind;
    let base = if p.kind == ProviderKind::Anthropic && p.base_url.trim().is_empty() { akastan_core::anthropic::DEFAULT_URL } else { p.base_url.trim_end_matches('/') };
    let (url, field, name) = match p.kind {
        ProviderKind::Ollama => (format!("{base}/api/tags"), "models", "name"),
        ProviderKind::OpenAi | ProviderKind::Anthropic => (format!("{base}/models"), "data", "id"),
        ProviderKind::ClaudeCli if akastan_brain::claude::find_claude().is_none() => return Err("programme claude absent du serveur".into()),
        ProviderKind::ClaudeCli => return Ok(vec!["claude-opus-5-5".into(), "claude-sonnet-5-5".into(), "claude-haiku-5-5".into()]),
    };
    let http = akastan_connectors::reqwest::Client::builder().timeout(Duration::from_secs(10)).build().map_err(|e| e.to_string())?;
    let mut req = http.get(url);
    if let Some(k) = key.filter(|k| !k.is_empty()) {
        // Anthropic lit `x-api-key` ; les autres, `Authorization`
        req = if p.kind == ProviderKind::Anthropic { req.header("x-api-key", k).header("anthropic-version", akastan_core::anthropic::API_VERSION) } else { req.bearer_auth(k) };
    }
    let r = req.send().await.map_err(|e| format!("fournisseur injoignable : {e}"))?;
    match r.status().as_u16() {
        401 | 403 => return Err("clé refusée par le fournisseur (enregistrez-la d'abord)".into()),
        s if s >= 400 => return Err(format!("le fournisseur répond {s}")),
        _ => {}
    }
    let v: serde_json::Value = r.json().await.map_err(|e| e.to_string())?;
    let mut out: Vec<String> = v[field].as_array().into_iter().flatten().filter_map(|m| m[name].as_str().map(String::from)).collect();
    out.sort();
    out.dedup();
    if out.is_empty() {
        return Err("aucun modèle annoncé : saisissez son identifiant".into());
    }
    Ok(out)
}

/// Mémoire du noyau et place libre sur son disque.
fn system_detail(path: &std::path::Path) -> String {
    #[cfg(unix)]
    {
        let mut parts = Vec::new();
        // SAFETY : structures remplies par le système, lues ensuite.
        unsafe {
            let mut ru: libc::rusage = std::mem::zeroed();
            if libc::getrusage(libc::RUSAGE_SELF, &mut ru) == 0 {
                let kb = if cfg!(target_os = "macos") { ru.ru_maxrss / 1024 } else { ru.ru_maxrss };
                parts.push(format!("mémoire (pic) {} Mo", kb / 1024));
            }
            let dir = path.parent().unwrap_or(path);
            if let Ok(c) = std::ffi::CString::new(dir.to_string_lossy().as_bytes()) {
                let mut st: libc::statvfs = std::mem::zeroed();
                if libc::statvfs(c.as_ptr(), &mut st) == 0 {
                    let free = st.f_bavail as u64 * st.f_frsize as u64;
                    parts.push(format!("disque libre {} Go", free / 1_000_000_000));
                }
            }
        }
        parts.join(" · ")
    }
    #[cfg(not(unix))]
    {
        let _ = path;
        String::new()
    }
}

/// Sortie muette qui note l'arrivée du premier son.
struct Probe {
    t0: Instant,
    first: AtomicU64,
}

impl AudioOut for Probe {
    fn push(&self, samples: &[f32], _rate: u32) {
        if !samples.is_empty() {
            let _ = self.first.compare_exchange(0, self.t0.elapsed().as_millis() as u64 + 1, Ordering::Relaxed, Ordering::Relaxed);
        }
    }
    fn flush(&self) {}
    fn pending_secs(&self) -> f32 {
        0.0
    }
    fn level(&self) -> f32 {
        0.0
    }
}

/// Essai d'un besoin depuis l'assistant ou Alfred Medic.
pub async fn try_need(hub: &Arc<Hub>, need: &str) -> Result<Response, String> {
    let e = &hub.engine;
    let tried = |ok: bool, ms: u128, detail: String| Ok(Response::Tried { ok, latency_ms: ms as u32, detail });
    match need {
        "cerveau" => {
            let t0 = Instant::now();
            let (mut session, _tools) = (e.opener(true, String::new()))().await?;
            let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<String>();
            let r = session.say("[Consigne d'Akastan] Essai de liaison : réponds seulement « Je suis prêt. »", tx, Default::default()).await;
            let mut text = String::new();
            let mut first = None;
            while let Some(t) = rx.recv().await {
                first.get_or_insert_with(|| t0.elapsed().as_millis());
                text.push_str(&t);
            }
            session.close().await;
            match r {
                Ok(()) => tried(!text.trim().is_empty(), first.unwrap_or(0), format!("« {} »", text.trim())),
                Err(x) => tried(false, 0, x.to_string()),
            }
        }
        "voix" => {
            let tts = e.tts().await?;
            let probe = Probe { t0: Instant::now(), first: AtomicU64::new(0) };
            let r = tts.speak("Bonjour, je suis Alfred.", &probe, &Default::default()).await;
            let ms = probe.first.load(Ordering::Relaxed).saturating_sub(1) as u128;
            e.latency.lock().await.insert("voice_first_audio", ms as u32);
            match r {
                Ok(()) => tried(ms > 0, ms, "première syllabe reçue".into()),
                Err(x) => tried(false, 0, x.to_string()),
            }
        }
        "linphone" => {
            let t0 = Instant::now();
            match akastan_voice::sip::probe_linphone().await {
                Ok(code) => tried(code == 200, t0.elapsed().as_millis(), format!("OPTIONS → {code}")),
                Err(x) => tried(false, 0, x.to_string()),
            }
        }
        "ollama" => {
            let t0 = Instant::now();
            let ok = e.ollama.ensure().await;
            tried(ok, t0.elapsed().as_millis(), if ok { "Ollama répond".into() } else { "Ollama introuvable (installez-le sur le noyau)".into() })
        }
        "gmail" => {
            let s = e.settings.read().await.clone();
            let pw = e.vault.get(names::GMAIL_APP_PASSWORD).ok_or("mot de passe d'application manquant")?;
            if s.mail.gmail_address.is_empty() {
                return Err("adresse Gmail manquante".into());
            }
            let t0 = Instant::now();
            let g = akastan_connectors::gmail::Gmail::new(&s.mail.gmail_address, pw, s.mail.standard_senders.clone());
            match tokio::time::timeout(Duration::from_secs(20), g.search("in:inbox", 1)).await {
                Ok(Ok(_)) => tried(true, t0.elapsed().as_millis(), "connexion IMAP réussie".into()),
                Ok(Err(x)) => tried(false, 0, x.to_string()),
                Err(_) => tried(false, 0, "pas de réponse de Gmail en 20 s".into()),
            }
        }
        "internet" => {
            let w = e.web.clone();
            let t0 = Instant::now();
            if w.can_search() {
                match w.search("météo Lyon").await {
                    Ok(v) => tried(true, t0.elapsed().as_millis(), format!("{} résultat(s)", v.as_array().map_or(0, Vec::len))),
                    Err(x) => tried(false, 0, x.to_string()),
                }
            } else {
                match w.read("https://fr.wikipedia.org/wiki/Lyon").await {
                    Ok(_) => tried(true, t0.elapsed().as_millis(), "lecture de pages : ok ; recherche : aucune clé".into()),
                    Err(x) => tried(false, 0, x.to_string()),
                }
            }
        }
        "marches" => {
            let s = e.settings.read().await.clone();
            let sym = s.markets.watchlist.first().cloned().unwrap_or_else(|| "^FCHI".into());
            let m = akastan_connectors::markets::Markets::new(akastan_connectors::http_client(), vec![sym.clone()], 5.0);
            let t0 = Instant::now();
            match m.quote(&sym).await {
                Ok(q) => tried(true, t0.elapsed().as_millis(), format!("{} {:.2} {} ({:+.1} %)", q.name, q.price, q.currency, q.change_pct())),
                Err(x) => tried(false, 0, x.to_string()),
            }
        }
        other if other.starts_with("mcp:") => {
            let name = &other[4..];
            let server = e.settings.read().await.mcp.iter().find(|m| m.name == name).cloned().ok_or("serveur inconnu (enregistrez d'abord)")?;
            let t0 = Instant::now();
            let r = tokio::time::timeout(Duration::from_secs(30), async {
                let c = akastan_brain::mcp::McpClient::connect(&server, &e.vault).await?;
                c.list_tools().await
            })
            .await;
            let ms = t0.elapsed().as_millis() as u32;
            match r {
                Ok(Ok(tools)) => {
                    e.mcp.record(name, Ok(tools.len()), ms).await;
                    tried(true, t0.elapsed().as_millis(), format!("{} outil(s) : {}", tools.len(), tools.iter().take(4).map(|t| t.name.as_str()).collect::<Vec<_>>().join(", ")))
                }
                Ok(Err(x)) => {
                    e.mcp.record(name, Err(x.to_string()), ms).await;
                    tried(false, 0, x.to_string())
                }
                Err(_) => {
                    e.mcp.record(name, Err("pas de réponse en 30 s".into()), ms).await;
                    tried(false, 0, "pas de réponse en 30 s".into())
                }
            }
        }
        other if other.starts_with("fournisseur:") => {
            let id = &other[12..];
            let provider = e.settings.read().await.providers.iter().find(|p| p.id == id).cloned().ok_or("fournisseur inconnu (enregistrez d'abord)")?;
            let t0 = Instant::now();
            let mut session = akastan_brain::open(&provider, &e.vault, akastan_brain::persona::PERSONA.into(), akastan_brain::tools::ToolBox::new(Vec::new())).await.map_err(|x| x.to_string())?;
            let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<String>();
            let r = session.say("Essai de liaison : réponds seulement « Je suis prêt. »", tx, Default::default()).await;
            let mut text = String::new();
            let mut first = None;
            while let Some(t) = rx.recv().await {
                first.get_or_insert_with(|| t0.elapsed().as_millis());
                text.push_str(&t);
            }
            session.close().await;
            match r {
                Ok(()) => tried(!text.trim().is_empty(), first.unwrap_or(0), format!("« {} »", text.trim())),
                Err(x) => tried(false, 0, x.to_string()),
            }
        }
        other => Err(format!("essai inconnu : {other}")),
    }
}

#[derive(Default, Debug, PartialEq)]
struct Reliability {
    total: usize,
    executed: usize,
    failed: usize,
    /// Cartes Valider montrées, et refusées.
    asked: usize,
    rejected: usize,
    /// Actions refaites aussitôt avec une autre valeur.
    corrected: usize,
}

/// Actions demandées par Alfred ces 7 derniers jours (une ligne par action : nom, paramètres, statut, carte
/// montrée, instant).
async fn reliability(e: &crate::engine::Engine) -> Reliability {
    let since = now_ms() - 7 * 24 * 3600 * 1000;
    let rows = e
        .db
        .call(move |c| {
            let mut st = c.prepare("SELECT name, params, status, expires_at IS NOT NULL, created_at FROM pending_actions WHERE origin = 'alfred' AND created_at > ?1 ORDER BY created_at")?;
            let r = st
                .query_map([since], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?, r.get::<_, bool>(3)?, r.get::<_, i64>(4)?)))?
                .filter_map(|x| x.ok())
                .collect::<Vec<_>>();
            Ok(r)
        })
        .await
        .unwrap_or_default();
    tally(&rows, |n| e.actions.registry().get(n).is_ok_and(|s| !s.read_only))
}

fn tally(rows: &[(String, String, String, bool, i64)], writes: impl Fn(&str) -> bool) -> Reliability {
    let mut r = Reliability { total: rows.iter().filter(|x| x.2 != "pending").count(), ..Default::default() };
    for (_, _, status, asked, _) in rows {
        match status.as_str() {
            "executed" => r.executed += 1,
            "failed" => r.failed += 1,
            "rejected" => r.rejected += 1,
            _ => {}
        }
        if *asked {
            r.asked += 1;
        }
    }
    let seq: Vec<(String, serde_json::Value, i64)> = rows.iter().filter(|x| writes(&x.0)).filter_map(|(n, p, _, _, t)| Some((n.clone(), serde_json::from_str(p).ok()?, *t))).collect();
    r.corrected = crate::corrections::value_corrections(&seq).len();
    r
}

#[cfg(test)]
mod gmail_tests {
    use akastan_connectors::gmail::{WatchHealth, WatchState};

    /// Medic distingue l'écoute, la reconnexion (passagère) et le refus d'accès (à relier).
    #[test]
    fn gmail_watch_states() {
        let w = |state, failures, error: &str| WatchHealth { state, since_ms: 0, latency_ms: Some(420), failures, error: error.into() };
        let (h, lat, _) = super::gmail_watch(&w(WatchState::Watching, 0, ""));
        assert_eq!((h, lat), (super::Health::Ok, Some(420)));
        let (h, _, d) = super::gmail_watch(&w(WatchState::Retrying, 3, "connexion fermée"));
        assert!(h == super::Health::Warn && d.contains("essai 3") && d.contains("connexion fermée"), "{d}");
        let (h, _, d) = super::gmail_watch(&w(WatchState::Denied, 0, ""));
        assert!(h == super::Health::Down && d.contains("reliez Gmail"), "{d}");
    }
}

#[cfg(test)]
mod reliability_tests {
    #[test]
    fn counts_outcomes_and_corrections() {
        let row = |n: &str, p: &str, st: &str, asked: bool, t: i64| (n.to_string(), p.to_string(), st.to_string(), asked, t);
        let rows = vec![
            row("calendar.ajouter", r#"{"titre":"Dentiste","debut":"14:00"}"#, "executed", false, 0),
            row("calendar.ajouter", r#"{"titre":"Dentiste","debut":"15:00"}"#, "executed", false, 60_000),
            row("gmail.send", r#"{"to":"a"}"#, "rejected", true, 120_000),
            row("web.lire", r#"{"url":"x"}"#, "failed", false, 130_000),
            row("gmail.send", r#"{"to":"b"}"#, "pending", true, 140_000),
        ];
        let r = super::tally(&rows, |n| n != "web.lire");
        assert_eq!(r, super::Reliability { total: 4, executed: 2, failed: 1, asked: 2, rejected: 1, corrected: 1 });
    }
}
