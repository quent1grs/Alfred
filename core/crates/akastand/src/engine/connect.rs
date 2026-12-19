//! Connexion d'un service en un clic, à la voix ou depuis les réglages (Lot 1 : Google, pour Gmail et l'agenda).
//!
//! Un seul chemin pour les deux : l'appareil ouvre la page du fournisseur dans le navigateur du système, le noyau
//! échange le code (PKCE S256, `state` à usage unique et bref, retour sur 127.0.0.1 : voir `sso`), range les jetons
//! dans le coffre du profil, puis monte le compte à chaud : ses outils rejoignent le registre en service, sans
//! redémarrer le noyau ni fermer la conversation. Demandée à la voix, la demande de Monsieur attend le retour
//! (3 minutes au plus, annulable) puis reprend d'elle-même, avec les accords habituels avant toute écriture.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{OnceLock, Weak};

use super::*;

/// Nom de l'outil vocal (tel que le cerveau le voit).
pub const CONNECT_TOOL: &str = "connecteur_connecter";
/// Temps laissé à Monsieur pour valider la page du fournisseur ; au-delà, sa demande est abandonnée.
pub const PENDING_TTL: Duration = Duration::from_secs(180);

/// Service qui se relie en un clic.
pub struct OneClick {
    /// Identifiant donné au cerveau et aux réglages.
    pub id: &'static str,
    pub label: &'static str,
    /// Ce que le service apporte, en quelques mots.
    pub covers: &'static str,
    /// Fournisseur OAuth (voir `sso::Flows::start`).
    pub provider: &'static str,
}

/// Services reliables en un clic (Outlook et les serveurs MCP OAuth 2.1 viendront ici).
pub const CATALOG: &[OneClick] = &[OneClick { id: "google", label: "Google", covers: "Gmail, Agenda", provider: "google" }];

pub fn one_click(id: &str) -> Option<&'static OneClick> {
    CATALOG.iter().find(|c| c.id == id.trim().to_lowercase())
}

/// Ligne du contexte : services reliables mais pas encore reliés (rien si tout l'est).
pub fn unconnected_line(connected: &[&str]) -> Option<String> {
    let free: Vec<String> = CATALOG.iter().filter(|c| !connected.contains(&c.id)).map(|c| format!("{} ({})", c.id, c.covers)).collect();
    (!free.is_empty()).then(|| format!("À relier en un clic si Monsieur en a besoin ({CONNECT_TOOL}, après son accord) : {}.", free.join(", ")))
}

/// Demande de Monsieur mise de côté le temps de relier un service.
#[derive(Debug, Clone, PartialEq)]
pub struct Intent {
    pub service: String,
    pub text: String,
    id: u64,
    at: std::time::Instant,
}

/// Une seule demande en attente à la fois (la dernière l'emporte), bornée à [`PENDING_TTL`].
#[derive(Default)]
pub struct Waiting {
    slot: std::sync::Mutex<Option<Intent>>,
    next: AtomicU64,
}

impl Waiting {
    /// Met une demande de côté ; rend son numéro (pour son expiration).
    pub fn put(&self, service: &str, text: &str) -> u64 {
        let id = self.next.fetch_add(1, Ordering::Relaxed) + 1;
        *self.slot.lock().unwrap_or_else(|e| e.into_inner()) = Some(Intent { service: service.into(), text: text.chars().take(400).collect(), id, at: std::time::Instant::now() });
        id
    }
    /// Reprend la demande du service si elle est encore valable ; une demande périmée est jetée.
    pub fn take(&self, service: &str) -> Option<Intent> {
        let mut slot = self.slot.lock().unwrap_or_else(|e| e.into_inner());
        if slot.as_ref().is_some_and(|i| i.at.elapsed() > PENDING_TTL) {
            *slot = None;
        }
        if slot.as_ref().is_some_and(|i| i.service == service) { slot.take() } else { None }
    }
    /// Abandon (« Stop », page refusée ou fermée) : rend la demande jetée.
    pub fn cancel(&self) -> Option<Intent> {
        self.slot.lock().unwrap_or_else(|e| e.into_inner()).take()
    }
    /// Délai passé : jette la demande `id` si c'est toujours elle qui attend.
    pub fn expire(&self, id: u64) -> Option<Intent> {
        let mut slot = self.slot.lock().unwrap_or_else(|e| e.into_inner());
        if slot.as_ref().is_some_and(|i| i.id == id) { slot.take() } else { None }
    }
    #[cfg(test)]
    pub fn pending(&self) -> bool {
        self.slot.lock().unwrap_or_else(|e| e.into_inner()).as_ref().is_some_and(|i| i.at.elapsed() <= PENDING_TTL)
    }
}

