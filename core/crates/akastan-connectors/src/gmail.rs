//! Gmail par IMAP + mot de passe d'application (aucun projet Google Cloud).
//! Le courrier arrive en temps réel par IMAP IDLE sur une connexion persistante (audit P3) ; aucun relevé
//! périodique. Lecture en `BODY.PEEK` : le capteur ne marque jamais un mail comme lu.
//! Extensions Gmail : X-GM-RAW (recherche), X-GM-MSGID / X-GM-THRID (identifiants stables), X-GM-LABELS.

use std::sync::{Arc, LazyLock};
use std::time::Duration;

use akastan_core::actions::ActionSpec;
use akastan_core::domain::{Event, Level, Sensitivity};
use akastan_core::secrets::Secret;
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use mail_parser::MessageParser;
use regex::Regex;
use serde_json::{Value, json};
use tokio::sync::{Mutex, mpsc};

use crate::imap::{Imap, Untagged, quote};
use crate::{Connector, Error, Result};

const HOST: &str = "imap.gmail.com";
const QUERY: &str = "in:inbox is:unread newer_than:2d -category:promotions -category:social";
const PEEK: usize = 65536;
/// Début du texte rapatrié pour un extrait (recherche d'Alfred, ≈ 400 caractères rendus) : 8 Ko au lieu de 64.
const BRIEF_TEXT: usize = 8192;
/// Au-delà, un appel Gmail est noté avec la durée de chaque étape (jamais la recherche ni les mails).
const SLOW_CALL: Duration = Duration::from_secs(1);
/// Connexion de commande gardée ouverte au plus ceci sans servir : au-delà, une nouvelle (Gmail ferme les sessions
/// inactives, et une connexion morte sans fermeture ferait attendre jusqu'à `REUSE_CHECK`).
const KEEP_IDLE: Duration = Duration::from_secs(10 * 60);
/// Sélection du dossier sur une connexion gardée : au-delà, elle est tenue pour morte et rouverte.
const REUSE_CHECK: Duration = Duration::from_secs(5);
/// Une demande d'Alfred (Monsieur attend, à voix haute) est abandonnée au-delà : connexion jetée, voie libérée
/// (19/12, 12:44 : une recherche de 50 s).
const INTERACTIVE_LIMIT: Duration = Duration::from_secs(9);
const TOO_SLOW: &str = "Gmail met trop de temps à répondre";

/// Travail sur une voie, borné à `limit` : au-delà, il est abandonné. Ce qu'il tenait (verrou de la voie, connexion
/// sortie de sa case) est lâché sur-le-champ : la connexion n'est jamais rendue (flux IMAP dans un état inconnu), et
/// la demande suivante en ouvre une neuve. Une annulation (tour interrompu) fait de même.
async fn bounded<T>(limit: Option<Duration>, work: impl std::future::Future<Output = Result<T>>) -> Result<T> {
    match limit {
        Some(l) => tokio::time::timeout(l, work).await.unwrap_or_else(|_| Err(Error::Remote(format!("{TOO_SLOW} ({} s)", l.as_secs())))),
        None => work.await,
    }
}
/// En-têtes du relevé des personnes ; `LIST-ID` et `LIST-UNSUBSCRIBE` signalent un envoi de masse.
const PEOPLE_HEADERS: &str = "BODY.PEEK[HEADER.FIELDS (FROM TO DATE LIST-ID LIST-UNSUBSCRIBE)]";

static META: LazyLock<[Regex; 4]> = LazyLock::new(|| {
    [r"UID (\d+)", r"X-GM-MSGID (\d+)", r"X-GM-THRID (\d+)", r"X-GM-LABELS \(([^)]*)\)"].map(|p| Regex::new(p).unwrap())
});
static TAGS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?is)<(script|style)[^>]*>.*?</(script|style)>|<[^>]+>").unwrap());

#[derive(Debug, Clone, PartialEq)]
pub struct Mail {
    pub uid: String,
    pub id: String,
    pub thread_id: String,
    pub labels: String,
    pub from: String,
    pub from_address: String,
    pub subject: String,
    pub date: Option<DateTime<Utc>>,
    pub message_id_header: String,
    pub references: String,
    pub snippet: String,
    pub bulk: bool,
    /// Destinataires (adresses).
    pub to: Vec<String>,
    /// Noms des pièces jointes.
    pub attachments: Vec<String>,
    /// Facture, échéance ou somme à payer (mots-clés de l'objet, du début du texte ou des pièces jointes).
    pub invoice: bool,
}

static INVOICE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\b(factures?|invoices?|avis d.[ée]ch[ée]ance|[ée]ch[ée]ancier|[àa] payer|montant d[ûu]|re[çc]u de paiement|quittance|relev[ée] de compte|pr[ée]l[èe]vement)\b").unwrap()
});

/// Message d'une réponse FETCH : le littéral unique, ou l'en-tête suivi du début du texte (extrait borné, voir
/// [`BRIEF_TEXT`]), dans l'ordre où le serveur les a rendus.
fn fetched_message(u: &Untagged) -> Option<std::borrow::Cow<'_, [u8]>> {
    match u.literals.as_slice() {
        [] => None,
        [one] => Some(std::borrow::Cow::Borrowed(one.as_slice())),
        [a, b, ..] => {
            let header_first = match (u.line.find("BODY[HEADER]"), u.line.find("BODY[TEXT]")) {
                (Some(h), Some(t)) => h < t,
                _ => true,
            };
            let (head, text) = if header_first { (a, b) } else { (b, a) };
            Some(std::borrow::Cow::Owned([head.as_slice(), text.as_slice()].concat()))
        }
    }
}

/// Erreur qui laisse la connexion dans un état inconnu (réseau, délai, fermeture) : elle n'est pas gardée. Un refus
/// du serveur (`NO`, `BAD`) ou une valeur refusée avant l'envoi la laisse utilisable.
fn broken(e: &Error) -> bool {
    matches!(e, Error::Imap(t) if !(t.starts_with("NO") || t.starts_with("BAD") || t.contains("refus")))
}

