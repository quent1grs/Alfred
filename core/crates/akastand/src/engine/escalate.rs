//! Escalade des alertes (maison : voix + HUD ; absent : téléphone) et validations des actions préparées.

use super::*;

/// Validation demandée : carte de confirmation dans le HUD.
pub(super) struct HudApprovals(pub(super) mpsc::UnboundedSender<HudCommand>);

impl ApprovalNotifier for HudApprovals {
    fn ask(&self, id: &str, summary: &str) {
        let _ = self.0.send(HudCommand::Confirm(Confirm { action_id: id.into(), text: summary.into(), lasting: false, detail: String::new() }));
    }
    fn ask_prepared(&self, id: &str, summary: &str, detail: &str) {
        let _ = self.0.send(HudCommand::Confirm(Confirm { action_id: id.into(), text: summary.into(), lasting: true, detail: detail.into() }));
    }
    fn done(&self, id: &str) {
        let _ = self.0.send(HudCommand::ConfirmDone(id.into()));
    }
}

/// Actions préparées en attente, avec l'alerte d'origine (remise au briefing si Monsieur dit « plus tard »).
pub(super) type Prepared = Arc<std::sync::Mutex<std::collections::HashMap<String, Alert>>>;

/// Mise de côté d'une action préparée (« plus tard », carte expirée) : la carte se retire, le point repasse au
/// briefing. Rien n'est perdu, rien n'est exécuté.
pub(super) async fn set_aside(actions: &ActionService, db: &Db, prepared: &Prepared, id: &str, via: &str) {
    if !actions.set_aside(id, via).await.unwrap_or(false) {
        return;
    }
    let Some(mut a) = prepared.lock().unwrap().remove(id) else { return };
    if let Some(p) = &a.prepared {
        a.title = format!("À valider : {}", p.summary);
    }
    a.level = Level::Briefing;
    if let Err(e) = akastan_core::pipeline::record_feed(db, &a).await {
        tracing::warn!(erreur = %e, "remise au briefing");
    }
    tracing::info!(via, "action préparée remise au briefing");
}

/// Escalade selon la présence.
pub(super) struct Escalate {
    pub(super) actions: ActionService,
    pub(super) db: Db,
    pub(super) prepared: Prepared,
    pub(super) hud: mpsc::UnboundedSender<HudCommand>,
    /// Les dernières alertes émises, pour la conversation qui suit (« Lequel ? »).
    pub(super) recent: akastan_core::proactive::RecentAlerts,
    pub(super) home: Arc<Mutex<Option<mpsc::UnboundedSender<HomeCommand>>>>,
    pub(super) phone: Arc<crate::phone::Phone>,
    pub(super) settings: Arc<RwLock<Settings>>,
}

/// Monsieur est devant le Mac (clavier ou souris il y a moins de 2 min) ou en mode open space : une alerte
/// proactive ou une action préparée reste une carte silencieuse du HUD, sans un mot. Alfred répond toujours à
/// voix haute dès que Monsieur lui parle.
pub(super) async fn silent_cards(settings: &RwLock<Settings>) -> bool {
    settings.read().await.voice.open_space || crate::attention::at_desk()
}

/// Consigne proactive (briefing, fiche avant un rendez-vous) : dite à voix haute, ou montrée en carte silencieuse
/// quand Monsieur est devant le Mac ou en open space.
pub(super) async fn quiet_or_spoken(settings: &RwLock<Settings>, prompt: String, title: &str) -> HomeCommand {
    if silent_cards(settings).await {
        tracing::info!(quoi = title, "consigne proactive en carte silencieuse");
        HomeCommand::AskQuiet { prompt, title: title.into() }
    } else {
        HomeCommand::Ask(prompt)
    }
}

impl Escalate {
    /// La phrase de l'alerte, sauf si elle doit rester une carte silencieuse.
    async fn announce(&self, urgent: bool, summary: String) {
        if silent_cards(&self.settings).await {
            tracing::info!(urgent, "alerte en carte silencieuse (Monsieur devant le Mac ou open space)");
            return;
        }
        if let Some(h) = self.home.lock().await.as_ref() {
            let _ = h.send(HomeCommand::Alert { urgent, summary });
        }
    }