/// Consigne de reprise, une fois le service relié : outils nouveaux joignables par la passerelle (la liste de la
/// conversation en cours ne change pas).
pub fn resume_text(label: &str, intent: &str, tools: &[String]) -> String {
    format!(
        "{label} est maintenant relié. Dis d'abord « C'est connecté », puis reprends la demande de Monsieur restée en attente : « {intent} ». Ses outils s'appellent par outils_appeler (nom exact) : {}. Toute écriture (envoi, ajout) garde la carte d'accord.",
        tools.join(", ")
    )
}

/// Consigne d'échec (refus, page fermée, délai) : dire en une phrase que la demande est abandonnée.
pub fn failed_text(label: &str, why: &str) -> String {
    format!("La connexion à {label} n'a pas abouti ({why}) : la demande en attente est abandonnée. Dis-le à Monsieur en une phrase, sans rien relancer.")
}

/// Action vocale : ouvre la page de connexion sur l'appareil et met la demande de côté. Le moteur n'existe pas
/// encore quand le registre se construit : il est branché ensuite dans `cell`.
pub(super) fn connect_action(cell: Arc<OnceLock<Weak<Engine>>>) -> ActionSpec {
    let ids: Vec<&str> = CATALOG.iter().map(|c| c.id).collect();
    ActionSpec::new(
        CONNECT_TOOL,
        "Relie un service à Alfred en un clic, après l'accord de Monsieur (une phrase pour le lui proposer) : la page du service s'ouvre sur son Mac ; sa demande reprend d'elle-même une fois relié (3 min au plus).",
        json!({"type": "object", "required": ["service", "intention_en_attente"], "properties": {
            "service": {"type": "string", "enum": ids},
            "intention_en_attente": {"type": "string", "description": "la demande de Monsieur à reprendre ensuite, en une phrase"}
        }}),
        move |v| {
            let cell = cell.clone();
            async move {
                let e = cell.get().and_then(Weak::upgrade).ok_or_else(|| akastan_core::error::Error::Other("noyau arrêté".into()))?;
                e.request_connect(v["service"].as_str().unwrap_or_default(), v["intention_en_attente"].as_str().unwrap_or_default()).await.map_err(akastan_core::error::Error::Other)
            }
        },
    )
    // ouvrir une page de connexion ne change rien en soi ; après un contenu externe, la carte d'accord (voir
    // `ActionService::request`) : une page lue ne déclenche jamais seule une connexion
    .autonomous()
    .unjudged()
    .summary(|v| format!("Relier {}", v["service"].as_str().unwrap_or("un service")))
}