/// Voie d'une commande Gmail : celles d'Alfred (Monsieur attend la réponse) ne passent jamais derrière un relevé de
/// fond (19/12, 11:25:09 : `gmail.search` 20,4 s, probablement derrière le relevé des nouveaux mails et des boucles
/// ouvertes, borné à 20 s).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lane {
    Interactive,
    Background,
}

impl Lane {
    fn label(self) -> &'static str {
        match self {
            Lane::Interactive => "alfred",
            Lane::Background => "fond",
        }
    }
}

/// Une connexion de commande gardée par voie (l'IDLE a la sienne) : trois sessions au plus chez Gmail. Une commande
/// à la fois par voie.
struct Lanes<C> {
    interactive: Mutex<Option<C>>,
    background: Mutex<Option<C>>,
}

impl<C> Default for Lanes<C> {
    fn default() -> Self {
        Self { interactive: Mutex::new(None), background: Mutex::new(None) }
    }
}

impl<C> Lanes<C> {
    /// La voie, et le temps passé à l'attendre.
    async fn take(&self, lane: Lane) -> (tokio::sync::MutexGuard<'_, Option<C>>, Duration) {
        let t0 = std::time::Instant::now();
        let g = match lane {
            Lane::Interactive => self.interactive.lock().await,
            Lane::Background => self.background.lock().await,
        };
        (g, t0.elapsed())
    }
}

/// Connexion de commande gardée ouverte.
struct Kept {
    imap: Imap,
    used: std::time::Instant,
}

async fn quiet_logout(c: Imap) {
    let _ = tokio::time::timeout(Duration::from_secs(3), c.logout()).await;
}

/// Analyse une réponse UID FETCH (méta dans la ligne, message dans le littéral).
pub fn parse_fetch(line: &str, raw: &[u8]) -> Option<Mail> {
    let get = |i: usize| META[i].captures(line).map(|c| c[1].to_string()).unwrap_or_default();
    let msg = MessageParser::default().parse(raw)?;
    let from_box = msg.from().and_then(|l| l.first());
    let from_address = from_box.as_ref().and_then(|m| m.address()).unwrap_or_default().to_lowercase();
    let from = from_box.as_ref().map(|m| match m.name() {
        Some(n) => format!("{n} <{}>", m.address().unwrap_or_default()),
        None => m.address().unwrap_or_default().to_string(),
    }).unwrap_or_default();
    let text = msg.body_text(0).map(|t| t.to_string()).or_else(|| msg.body_html(0).map(|h| TAGS.replace_all(&h, " ").to_string())).unwrap_or_default();
    let snippet: String = text.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(1500).collect();
    let attachments: Vec<String> = msg.attachments().filter_map(|a| a.attachment_name().map(str::to_string)).take(20).collect();
    let subject_text = msg.subject().unwrap_or_default();
    let invoice = INVOICE.is_match(subject_text) || INVOICE.is_match(&snippet.chars().take(400).collect::<String>()) || attachments.iter().any(|a| INVOICE.is_match(a));
    Some(Mail {
        uid: get(0),
        id: get(1),
        thread_id: get(2),
        labels: get(3),
        from,
        from_address,
        subject: msg.subject().unwrap_or("(sans objet)").to_string(),
        date: msg.date().and_then(|d| DateTime::from_timestamp(d.to_timestamp(), 0)),
        message_id_header: msg.message_id().map(|m| format!("<{m}>")).unwrap_or_default(),
        references: msg.references().map(|r| r.iter().map(|x| format!("<{x}>")).collect::<Vec<_>>().join(" ")).unwrap_or_default(),
        snippet,
        // envoi de masse (newsletter, notification automatique) : signal fiable, 0 jeton
        bulk: msg.list_unsubscribe().is_some() || msg.list_id().is_some(),
        to: msg.to().map(|l| l.mailboxes().filter_map(|m| m.address().map(|a| a.to_lowercase())).collect()).unwrap_or_default(),
        attachments,
        invoice,
    })
}

/// Nom de fichier sûr : ni chemin, ni caractère de contrôle, 120 caractères au plus.
fn safe_file_name(name: &str) -> String {
    let n: String = name.chars().map(|c| if c == '/' || c == '\\' || c == ':' || c.is_control() { '_' } else { c }).collect();
    let n = n.trim().trim_start_matches('.').to_string();
    let n: String = n.chars().take(120).collect();
    if n.is_empty() { "piece-jointe".into() } else { n }
}

/// `~/Documents/<dossier>` (sous-dossiers permis, jamais en dehors de Documents).
fn documents_subdir(folder: &str) -> Result<std::path::PathBuf> {
    let home = std::env::var_os("HOME").ok_or_else(|| Error::Remote("dossier personnel inconnu".into()))?;
    let mut dir = std::path::PathBuf::from(home).join("Documents");
    for part in folder.split('/').map(str::trim).filter(|p| !p.is_empty()) {
        if part == ".." || part == "." || part.starts_with('.') {
            return Err(Error::Remote("dossier invalide".into()));
        }
        dir.push(safe_file_name(part));
    }
    Ok(dir)
}

/// Surveillance de la boîte en temps réel.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum WatchState {
    #[default]
    Starting,
    /// Connectée, en attente des nouveaux mails.
    Watching,
    /// Erreur passagère (réseau, délai, serveur) : nouvel essai prévu.
    Retrying,
    /// Identifiants ou accès refusés : arrêtée jusqu'à ce que Monsieur relie Gmail.
    Denied,
}

#[derive(Debug, Clone, Default)]
pub struct WatchHealth {
    pub state: WatchState,
    /// Depuis quand (ms depuis l'époque Unix).
    pub since_ms: i64,
    /// Durée de la dernière connexion réussie (ouverture, sélection, premier relevé).
    pub latency_ms: Option<u32>,
    /// Essais ratés d'affilée.
    pub failures: u32,
    pub error: String,
}

/// Délai avant le nouvel essai n° `failures` (1, 2…) : 5 s, doublé à chaque échec, 10 min au plus.
pub fn retry_delay(failures: u32) -> Duration {
    Duration::from_secs(5u64.saturating_mul(1u64 << failures.saturating_sub(1).min(16))).min(Duration::from_secs(600))
}

