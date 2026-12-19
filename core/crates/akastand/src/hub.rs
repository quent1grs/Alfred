//! Un profil en marche : son moteur, ses appareils connectés, sa présence, sa conversation.
//!
//! - **Présence** : la personne est « là » si l'un de ses appareils a eu de l'activité (clavier, souris) depuis
//!   moins de `away_after_min` ; sinon elle est absente, et une alerte grave la fait appeler.
//! - **Où parler** : l'appareil qui vient d'entendre la personne garde la conversation ; à défaut, le plus actif.
//!   Le HUD et la voix y vont, nulle part ailleurs.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use akastan_core::hud::{HudCommand, HudEvent};
use akastan_core::profiles::Layout;
use akastan_core::secrets::Vault;
use akastan_link::proto::ToClient;
use akastan_voice::home::HomeCommand;
use tokio::sync::mpsc;

use crate::devices::Device;
use crate::engine::Engine;
use crate::remote_home::{Out, RemoteHome, RemoteVoice};

pub struct Client {
    pub device: Device,
    pub tx: mpsc::UnboundedSender<Out>,
    pub conn: akastan_link::transport::Connection,
    /// Secondes sans activité au dernier relevé (`None` : l'appareil ne sait pas le dire).
    pub idle: Option<u32>,
    pub reported: Instant,
}

impl Client {
    /// Inactivité estimée maintenant.
    fn idle_now(&self) -> Option<u32> {
        self.idle.map(|i| i + self.reported.elapsed().as_secs() as u32)
    }
}

pub struct Hub {
    pub engine: Arc<Engine>,
    clients: Mutex<HashMap<String, Client>>,
    home: mpsc::UnboundedSender<HomeCommand>,
    voice: Arc<RemoteVoice>,
    /// Appareil qui a la conversation.
    speaker: Mutex<Option<String>>,
    /// Profil à reconstruire (services changés) : le prochain appareil qui se relie en démarre un neuf.
    stale: std::sync::atomic::AtomicBool,
    /// Numéro de l'envoyeur posé pour la lecture d'écran (`screen::set_asker`), retiré à l'arrêt.
    asker: std::sync::atomic::AtomicU64,
}

impl Hub {
    pub async fn start(layout: &Layout, profile: &str) -> anyhow::Result<Arc<Self>> {
        let vault = Vault::for_profile(layout, profile)?;
        let (hud_tx, mut hud_rx) = mpsc::unbounded_channel::<HudCommand>();
        let engine = Engine::start(layout, profile, vault, hud_tx, false).await?;
        let voice = RemoteVoice::new();
        let (home_tx, home_rx) = mpsc::unbounded_channel();
        engine.set_home(Some(home_tx.clone())).await;
        let s = engine.settings.read().await.clone();
        let home = RemoteHome {
            voice: voice.clone(),
            hud: engine.hud.clone(),
            open: engine.opener(false, String::new()),
            engine: engine.clone(),
            idle: Duration::from_secs(s.voice.local_idle_secs as u64),
        };
        // boucles du hub dans le groupe du moteur : arrêtées avec lui
        engine.tasks.spawn(home.run(home_rx));
        let hub = Arc::new(Self { engine, clients: Mutex::new(HashMap::new()), home: home_tx, voice, speaker: Mutex::new(None), stale: Default::default(), asker: Default::default() });
        let weak = Arc::downgrade(&hub);
        let id = crate::screen::set_asker(
            profile,
            Arc::new(move |msg| {
                if let Some(h) = weak.upgrade() {
                    h.route(msg);
                }
            }),
        );
        hub.asker.store(id, std::sync::atomic::Ordering::Relaxed);
        let h = hub.clone();
        hub.engine.tasks.spawn(async move {
            while let Some(cmd) = hud_rx.recv().await {
                crate::screen::observe(&cmd);
                h.route(ToClient::Hud(cmd));
            }
        });
        let h = hub.clone();
        hub.engine.tasks.spawn(async move {
            loop {
                h.presence().await;
                tokio::time::sleep(Duration::from_secs(10)).await;
            }
        });
        Ok(hub)
    }