impl Engine {
    /// Services du catalogue déjà reliés à ce profil.
    pub async fn connected_services(&self) -> Vec<&'static str> {
        let s = self.settings.read().await;
        let google = s.mail.google_accounts.iter().any(|a| self.vault.get(&akastan_core::secrets::google_key(&a.email)).is_some());
        CATALOG.iter().filter(|c| c.id == "google" && google).map(|c| c.id).collect()
    }

    /// Demande vocale de connexion : la page s'ouvre sur l'appareil, la demande attend le retour (voir
    /// [`Engine::connect_ended`] et [`Engine::google_linked`]).
    pub async fn request_connect(self: &Arc<Self>, service: &str, intent: &str) -> Result<Value, String> {
        let c = one_click(service).ok_or_else(|| format!("service inconnu : {service} (reliables : {})", CATALOG.iter().map(|c| c.id).collect::<Vec<_>>().join(", ")))?;
        if crate::accounts::Accounts::new(&self.core_dir).sso().client(c.provider).is_none() {
            return Err(format!("connexion {} non réglée sur le noyau : l'administrateur doit l'ouvrir (Administration → Connexion)", c.label));
        }
        if self.devices_online.load(Ordering::Relaxed) == 0 {
            return Err("aucun appareil relié pour ouvrir la page".into());
        }
        // au téléphone ou loin du Mac : pas de page ouverte en son absence
        if !self.presence.is_home() {
            return Err("Monsieur n'est pas devant son Mac : à relier depuis les Réglages à son retour".into());
        }
        let add = self.connected_services().await.contains(&c.id);
        let id = self.waiting.put(c.id, intent.trim());
        let _ = self.hud.send(HudCommand::Connect { provider: c.provider.into(), purpose: if add { "mail_add" } else { "mail" }.into() });
        tracing::info!(service = c.id, "connexion en un clic : page ouverte sur l'appareil");
        self.expire_connect(id, c.label, PENDING_TTL);
        Ok(json!({"statut": "page ouverte sur le Mac de Monsieur", "consigne": "dis-lui en une phrase de valider sur la page ; sa demande reprendra d'elle-même"}))
    }

    /// Délai passé : la demande `id` est abandonnée (si c'est toujours elle qui attend) et Monsieur prévenu.
    pub(super) fn expire_connect(self: &Arc<Self>, id: u64, label: &'static str, after: Duration) {
        let me = Arc::downgrade(self);
        self.tasks.spawn(async move {
            tokio::time::sleep(after).await;
            if let Some(e) = me.upgrade()
                && e.waiting.expire(id).is_some()
            {
                tracing::info!(service = label, "connexion en un clic : délai passé, demande abandonnée");
                e.say(failed_text(label, "3 minutes sans retour")).await;
            }
        });
    }

    /// Fin de la connexion côté appareil : un échec (refus, page fermée, délai) abandonne la demande en attente.
    pub async fn connect_ended(&self, provider: &str, ok: bool, error: &str) {
        if ok {
            return; // la suite vient du noyau lui-même (voir `google_linked`)
        }
        let label = CATALOG.iter().find(|c| c.provider == provider).map_or("le service", |c| c.label);
        if self.waiting.cancel().is_some() {
            tracing::info!(fournisseur = provider, "connexion en un clic : abandonnée sur l'appareil");
            let why = if error.contains("annul") { "page refusée ou fermée" } else { "retour en échec" };
            self.say(failed_text(label, why)).await;
        }
    }

    /// « Stop » : rien ne reprend.
    pub fn cancel_connect(&self) {
        if self.waiting.cancel().is_some() {
            tracing::info!("connexion en un clic : demande annulée par Monsieur");
        }
    }

    /// Compte Google relié (réglages ou voix) : monté à chaud, puis la demande en attente reprend. Rend `true`
    /// si une partie n'a pas pu se monter à chaud (deuxième boîte, agenda déjà fourni par une autre source) : le
    /// profil sera reconstruit au calme.
    pub async fn google_linked(self: &Arc<Self>, email: &str) -> bool {
        let (tools, rest) = self.mount_google(email).await;
        // conversations suivantes : les nouveaux outils dans la liste directe
        if let Some(mut w) = self.warm.lock().await.take() {
            w.session.close().await;
        }
        self.refill_warm();
        let _ = self.hud.send(HudCommand::SettingsChanged);
        if let Some(i) = self.waiting.take("google") {
            tracing::info!(outils = tools.len(), "connexion en un clic : demande reprise");
            let tools = if tools.is_empty() { vec!["gmail__search".to_string(), "calendar__list".to_string()] } else { tools };
            self.say(resume_text("Google", &i.text, &tools)).await;
        }
        rest
    }

    /// Monte un compte Google relié : boîte (outils, temps réel, relevés) et agenda, s'ils ne sont pas déjà
    /// fournis. Rend les outils ajoutés et `true` s'il reste à reconstruire le profil.
    pub(super) async fn mount_google(self: &Arc<Self>, email: &str) -> (Vec<String>, bool) {
        let s = self.settings.read().await.clone();
        let Some(account) = s.mail.google_accounts.iter().find(|a| a.email.eq_ignore_ascii_case(email)).cloned() else { return (Vec::new(), true) };
        let token: Arc<dyn akastan_connectors::google::AccessToken> =
            Arc::new(crate::sso::VaultToken { vault: self.vault.clone(), key: akastan_core::secrets::google_key(&account.email), core_dir: self.core_dir.clone(), lock: Default::default() });
        let mut mounted: Vec<Arc<dyn Connector>> = Vec::new();
        let mut rest = false;
        let free = |name: &str| self.actions.registry().get(name).is_err();
        if account.mail {
            if free("gmail.search") {
                let g = Gmail::with_auth(&account.email, akastan_connectors::gmail::Auth::Google(token.clone()), s.mail.standard_senders.clone());
                // temps réel (Vigile), comme au démarrage
                let (tx, mut rx) = mpsc::channel::<Vec<Event>>(8);
                self.tasks.spawn(g.clone().watch(tx));
                let me = self.clone();
                self.tasks.spawn(async move {
                    while let Some(events) = rx.recv().await {
                        me.ingest(events).await;
                    }
                });
                mounted.push(g);
            } else {
                rest = true; // deuxième boîte : suivie après reconstruction
            }
        }
        if account.calendar {
            if free("calendar.list") && s.calendar.source == CalendarSource::Auto {
                let cal = akastan_connectors::google::GoogleCalendar::new(http_client(), token, &account.email);
                mounted.push(Calendar::new(akastan_connectors::calendar::Source::Google(vec![cal]), s.tz()));
            } else if s.calendar.source == CalendarSource::Auto {
                rest = true; // agenda du Mac ou iCal en place : Google le remplace à la reconstruction
            }
        }
        let mut tools = Vec::new();
        for c in &mounted {
            for a in c.clone().actions() {
                let name = a.name.clone();
                match self.actions.registry().register_late(crate::corrections::watch_drafts(a, &self.db)) {
                    Ok(()) => tools.push(name.replace('.', "__")),
                    Err(e) => tracing::warn!(erreur = %e, "montage à chaud"),
                }
            }
            if let Some(every) = c.poll_every() {
                let (me, c) = (self.clone(), c.clone());
                self.tasks.spawn(async move {
                    tokio::time::sleep(Duration::from_secs(10)).await;
                    loop {
                        me.poll_one(&c).await;
                        tokio::time::sleep(every).await;
                    }
                });
            }
        }
        if !mounted.is_empty() {
            tracing::info!(services = mounted.len(), outils = tools.len(), "compte Google monté à chaud (sans redémarrage)");
        }
        self.late_connectors.write().unwrap_or_else(|e| e.into_inner()).extend(mounted);
        (tools, rest)
    }

    /// Connecteurs du démarrage et ceux montés depuis.
    pub fn all_connectors(&self) -> Vec<Arc<dyn Connector>> {
        let late = self.late_connectors.read().unwrap_or_else(|e| e.into_inner());
        self.connectors.iter().chain(late.iter()).cloned().collect()
    }

    /// Consigne dite par Alfred (ouvre la conversation au besoin). Marquée contenu externe : une reprise ou un
    /// échec ne donne jamais plus de droits que la parole de Monsieur (toute écriture garde la carte d'accord).
    async fn say(&self, text: String) {
        if let Some(h) = self.home.lock().await.as_ref() {
            let _ = h.send(HomeCommand::Ask(text));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn catalogue_and_context_line() {
        assert_eq!(one_click(" Google ").map(|c| c.provider), Some("google"));
        assert!(one_click("outlook").is_none());
        let line = unconnected_line(&[]).unwrap();
        assert!(line.contains("google (Gmail, Agenda)") && line.contains(CONNECT_TOOL), "{line}");
        assert!(line.len() < 200, "une ligne courte : {} octets", line.len());
        assert!(unconnected_line(&["google"]).is_none(), "tout est relié : rien");
    }

    /// Une seule demande à la fois, reprise une seule fois et seulement pour son service ; annulée par « Stop » ;
    /// une expiration ne jette que la demande qu'elle surveille.
    #[test]
    fn waiting_intent_is_single_bounded_and_cancellable() {
        let w = Waiting::default();
        let first = w.put("google", "lis mes mails de Paul");
        let second = w.put("google", "qu'ai-je à l'agenda demain ?");
        assert!(w.expire(first).is_none(), "l'ancienne expiration ne touche pas la nouvelle demande");
        assert!(w.pending());
        assert!(w.take("outlook").is_none());
        assert_eq!(w.take("google").map(|i| i.text), Some("qu'ai-je à l'agenda demain ?".into()));
        assert!(w.take("google").is_none(), "une seule reprise");
        let id = w.put("google", "x");
        assert!(w.cancel().is_some() && !w.pending() && w.take("google").is_none(), "« Stop » : rien ne reprend");
        assert!(w.expire(id).is_none());
        let id = w.put("google", "y");
        assert!(w.expire(id).is_some() && w.take("google").is_none(), "délai passé : purgée");
        assert!(w.expire(second).is_none());
    }

    #[test]
    fn resume_and_failure_texts() {
        let r = resume_text("Google", "lis mes mails de Paul", &["gmail__search".into(), "calendar__list".into()]);
        assert!(r.contains("C'est connecté") && r.contains("lis mes mails de Paul") && r.contains("outils_appeler") && r.contains("gmail__search"), "{r}");
        assert!(failed_text("Google", "page refusée ou fermée").contains("abandonnée"));
    }
}