/// Comment Gmail est ouvert : mot de passe d'application, ou jeton du compte Google relié.
pub enum Auth {
    Password(Secret),
    Google(Arc<dyn crate::google::AccessToken>),
}

pub struct Gmail {
    address: String,
    auth: Auth,
    standard_senders: Vec<String>,
    folders: Mutex<Vec<(String, String)>>,
    unread: Mutex<Vec<Mail>>,
    /// Boucles ouvertes (mails envoyés restés sans réponse), recalculées toutes les 6 h au plus.
    loops: Mutex<(Option<std::time::Instant>, Vec<Value>)>,
    /// État de la surveillance en temps réel (IDLE), pour Alfred Medic.
    health: std::sync::Mutex<WatchHealth>,
    /// Connexions de commande gardées ouvertes, une pour Alfred et une pour les relevés de fond (l'IDLE a la sienne).
    lanes: Lanes<Kept>,
}

impl Gmail {
    pub fn new(address: &str, password: Secret, standard_senders: Vec<String>) -> Arc<Self> {
        Self::with_auth(address, Auth::Password(Secret::new(password.expose().replace(' ', ""))), standard_senders)
    }

    pub fn with_auth(address: &str, auth: Auth, standard_senders: Vec<String>) -> Arc<Self> {
        Arc::new(Self {
            address: address.trim().into(),
            auth,
            standard_senders: standard_senders.into_iter().map(|s| s.to_lowercase()).collect(),
            folders: Mutex::new(Vec::new()),
            unread: Mutex::new(Vec::new()),
            loops: Mutex::new((None, Vec::new())),
            health: Default::default(),
            lanes: Lanes::default(),
        })
    }

    async fn open(&self) -> Result<Imap> {
        let mut c = Imap::connect(HOST, 993).await?;
        match &self.auth {
            Auth::Password(p) => c.login(&self.address, p.expose()).await?,
            Auth::Google(t) => {
                // accès retiré : refus ; Google injoignable ou en panne : erreur passagère (nouvel essai)
                let token = t.token().await.map_err(|e| if crate::google::token_revoked(&e) { Error::Denied(e) } else { Error::Remote(e) })?;
                c.login_xoauth2(&self.address, &token).await?
            }
        }
        let mut f = self.folders.lock().await;
        if f.is_empty() {
            *f = c.special_folders().await?;
        }
        Ok(c)
    }

    async fn folder(&self, use_: &str, default: &str) -> String {
        self.folders.lock().await.iter().find(|(u, _)| u == use_).map(|(_, n)| n.clone()).unwrap_or_else(|| default.into())
    }