    /// Appareil qui reçoit le HUD et la voix : celui de la conversation s'il est encore là, sinon le plus actif.
    fn target(&self) -> Option<String> {
        let clients = self.clients.lock().unwrap();
        if let Some(s) = self.speaker.lock().unwrap().clone()
            && clients.contains_key(&s) {
                return Some(s);
            }
        clients.values().min_by_key(|c| c.idle_now().unwrap_or(u32::MAX / 2)).map(|c| c.device.id.clone())
    }

    fn sender(&self, id: &str) -> Option<mpsc::UnboundedSender<Out>> {
        self.clients.lock().unwrap().get(id).map(|c| c.tx.clone())
    }

    fn aim_voice(&self) {
        self.voice.set_target(self.target().and_then(|t| self.sender(&t)));
    }

    /// Message pour l'appareil où se trouve la personne.
    pub fn route(&self, msg: ToClient) {
        if let Some(tx) = self.target().and_then(|t| self.sender(&t)) {
            let _ = tx.send(Out::Control(Box::new(msg)));
        }
    }

    pub fn attach(&self, device: Device, tx: mpsc::UnboundedSender<Out>, conn: akastan_link::transport::Connection) {
        tracing::info!(appareil = %device.name, profil = %device.profile, "appareil connecté");
        let n = {
            let mut c = self.clients.lock().unwrap();
            // un appareil relancé remplace son ancienne liaison : on la ferme tout de suite
            // un HUD qui arrive reçoit la persistance apprise de ses cartes
            let (db, t) = (self.engine.db.clone(), tx.clone());
            tokio::spawn(async move {
                let l = crate::engine::linger(&db).await;
                let _ = t.send(Out::Control(Box::new(ToClient::Hud(HudCommand::Linger(l)))));
            });
            if let Some(old) = c.insert(device.id.clone(), Client { device, tx, conn, idle: Some(0), reported: Instant::now() }) {
                old.conn.close(0u32.into(), b"remplacee");
            }
            c.len()
        };
        self.engine.devices_online.store(n, std::sync::atomic::Ordering::Relaxed);
        self.aim_voice();
    }

    /// Fin de la liaison `conn` de l'appareil `id`. Sans effet si l'appareil s'est déjà reconnecté : la fin de
    /// l'ancienne liaison ne doit pas retirer la nouvelle.
    pub fn detach(&self, id: &str, conn: &akastan_link::transport::Connection) {
        let n = {
            let mut clients = self.clients.lock().unwrap();
            if clients.get(id).is_some_and(|c| c.conn.stable_id() == conn.stable_id())
                && let Some(c) = clients.remove(id)
            {
                tracing::info!(appareil = %c.device.name, "appareil déconnecté");
            }
            clients.len()
        };
        self.engine.devices_online.store(n, std::sync::atomic::Ordering::Relaxed);
        self.aim_voice();
    }

    /// Coupe un appareil (révocation).
    pub fn kick(&self, id: &str) {
        if let Some(c) = self.clients.lock().unwrap().remove(id) {
            c.conn.close(1u32.into(), b"appareil retire");
        }
        self.aim_voice();
    }

    pub fn online(&self) -> Vec<String> {
        self.clients.lock().unwrap().keys().cloned().collect()
    }

    pub fn rtt_ms(&self, id: &str) -> Option<u32> {
        self.clients.lock().unwrap().get(id).and_then(|c| c.conn.paths().iter().find(|p| p.is_selected()).map(|p| p.rtt().as_millis() as u32))
    }

    pub fn activity(&self, id: &str, idle: Option<u32>) {
        let mut clients = self.clients.lock().unwrap();
        if let Some(c) = clients.get_mut(id) {
            c.idle = idle;
            c.reported = Instant::now();
        }
        // la pause de Monsieur : l'appareil le plus récemment touché
        let min = clients.values().filter_map(|c| c.idle_now()).min().unwrap_or(u32::MAX);
        self.engine.user_idle.store(min, std::sync::atomic::Ordering::Relaxed);
    }

    fn take_floor(&self, id: &str) {
        *self.speaker.lock().unwrap() = Some(id.to_string());
        self.activity(id, Some(0)); // parler à Alfred, c'est être là
        self.aim_voice();
    }