    /// Carte d'alerte + tampon des alertes récentes + annonce concrète ; `urgent` : phrase d'excuse en tête.
    async fn show(&self, a: &Alert, urgent: bool, meta: &str) {
        let kind = match a.source.as_str() {
            "gmail" => CardKind::Mail,
            "calendar" => CardKind::Agenda,
            "bank" => CardKind::Finance,
            "github" => CardKind::Github,
            _ => CardKind::Alert,
        };
        // une demi-phrase concrète, jamais « un point mérite votre attention »
        let summary = a.spoken();
        // type de l'alerte retenu : les gestes sur sa carte apprennent ce qui lasse Monsieur
        let _ = akastan_core::indifference::shown(&self.db, a).await;
        // action déjà prête : une seule carte « Confirmer » (pas d'alerte en plus), une phrase à voix haute
        if let Some(p) = &a.prepared {
            // autonomie accordée par Monsieur pour ce type d'action et cette personne : fait, sans carte à valider
            if akastan_core::autonomy::allowed(&self.db, &p.action, &p.params).await {
                match self.actions.run_granted(&p.action, p.params.clone()).await {
                    Ok(o) if o.status == akastan_core::actions::Status::Executed => {
                        let done = format!("{} : c'est fait", crate::remote_home::lower_first(&p.summary));
                        let _ = self.hud.send(HudCommand::Show(Card::new(format!("fait-{}", a.topic), kind, a.title.clone()).meta("fait seul").rows(vec![Row::text(p.summary.clone())])));
                        self.recent.push(a, &summary, Some(done.clone())).await;
                        self.announce(urgent, format!("{summary} ; {done}")).await;
                        return;
                    }
                    // échec : on retombe sur la carte à valider
                    _ => tracing::warn!(action = %p.action, "action autonome en échec : soumise à Monsieur"),
                }
            }
            let now = Utc::now();
            let until = a.details["echeance"].as_str().and_then(|d| chrono::DateTime::parse_from_rfc3339(d).ok()).map(|d| d.with_timezone(&Utc));
            let ttl = until.map(|u| (u - now).clamp(chrono::Duration::minutes(2), PREPARED_TTL)).unwrap_or(PREPARED_TTL);
            match self.actions.request_prepared(&p.action, p.params.clone(), &p.detail, ttl.num_milliseconds()).await {
                Ok(id) => {
                    self.prepared.lock().unwrap().insert(id.clone(), a.clone());
                    self.recent.push(a, &summary, Some(p.summary.clone())).await;
                    self.announce(urgent, format!("{summary} ; {} : c'est prêt", crate::remote_home::lower_first(&p.summary))).await;
                    let (actions, db, prepared) = (self.actions.clone(), self.db.clone(), self.prepared.clone());
                    tokio::spawn(async move {
                        tokio::time::sleep(ttl.to_std().unwrap_or_default()).await;
                        if actions.is_pending(&id).await {
                            set_aside(&actions, &db, &prepared, &id, "expirée").await;
                        }
                    });
                    return;
                }
                Err(e) => tracing::warn!(erreur = %e, "action préparée refusée : alerte simple"),
            }
        }
        let _ = self.hud.send(HudCommand::Show(Card::new(format!("alerte-{}", a.topic), kind, a.title.clone()).meta(meta).rows(vec![Row::text(summary.clone())])));
        self.recent.push(a, &summary, None).await;
        self.announce(urgent, summary).await;
    }
}

#[async_trait]
impl Escalation for Escalate {
    async fn at_home(&self, a: &Alert) {
        let urgent = a.level == Level::Urgent;
        self.show(a, urgent, if urgent { "urgent" } else { "à voir" }).await;
    }
    /// Fin d'appel ou pause : les alertes gardées, sans excuse d'interruption (regroupées en une phrase par la voix).
    async fn digest(&self, alerts: &[Alert]) {
        for a in alerts {
            self.show(a, false, "mis de côté").await;
        }
    }
    async fn call(&self, a: &Alert) {
        self.recent.push(a, &a.spoken(), None).await;
        self.phone.alert(a.clone()).await;
    }
}