    /// Exécute `f` sur « Tous les messages », sur la connexion gardée de la voie (sélection refaite à chaque appel :
    /// la boîte vue est toujours à jour) ; une connexion fermée par le serveur est rouverte sans erreur. Au-delà de
    /// [`SLOW_CALL`], la durée de chaque étape est notée. Abandonné en cours (délai, tour annulé), la connexion est
    /// jetée et la voie libérée (voir [`bounded`]).
    async fn with<T, F>(&self, lane: Lane, readonly: bool, f: F) -> Result<T>
    where
        F: for<'a> FnOnce(&'a mut Imap) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<T>> + Send + 'a>>,
    {
        let t0 = std::time::Instant::now();
        let (mut slot, waited) = self.lanes.take(lane).await;
        let verb = if readonly { "EXAMINE" } else { "SELECT" };
        let mut kept = match slot.take() {
            Some(k) if k.used.elapsed() < KEEP_IDLE => Some(k),
            Some(k) => {
                tokio::spawn(quiet_logout(k.imap));
                None
            }
            None => None,
        };
        let t1 = std::time::Instant::now();
        if let Some(k) = kept.as_mut() {
            let all = self.folder("\\All", "\"[Gmail]/All Mail\"").await;
            if !matches!(tokio::time::timeout(REUSE_CHECK, k.imap.command(&format!("{verb} {all}"))).await, Ok(Ok(_))) {
                kept = None; // fermée par le serveur ou muette : une nouvelle
            }
        }
        let reused = kept.is_some();
        let select = t1.elapsed();
        let t2 = std::time::Instant::now();
        let mut k = match kept {
            Some(k) => k,
            None => {
                let mut c = self.open().await?;
                let all = self.folder("\\All", "\"[Gmail]/All Mail\"").await;
                c.command(&format!("{verb} {all}")).await?;
                Kept { imap: c, used: std::time::Instant::now() }
            }
        };
        let connect = t2.elapsed();
        let t3 = std::time::Instant::now();
        let r = f(&mut k.imap).await;
        let request = t3.elapsed();
        if !r.as_ref().err().is_some_and(broken) {
            k.used = std::time::Instant::now();
            *slot = Some(k);
        }
        if t0.elapsed() > SLOW_CALL {
            let ms = |d: Duration| d.as_millis() as u64;
            tracing::info!(voie = lane.label(), attente_ms = ms(waited), selection_ms = ms(select), connexion_ms = ms(connect), requete_ms = ms(request), reprise = reused, "Gmail : appel lent");
        }
        r
    }

    /// `brief` : en-tête et début du texte seulement ([`BRIEF_TEXT`]), pour un extrait ; sinon 64 Ko du message.
    async fn search_in(c: &mut Imap, query: &str, limit: usize, brief: bool) -> Result<Vec<Mail>> {
        let body = if brief { format!("BODY.PEEK[HEADER] BODY.PEEK[TEXT]<0.{BRIEF_TEXT}>") } else { format!("BODY.PEEK[]<0.{PEEK}>") };
        Self::fetch_matching(c, query, limit, &body).await
    }

    /// Mails de la recherche Gmail `query` (les `limit` plus récents), avec la partie `body` (`BODY.PEEK[…]`).
    /// Au-delà de [`SLOW_CALL`], note la durée de la recherche et de la lecture, le nombre de mails correspondants et
    /// celui des mails lus (une recherche trop large se voit tout de suite) ; jamais la recherche elle-même.
    async fn fetch_matching(c: &mut Imap, query: &str, limit: usize, body: &str) -> Result<Vec<Mail>> {
        let t0 = std::time::Instant::now();
        let all = c.uid_search_raw(query).await?;
        let searched = t0.elapsed();
        let uids: Vec<String> = all.iter().rev().take(limit).map(u32::to_string).collect();
        if uids.is_empty() {
            return Ok(vec![]);
        }
        let t1 = std::time::Instant::now();
        let resp = c.command(&format!("UID FETCH {} (UID X-GM-MSGID X-GM-THRID X-GM-LABELS {body})", uids.join(","))).await?;
        let mut out: Vec<Mail> = resp.iter().filter(|u| u.line.contains("FETCH")).filter_map(|u| parse_fetch(&u.line, &fetched_message(u)?)).collect();
        out.sort_by_key(|m| std::cmp::Reverse(m.uid.parse::<u64>().unwrap_or(0)));
        if t0.elapsed() > SLOW_CALL {
            let ms = |d: Duration| d.as_millis() as u64;
            tracing::info!(recherche_ms = ms(searched), lecture_ms = ms(t1.elapsed()), correspondances = all.len(), lus = out.len(), "Gmail : recherche lente");
        }
        Ok(out)
    }

    /// Recherche de fond (relevé, Alfred Medic) : 64 Ko de chaque message.
    pub async fn search(&self, query: &str, limit: usize) -> Result<Vec<Mail>> {
        self.search_on(Lane::Background, query, limit, false).await
    }

    /// Recherche sur la voie `lane` ; `brief` : extrait seulement (voir [`Gmail::search_in`]). Celle d'Alfred est
    /// bornée à [`INTERACTIVE_LIMIT`] : Monsieur attend la réponse à voix haute.
    pub async fn search_on(&self, lane: Lane, query: &str, limit: usize, brief: bool) -> Result<Vec<Mail>> {
        let q = query.to_string();
        let bound = (lane == Lane::Interactive).then_some(INTERACTIVE_LIMIT);
        let r = bounded(bound, self.with(lane, true, move |c| Box::pin(async move { Self::search_in(c, &q, limit, brief).await }))).await;
        if let Err(Error::Remote(m)) = &r
            && m.starts_with(TOO_SLOW)
        {
            tracing::warn!(voie = lane.label(), limite_s = INTERACTIVE_LIMIT.as_secs(), "Gmail : recherche abandonnée, connexion jetée");
        }
        r
    }

    /// Comme [`Gmail::search`], mais seulement les en-têtes nécessaires au relevé des personnes : expéditeur,
    /// destinataires, date, et marques d'envoi de masse. Jamais l'objet ni le texte des mails ; `snippet`,
    /// `subject` et `attachments` restent vides.
    pub async fn headers(&self, query: &str, limit: usize) -> Result<Vec<Mail>> {
        let q = query.to_string();
        let mut out = self.with(Lane::Background, true, move |c| Box::pin(async move { Self::fetch_matching(c, &q, limit, PEOPLE_HEADERS).await })).await?;
        for m in &mut out {
            m.subject.clear(); // non demandé au serveur : pas de « (sans objet) » trompeur
        }
        Ok(out)
    }

    /// Boucles ouvertes : mails envoyés il y a 3 à 21 jours dont le fil n'a rien reçu depuis (le dernier message
    /// du fil est encore de Monsieur). Envois de masse et adresses « no-reply » exclus.
    pub async fn open_loops(&self, lane: Lane) -> Result<Vec<Value>> {
        let sent = self.search_on(lane, "in:sent newer_than:21d", 40, false).await?;
        let mine: std::collections::HashSet<String> = sent.iter().map(|m| m.uid.clone()).collect();
        let candidates: Vec<Mail> = sent
            .into_iter()
            .filter(|m| m.date.is_some_and(|d| Utc::now() - d > chrono::Duration::days(3)))
            .filter(|m| !m.to.is_empty() && !m.to.iter().any(|t| t.contains("no-reply") || t.contains("noreply")))
            .collect();
        let threads: Vec<(String, Mail)> = {
            let mut seen = std::collections::HashSet::new();
            candidates.into_iter().filter(|m| seen.insert(m.thread_id.clone())).map(|m| (m.thread_id.clone(), m)).take(20).collect()
        };
        let open = self
            .with(lane, true, move |c| {
                Box::pin(async move {
                    let mut out = Vec::new();
                    for (tid, m) in threads {
                        if tid.is_empty() || !tid.chars().all(|ch| ch.is_ascii_digit()) {
                            continue;
                        }
                        let uids = c.uid_search(&format!("X-GM-THRID {tid}")).await?;
                        let last = uids.iter().max().map(u32::to_string).unwrap_or_default();
                        if mine.contains(&last) {
                            out.push(json!({"a": m.to.join(", "), "objet": m.subject, "envoye": m.date.map(|d| d.format("%d/%m").to_string()), "id": m.id}));
                        }
                    }
                    Ok(out)
                })
            })
            .await?;
        *self.loops.lock().await = (Some(std::time::Instant::now()), open.clone());
        Ok(open)
    }

    /// Recalcule les boucles ouvertes si le cache a plus de 6 h (appelé à la relève des mails, jamais à
    /// l'ouverture d'une conversation).
    async fn refresh_loops(&self) {
        let fresh = self.loops.lock().await.0.is_some_and(|t| t.elapsed() < Duration::from_secs(6 * 3600));
        if !fresh && let Ok(Err(e)) = tokio::time::timeout(Duration::from_secs(20), self.open_loops(Lane::Background)).await {
            tracing::warn!(erreur = %e, "Gmail : boucles ouvertes");
        }
    }

    /// Enregistre les pièces jointes d'un mail dans `~/Documents/<dossier>` (25 Mo au plus par pièce) ; noms
    /// nettoyés, jamais d'écrasement.
    pub async fn save_attachments(&self, msgid: &str, folder: &str) -> Result<Vec<String>> {
        let id = msgid.to_string();
        let raw = self
            .with(Lane::Interactive, true, move |c| {
                Box::pin(async move {
                    let uid = Self::uid_for(c, &id).await?;
                    let resp = c.command(&format!("UID FETCH {uid} (BODY.PEEK[])")).await?;
                    resp.iter().find_map(|u| u.literals.first().cloned()).ok_or_else(|| Error::Remote("message vide".into()))
                })
            })
            .await?;
        let msg = MessageParser::default().parse(&raw).ok_or_else(|| Error::Remote("message illisible".into()))?;
        let dir = documents_subdir(folder)?;
        std::fs::create_dir_all(&dir).map_err(|e| Error::Remote(e.to_string()))?;
        let mut saved = Vec::new();
        for a in msg.attachments() {
            let Some(name) = a.attachment_name() else { continue };
            let data = a.decoded();
            if data.len() > 25 << 20 {
                continue;
            }
            let clean = safe_file_name(name);
            let mut path = dir.join(&clean);
            let mut n = 2;
            while path.exists() {
                path = dir.join(format!("{n} - {clean}"));
                n += 1;
            }
            std::fs::write(&path, &data).map_err(|e| Error::Remote(e.to_string()))?;
            saved.push(path.file_name().map(|f| f.to_string_lossy().to_string()).unwrap_or_default());
        }
        Ok(saved)
    }

    async fn uid_for(c: &mut Imap, msgid: &str) -> Result<String> {
        if msgid.is_empty() || !msgid.chars().all(|ch| ch.is_ascii_digit()) {
            return Err(Error::Remote("identifiant de message invalide".into()));
        }
        c.uid_search(&format!("X-GM-MSGID {msgid}")).await?.first().map(u32::to_string).ok_or_else(|| Error::Remote(format!("message {msgid} introuvable")))
    }

    /// Connexion IDLE persistante : envoie les nouveaux mails au pipeline dès leur arrivée.
    /// Adresse de la boîte.
    pub fn address(&self) -> &str {
        &self.address
    }

    /// État de la surveillance en temps réel.
    pub fn watch_health(&self) -> WatchHealth {
        self.health.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    fn set_health(&self, f: impl FnOnce(&mut WatchHealth)) {
        let mut h = self.health.lock().unwrap_or_else(|e| e.into_inner());
        let before = h.state;
        f(&mut h);
        if h.state != before {
            h.since_ms = Utc::now().timestamp_millis();
        }
    }

    /// Surveillance en temps réel (IDLE). Une erreur passagère (réseau, TLS, délai, serveur indisponible) relance
    /// la connexion après une attente qui double à chaque échec (10 min au plus) ; seul un vrai refus d'accès
    /// l'arrête.
    pub async fn watch(self: Arc<Self>, tx: mpsc::Sender<Vec<Event>>) {
        loop {
            let r: Result<()> = async {
                let t0 = std::time::Instant::now();
                let mut c = self.open().await?;
                c.command("SELECT INBOX").await?;
                tx.send(self.poll().await?).await.ok();
                self.set_health(|h| {
                    *h = WatchHealth { state: WatchState::Watching, since_ms: h.since_ms, latency_ms: Some(t0.elapsed().as_millis() as u32), failures: 0, error: String::new() };
                });
                loop {
                    if c.idle(Duration::from_secs(25 * 60)).await? {
                        tx.send(self.poll().await?).await.ok();
                    } else {
                        c.command("NOOP").await?; // garde la connexion vivante
                    }
                }
            }
            .await;
            let Err(e) = r else { continue };
            if matches!(e, Error::Denied(_)) {
                tracing::warn!(erreur = %e, "Gmail : accès refusé, surveillance arrêtée");
                self.set_health(|h| {
                    h.state = WatchState::Denied;
                    h.error = e.to_string();
                });
                return;
            }
            if tx.is_closed() {
                return;
            }
            let mut failures = 0;
            self.set_health(|h| {
                h.state = WatchState::Retrying;
                h.failures += 1;
                h.error = e.to_string().chars().take(200).collect();
                failures = h.failures;
            });
            let wait = retry_delay(failures);
            tracing::info!(erreur = %e, essai = failures, attente_s = wait.as_secs(), "Gmail : reconnexion");
            tokio::time::sleep(wait).await;
        }
    }

    fn build(&self, p: &Value, original: Option<&Mail>) -> Result<lettre::Message> {
        use lettre::message::header::ContentType;
        let s = |k: &str| p[k].as_str().unwrap_or_default().to_string();
        let mut b = lettre::Message::builder()
            .from(self.address.parse().map_err(|e: lettre::address::AddressError| Error::Remote(e.to_string()))?)
            .to(s("to").parse().map_err(|e: lettre::address::AddressError| Error::Remote(format!("destinataire invalide : {e}")))?)
            .subject(s("subject"));
        if let Some(o) = original.filter(|o| !o.message_id_header.is_empty()) {
            b = b.in_reply_to(o.message_id_header.clone()).references(format!("{} {}", o.references, o.message_id_header).trim().to_string());
        }
        b.header(ContentType::TEXT_PLAIN).body(s("body")).map_err(|e| Error::Remote(e.to_string()))
    }

    async fn original(&self, p: &Value) -> Result<Option<Mail>> {
        let Some(id) = p["reply_to_message_id"].as_str().filter(|s| !s.is_empty()).map(String::from) else { return Ok(None) };
        self.with(Lane::Interactive, true, move |c| {
            Box::pin(async move {
                let uid = Self::uid_for(c, &id).await?;
                let resp = c.command(&format!("UID FETCH {uid} (UID X-GM-MSGID X-GM-THRID X-GM-LABELS BODY.PEEK[]<0.{PEEK}>)")).await?;
                Ok(resp.iter().find_map(|u| parse_fetch(&u.line, u.literals.first()?)))
            })
        })
        .await
    }
}