    pub fn heard(&self, id: &str, text: String, wake: bool) {
        // minutage (taille seulement, jamais ce qui est dit) : l'heure d'arrivée au noyau, à comparer avec celle de
        // l'envoi par l'appareil (« fin de parole → noyau »)
        tracing::info!(car = text.chars().count(), reveil = wake, "minutage : phrase reçue par le noyau");
        self.take_floor(id);
        let _ = self.home.send(HomeCommand::Heard { text, wake });
    }

    /// Option Scribe : la phrase est transcrite ici (la clé ElevenLabs reste sur le noyau), puis traitée comme
    /// une phrase entendue. Rien n'est gardé : ni l'audio, ni la session. Scribe absent, en panne, trop lent ou
    /// refusé (réseau, quota) : la phrase est transcrite en local, jamais perdue.
    pub async fn heard_audio(&self, id: &str, pcm16_b64: &str, wake: bool) {
        use base64::Engine as _;
        let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(pcm16_b64) else { return };
        if bytes.len() > 16_000 * 2 * 30 {
            return; // 30 s au plus
        }
        let pcm: Vec<f32> = bytes.as_chunks::<2>().0.iter().map(|b| i16::from_le_bytes(*b) as f32 / 32768.0).collect();
        let t0 = Instant::now();
        let online = match self.engine.vault.get(akastan_core::secrets::names::ELEVENLABS_API_KEY) {
            Some(key) => {
                let attempt = async {
                    let mut sc = akastan_voice::scribe::Scribe::connect(key.expose(), &akastan_voice::scribe::KEYTERMS).await?;
                    sc.feed(&pcm).await?;
                    let t = sc.commit(Duration::from_secs(5)).await?;
                    sc.close().await;
                    Ok::<_, akastan_voice::Error>(t.unwrap_or_default())
                };
                match tokio::time::timeout(SCRIBE_DEADLINE, attempt).await {
                    Ok(Ok(t)) => Some(t),
                    Ok(Err(e)) => {
                        tracing::warn!(erreur = %e, "Scribe (appareil) : transcription locale");
                        None
                    }
                    Err(_) => {
                        tracing::warn!("Scribe (appareil) trop lent : transcription locale");
                        None
                    }
                }
            }
            None => {
                self.route(ToClient::Hud(HudCommand::Show(akastan_core::hud::Card::new("scribe", akastan_core::hud::CardKind::Info, "Transcription en ligne").rows(vec![akastan_core::hud::Row::text("Clé ElevenLabs manquante : Réglages > Voix. Transcription locale en attendant.")]))));
                None
            }
        };
        let text = match online {
            Some(t) => {
                self.engine.latency.lock().await.insert("scribe", t0.elapsed().as_millis() as u32);
                t
            }
            None => match local_transcription(pcm).await {
                Ok(t) => {
                    self.engine.latency.lock().await.insert("scribe_repli", t0.elapsed().as_millis() as u32);
                    t
                }
                Err(e) => {
                    tracing::warn!(erreur = %e, "transcription locale indisponible : phrase perdue");
                    return;
                }
            },
        };
        if !text.trim().is_empty() {
            self.heard(id, text, wake);
        }
    }

    pub fn interrupt(&self) {
        let _ = self.home.send(HomeCommand::Interrupt);
    }

    /// Monsieur commence une phrase, ou elle est écartée (voir [`akastan_link::proto::ToCore::Hearing`]).
    pub fn hearing(&self, active: bool) {
        let _ = self.home.send(HomeCommand::Hearing(active));
    }