#[async_trait]
impl Connector for Gmail {
    fn name(&self) -> &'static str {
        "gmail"
    }
    fn poll_every(&self) -> Option<Duration> {
        None // IMAP IDLE
    }

    async fn poll(&self) -> Result<Vec<Event>> {
        let msgs = self.search(QUERY, 25).await?;
        let events = msgs
            .iter()
            .map(|m| {
                let mut e = Event::new("gmail", "email", m.id.clone(), m.subject.clone());
                e.body = m.snippet.chars().take(800).collect();
                e.sensitivity = if self.standard_senders.contains(&m.from_address) { Sensitivity::Standard } else { Sensitivity::Sensitive };
                e.topic = Some(format!("gmail:thread:{}", m.thread_id));
                if let Some(d) = m.date {
                    e.occurred_at = d;
                }
                e.bulk = m.bulk;
                e.public_title = Some("Nouveau mail important".into());
                e = e.hint("from", m.from.clone());
                if m.invoice {
                    e = e.hint("facture", "oui");
                }
                if !m.attachments.is_empty() {
                    e = e.hint("pieces_jointes", m.attachments.join(", "));
                }
                if m.bulk && !m.labels.contains("Important") {
                    e = e.force(Level::Ignore, "envoi de masse non important (Gmail)");
                }
                e
            })
            .collect();
        *self.unread.lock().await = msgs;
        self.refresh_loops().await;
        Ok(events)
    }

    async fn snapshot(&self) -> Value {
        let unread = self.unread.lock().await.clone();
        let loops = self.loops.lock().await.1.clone();
        json!({
            "unread": unread.iter().take(15).map(|m| json!({"id": m.id, "de": m.from, "objet": m.subject})).collect::<Vec<_>>(),
            "factures": unread.iter().filter(|m| m.invoice).take(10).map(|m| json!({"id": m.id, "de": m.from, "objet": m.subject, "pieces_jointes": m.attachments})).collect::<Vec<_>>(),
            "boucles_ouvertes": loops,
        })
    }

    fn actions(self: Arc<Self>) -> Vec<ActionSpec> {
        let mail_params = json!({"type": "object", "required": ["to", "subject", "body"], "properties": {
            "to": {"type": "string"}, "subject": {"type": "string"}, "body": {"type": "string"},
            "reply_to_message_id": {"type": "string", "description": "id Gmail du mail auquel on répond (même fil)"}}});
        let msg_id = json!({"type": "object", "required": ["message_id"], "properties": {"message_id": {"type": "string"}}});
        let (a, b, c, d, e) = (self.clone(), self.clone(), self.clone(), self.clone(), self.clone());
        let (f, g2) = (self.clone(), self.clone());
        vec![
            ActionSpec::new("gmail.boucles", "Boucles ouvertes : mails que Monsieur a envoyés il y a 3 à 21 jours et restés sans réponse (pour proposer une relance).", json!({"type": "object", "properties": {}}), move |_| {
                let g = f.clone();
                async move { Ok(json!(g.open_loops(Lane::Interactive).await?)) }
            })
            .read_only(),
            ActionSpec::new("gmail.pieces_ranger", "Enregistrer les pièces jointes d'un mail dans un dossier de Documents (« Impôts/2026 », « Factures »…).", json!({"type": "object", "required": ["message_id", "dossier"], "properties": {"message_id": {"type": "string"}, "dossier": {"type": "string", "description": "sous-dossier de Documents"}}}), move |p: Value| {
                let g = g2.clone();
                async move {
                    let saved = g.save_attachments(p["message_id"].as_str().unwrap_or_default(), p["dossier"].as_str().unwrap_or("Pièces jointes")).await?;
                    Ok(json!({"ok": true, "enregistrees": saved, "dossier": format!("Documents/{}", p["dossier"].as_str().unwrap_or("Pièces jointes"))}))
                }
            })
            .summary(|p| format!("Ranger les pièces jointes dans Documents/{}", p["dossier"].as_str().unwrap_or("?"))),
            ActionSpec::new("gmail.search", "Chercher des mails (syntaxe de recherche Gmail). Toujours cibler : from:, subject: ou newer_than:30d, jamais toute la boîte.", json!({"type": "object", "required": ["query"], "properties": {"query": {"type": "string"}, "complet": {"type": "boolean", "description": "corps jusqu'à 1 500 caractères au lieu d'un extrait de 400"}}}), move |p: Value| {
                let g = a.clone();
                async move {
                    let full = p["complet"].as_bool().unwrap_or(false);
                    // Monsieur attend : voie d'Alfred ; un extrait ne rapatrie que le début du texte
                    let msgs = g.search_on(Lane::Interactive, p["query"].as_str().unwrap_or("in:inbox"), 10, !full).await?;
                    let cap = if full { 1500 } else { 400 };
                    Ok(json!(msgs.iter().map(|m| json!({"id": m.id, "fil": m.thread_id, "de": m.from, "objet": m.subject, "date": m.date, "facture": m.invoice, "pieces_jointes": m.attachments, "extrait": m.snippet.chars().take(cap).collect::<String>()})).collect::<Vec<_>>()))
                }
            })
            .read_only(),
            ActionSpec::new("gmail.label", "Appliquer un label (et archiver si demandé).", json!({"type": "object", "required": ["message_id", "label"], "properties": {"message_id": {"type": "string"}, "label": {"type": "string"}, "archive": {"type": "boolean"}}}), move |p: Value| {
                let g = b.clone();
                async move {
                    let (id, label, archive) = (p["message_id"].as_str().unwrap_or_default().to_string(), p["label"].as_str().unwrap_or_default().to_string(), p["archive"].as_bool().unwrap_or(false));
                    g.with(Lane::Interactive, false, move |c| Box::pin(async move {
                        let uid = Gmail::uid_for(c, &id).await?;
                        c.command(&format!("UID STORE {uid} +X-GM-LABELS ({})", quote(&label)?)).await?;
                        if archive {
                            c.command(&format!("UID STORE {uid} -X-GM-LABELS (\\Inbox)")).await?;
                        }
                        Ok(())
                    })).await?;
                    Ok(json!({"ok": true}))
                }
            })
            .autonomous()
            .summary(|p| format!("Label « {} » sur un mail{}", p["label"].as_str().unwrap_or(""), if p["archive"].as_bool() == Some(true) { " et archivage" } else { "" })),
            ActionSpec::new("gmail.mark_read", "Marquer un mail comme lu.", msg_id, move |p: Value| {
                let g = c.clone();
                async move {
                    let id = p["message_id"].as_str().unwrap_or_default().to_string();
                    g.with(Lane::Interactive, false, move |c| Box::pin(async move {
                        let uid = Gmail::uid_for(c, &id).await?;
                        c.command(&format!("UID STORE {uid} +FLAGS (\\Seen)")).await?;
                        Ok(())
                    })).await?;
                    Ok(json!({"ok": true}))
                }
            })
            .autonomous(),
            ActionSpec::new("gmail.draft", "Créer un brouillon (non envoyé).", mail_params.clone(), move |p: Value| {
                let g = d.clone();
                async move {
                    let original = g.original(&p).await?;
                    let msg = g.build(&p, original.as_ref())?.formatted();
                    let drafts = g.folder("\\Drafts", "\"[Gmail]/Drafts\"").await;
                    g.with(Lane::Interactive, false, move |c| Box::pin(async move { c.append(&drafts, "\\Draft", &msg).await })).await?;
                    Ok(json!({"ok": true}))
                }
            })
            .autonomous()
            .summary(|p| format!("Brouillon à {} : {}", p["to"].as_str().unwrap_or(""), p["subject"].as_str().unwrap_or(""))),
            ActionSpec::new("gmail.send", "Envoyer un mail (toujours soumis à l'accord de Monsieur).", mail_params, move |p: Value| {
                let g = e.clone();
                async move {
                    use lettre::{AsyncSmtpTransport, AsyncTransport, Tokio1Executor, transport::smtp::authentication::{Credentials, Mechanism}};
                    let original = g.original(&p).await?;
                    let msg = g.build(&p, original.as_ref())?;
                    let (secret, mechanisms) = match &g.auth {
                        Auth::Password(pw) => (pw.expose().to_string(), vec![Mechanism::Plain, Mechanism::Login]),
                        Auth::Google(t) => (t.token().await.map_err(Error::Denied)?, vec![Mechanism::Xoauth2]),
                    };
                    let smtp = AsyncSmtpTransport::<Tokio1Executor>::relay("smtp.gmail.com")
                        .map_err(|e| Error::Remote(e.to_string()))?
                        .credentials(Credentials::new(g.address.clone(), secret))
                        .authentication(mechanisms)
                        .timeout(Some(Duration::from_secs(30)))
                        .build();
                    smtp.send(msg).await.map_err(|e| Error::Remote(e.to_string()))?; // Gmail range une copie dans « Envoyés »
                    Ok(json!({"ok": true}))
                }
            })
        .outward()
            .summary(|p| format!("Envoyer à {} : « {} »\n\n{}", p["to"].as_str().unwrap_or(""), p["subject"].as_str().unwrap_or(""), p["body"].as_str().unwrap_or("").chars().take(500).collect::<String>())),
        ]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Une recherche d'Alfred ne reste jamais derrière un relevé de fond long ; deux relevés de fond, eux, passent
    /// l'un après l'autre.
    #[tokio::test]
    async fn interactive_never_waits_behind_background() {
        let lanes: Arc<Lanes<u32>> = Arc::default();
        let (held, ready) = tokio::sync::oneshot::channel();
        let l = lanes.clone();
        let survey = tokio::spawn(async move {
            let (mut g, _) = l.take(Lane::Background).await;
            *g = Some(1);
            let _ = held.send(());
            tokio::time::sleep(Duration::from_secs(20)).await; // relevé de fond qui dure
        });
        ready.await.unwrap();
        let (g, waited) = tokio::time::timeout(Duration::from_millis(50), lanes.take(Lane::Interactive)).await.expect("la voie d'Alfred attend le relevé de fond");
        assert!(waited < Duration::from_millis(50));
        assert!(g.is_none(), "chaque voie a sa propre connexion");
        drop(g);
        assert!(tokio::time::timeout(Duration::from_millis(50), lanes.take(Lane::Background)).await.is_err(), "une commande de fond à la fois");
        survey.abort();
    }

    /// Demande d'Alfred expirée ou annulée : la voie est libre aussitôt, et sa connexion n'est pas rendue (le
    /// flux IMAP est dans un état inconnu) ; la suivante en ouvre une neuve.
    #[tokio::test]
    async fn abandoned_request_frees_the_lane_at_once() {
        let lanes: Arc<Lanes<u32>> = Arc::default();
        *lanes.take(Lane::Interactive).await.0 = Some(7); // connexion gardée
        // comme `with` : la connexion sort de sa case pendant le travail, et n'y revient qu'en cas de succès
        let work = |l: Arc<Lanes<u32>>| async move {
            let (mut slot, _) = l.take(Lane::Interactive).await;
            let conn = slot.take();
            tokio::time::sleep(Duration::from_secs(20)).await; // Gmail muet
            *slot = conn;
            Ok::<(), Error>(())
        };
        let t = std::time::Instant::now();
        let r = bounded(Some(Duration::from_millis(50)), work(lanes.clone())).await;
        assert!(matches!(&r, Err(Error::Remote(m)) if m.starts_with(TOO_SLOW)), "{r:?}");
        let (slot, waited) = tokio::time::timeout(Duration::from_millis(20), lanes.take(Lane::Interactive)).await.expect("voie libérée");
        assert!(slot.is_none() && waited < Duration::from_millis(20) && t.elapsed() < Duration::from_millis(200), "connexion jetée, sans attendre");
        drop(slot);

        // tour annulé : la tâche est abandonnée (comme l'outil par le pont), même effet
        *lanes.take(Lane::Interactive).await.0 = Some(8);
        let task = tokio::spawn(bounded(None, work(lanes.clone())));
        tokio::time::sleep(Duration::from_millis(20)).await;
        task.abort();
        let _ = task.await;
        let (slot, _) = tokio::time::timeout(Duration::from_millis(20), lanes.take(Lane::Interactive)).await.expect("voie libérée après annulation");
        assert!(slot.is_none());
    }

    /// Extrait : en-tête et début du texte recollés dans l'ordre du serveur, analysés comme un message entier.
    #[test]
    fn brief_fetch_joins_header_and_text() {
        let head = b"From: Claire <claire@example.com>\r\nSubject: Rendez-vous\r\nContent-Type: text/plain; charset=utf-8\r\n\r\n".to_vec();
        let text = b"Bonjour, demain 10 h ?\r\n".to_vec();
        for (line, literals) in [
            ("* 3 FETCH (UID 9 X-GM-MSGID 77 X-GM-THRID 70 BODY[HEADER] {98} BODY[TEXT]<0> {24})", vec![head.clone(), text.clone()]),
            ("* 3 FETCH (UID 9 X-GM-MSGID 77 X-GM-THRID 70 BODY[TEXT]<0> {24} BODY[HEADER] {98})", vec![text.clone(), head.clone()]),
        ] {
            let u = Untagged { line: line.into(), literals };
            let m = parse_fetch(&u.line, &fetched_message(&u).unwrap()).unwrap();
            assert_eq!((m.uid.as_str(), m.subject.as_str(), m.from_address.as_str()), ("9", "Rendez-vous", "claire@example.com"));
            assert_eq!(m.snippet, "Bonjour, demain 10 h ?");
        }
        let flags_only = Untagged { line: "* 4 FETCH (FLAGS (\\Seen))".into(), literals: vec![] };
        assert!(fetched_message(&flags_only).is_none(), "notification sans message : ignorée");
    }

    /// Une connexion n'est gardée qu'après un refus du serveur, jamais après une erreur de transport.
    #[test]
    fn only_transport_errors_drop_the_connection() {
        for gone in ["connexion fermée", "deadline has elapsed", "Connection reset by peer (os error 54)"] {
            assert!(broken(&Error::Imap(gone.into())), "{gone}");
        }
        for fine in ["NO [NONEXISTENT] Unknown Mailbox", "BAD Could not parse command", "caractère de contrôle refusé dans une valeur IMAP"] {
            assert!(!broken(&Error::Imap(fine.into())), "{fine}");
        }
        assert!(!broken(&Error::Remote("message 12 introuvable".into())));
    }

    #[test]
    fn parses_fetch_response() {
        let line = "* 12 FETCH (UID 345 X-GM-MSGID 1789 X-GM-THRID 1700 X-GM-LABELS (\\Inbox \"\\\\Important\") BODY[]<0> {120}";
        let raw = b"From: Claire <claire@example.com>\r\nSubject: =?UTF-8?Q?Contrat_=C3=A0_signer?=\r\nList-Unsubscribe: <mailto:x@y>\r\nMessage-ID: <abc@x>\r\n\r\nBonjour,\r\n  merci de signer.\r\n";
        let m = parse_fetch(line, raw).unwrap();
        assert_eq!((m.uid.as_str(), m.id.as_str(), m.thread_id.as_str()), ("345", "1789", "1700"));
        assert_eq!(m.subject, "Contrat à signer");
        assert_eq!(m.from_address, "claire@example.com");
        assert_eq!(m.snippet, "Bonjour, merci de signer.");
        assert!(m.bulk);
        assert_eq!(m.message_id_header, "<abc@x>");
        assert!(!m.invoice);
        let raw2 = b"From: EDF <noreply@edf.fr>\r\nTo: Moi <moi@example.com>\r\nSubject: Votre facture de novembre\r\n\r\nMontant : 84 euros.\r\n";
        let m2 = parse_fetch(line, raw2).unwrap();
        assert!(m2.invoice);
        assert_eq!(m2.to, vec!["moi@example.com".to_string()]);
    }

    /// Relevé des personnes : la commande ne demande que les en-têtes utiles (jamais le corps ni l'objet), et la
    /// réponse suffit à `refresh_people` (expéditeur, destinataires, date, fil, envoi de masse).
    #[test]
    fn people_survey_fetches_headers_only() {
        assert!(PEOPLE_HEADERS.starts_with("BODY.PEEK[HEADER.FIELDS (") && !PEOPLE_HEADERS.contains("BODY.PEEK[]") && !PEOPLE_HEADERS.contains("SUBJECT"));
        let line = "* 7 FETCH (UID 901 X-GM-MSGID 5551 X-GM-THRID 5550 X-GM-LABELS (\\Inbox) BODY[HEADER.FIELDS (FROM TO DATE LIST-ID LIST-UNSUBSCRIBE)] {160})";
        let raw = b"From: =?UTF-8?Q?L=C3=A9a?= <lea@example.com>\r\nTo: Moi <moi@example.com>, b@example.com\r\nDate: Tue, 15 Dec 2026 09:30:00 +0100\r\nList-Id: <news.example.com>\r\n\r\n";
        let m = parse_fetch(line, raw).unwrap();
        assert_eq!((m.uid.as_str(), m.thread_id.as_str()), ("901", "5550"));
        assert_eq!(m.from_address, "lea@example.com");
        assert_eq!(m.from, "Léa <lea@example.com>");
        assert_eq!(m.to, vec!["moi@example.com".to_string(), "b@example.com".to_string()]);
        assert_eq!(m.date.map(|d| d.to_rfc3339()), Some("2026-12-15T08:30:00+00:00".into()));
        assert!(m.bulk);
        assert!(m.snippet.is_empty() && m.attachments.is_empty());
    }

    /// Attente avant un nouvel essai : doublée à chaque échec, plafonnée à 10 min.
    #[test]
    fn reconnection_backs_off_and_caps() {
        let s: Vec<u64> = (1..=10).map(|n| retry_delay(n).as_secs()).collect();
        assert_eq!(s, vec![5, 10, 20, 40, 80, 160, 320, 600, 600, 600]);
        assert_eq!(retry_delay(u32::MAX).as_secs(), 600);
        assert_eq!(retry_delay(0).as_secs(), 5);
    }

    /// Jeton Google : accès retiré (à relier) contre panne passagère.
    #[test]
    fn token_errors_tell_revocation_from_outage() {
        assert!(crate::google::token_revoked(&format!("accès Gmail refusé (invalid_grant) : {}", crate::google::RELINK)));
        assert!(crate::google::token_revoked("compte Google non relié"));
        assert!(!crate::google::token_revoked("Google indisponible (HTTP 503 Service Unavailable)"));
        assert!(!crate::google::token_revoked("Google injoignable : error sending request"));
    }

    #[test]
    fn attachment_paths_stay_in_documents() {
        assert_eq!(safe_file_name("../../etc/passwd"), "_.._etc_passwd");
        assert_eq!(safe_file_name(".cache"), "cache");
        assert!(documents_subdir("../Bureau").is_err());
        assert!(documents_subdir("Impôts/2026").unwrap().ends_with("Documents/Impôts/2026"));
    }
}