    pub async fn event(&self, id: &str, ev: HudEvent) {
        match ev {
            HudEvent::Summon => {
                self.take_floor(id);
                let _ = self.home.send(HomeCommand::Summon);
            }
            HudEvent::Hush => {
                let _ = self.home.send(HomeCommand::Hush);
            }
            HudEvent::Action { surface, name, context, .. } if name.starts_with("local.") && crate::widgets::WIDGETS.has(&surface) => {
                // mini-outil : son script répond sur place, sans le cerveau
                match crate::widgets::WIDGETS.run(&surface, &name, &context) {
                    Ok(updates) => {
                        for u in updates {
                            let _ = self.engine.hud.send(akastan_core::hud::HudCommand::Ui(u));
                        }
                    }
                    Err(e) => tracing::warn!(surface = %surface, erreur = %e, "mini-outil"),
                }
            }
            HudEvent::Action { surface, component, name, context } if !name.starts_with("akastan.") => {
                self.take_floor(id);
                let speak = !matches!(name.as_str(), "basculer" | "ouvrir");
                let text = if name == "ouvrir" {
                    format!("[Monsieur a ouvert {} dans son navigateur]", context["url"].as_str().unwrap_or("la page"))
                } else if speak {
                    format!("[Geste de Monsieur sur le HUD, pas une phrase dite : bouton « {name} » de la surface « {surface} » (composant {component}), contexte {context}] Donne suite.")
                } else {
                    format!("[Monsieur a {} « {} » sur la surface « {surface} »]", if context["valeur"].as_bool() == Some(true) { "coché" } else { "décoché" }, context["libelle"].as_str().unwrap_or_default())
                };
                let _ = self.home.send(HomeCommand::Act { text, speak });
            }
            HudEvent::OpenSettings | HudEvent::OpenAdmin | HudEvent::Demo | HudEvent::Quit => {}
            other => self.engine.handle(other).await,
        }
    }

    /// Présence : là si un appareil a servi récemment ; sans appareil connecté, absent.
    async fn presence(&self) {
        let away = Duration::from_secs(self.engine.settings.read().await.general.away_after_min.max(1) as u64 * 60);
        let here = {
            let clients = self.clients.lock().unwrap();
            // un appareil qui ne sait pas mesurer l'inactivité (Wayland) compte comme présent tant qu'il est connecté
            clients.values().any(|c| c.idle_now().is_none_or(|i| (i as u64) < away.as_secs()))
        };
        if here != self.engine.presence.is_home() {
            tracing::info!(profil = %self.engine.profile, present = here, "présence");
        }
        self.engine.presence.set(here);
        self.aim_voice();
    }

    /// Profil arrêté pour être reconstruit.
    pub fn is_stale(&self) -> bool {
        self.stale.load(std::sync::atomic::Ordering::Relaxed)
    }

    /// Reconstruit ce profil seul (comptes Google, services lus au démarrage) : la réponse partie, il s'arrête et
    /// ses appareils se reconnectent, ce qui en démarre un neuf. Les autres profils ne bougent pas.
    pub fn reload_soon(self: &Arc<Self>) {
        let me = self.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(1500)).await;
            me.stale.store(true, std::sync::atomic::Ordering::Relaxed);
            me.stop().await;
            let ids: Vec<String> = me.clients.lock().unwrap().keys().cloned().collect();
            for id in ids {
                me.kick(&id);
            }
        });
    }

    /// Reconstruit ce profil une fois Monsieur au calme (aucune conversation depuis 30 s) : jamais au milieu
    /// d'une conversation.
    pub fn reload_when_calm(self: &Arc<Self>) {
        let me = self.clone();
        tokio::spawn(async move {
            me.engine.ollama.calm.wait(Duration::from_secs(30), None).await;
            if !me.is_stale() {
                tracing::info!(profil = %me.engine.profile, "profil reconstruit au calme (compte relié)");
                me.reload_soon();
            }
        });
    }

    /// Arrêt complet : conversation fermée, lecture d'écran rendue (le hub suivant la reprend aussitôt), boucles
    /// du moteur et du hub terminées.
    pub async fn stop(&self) {
        self.stale.store(true, std::sync::atomic::Ordering::Relaxed);
        let _ = self.home.send(HomeCommand::Stop);
        tokio::time::sleep(Duration::from_millis(300)).await; // la conversation en cours se ferme
        crate::screen::clear_asker(&self.engine.profile, self.asker.load(std::sync::atomic::Ordering::Relaxed));
        self.engine.shutdown().await;
    }
}

/// Délai total accordé à Scribe (connexion comprise) avant la transcription locale.
const SCRIBE_DEADLINE: Duration = Duration::from_secs(6);

/// Repli de Scribe : le modèle de transcription local du noyau (chargé une fois, partagé avec les appels).
async fn local_transcription(pcm: Vec<f32>) -> anyhow::Result<String> {
    let stt = akastan_voice::models::loaded().await?.2;
    Ok(akastan_voice::home::whisper(stt, pcm, akastan_voice::home::STT_PROMPT).await?)
}
