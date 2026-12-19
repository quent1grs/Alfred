//! Messages entre le noyau (`akastand`) et les clients (`akastan`). Version du protocole dans [`VERSION`] : un client
//! d'une autre version est prévenu au lieu de mal se comporter.
//!
//! Flux d'une connexion QUIC :
//! - un flux bidirectionnel de **contrôle** : messages JSON préfixés de leur longueur ([`ToCore`] / [`ToClient`]) ;
//! - un flux unidirectionnel noyau → client pour la **voix d'Alfred** : paquets Opus 24 kHz mono ([`VoiceFrame`]).
//!
//! La voix de Monsieur ne passe jamais par ici : elle est transcrite sur le client, seul le texte part.

use akastan_core::hud::{HudCommand, HudEvent};
use akastan_core::journal::Episode;
use akastan_core::notes::Note;
use akastan_core::settings::Settings;
use serde::{Deserialize, Serialize};

pub const VERSION: u32 = 1;
pub const ALPN: &[u8] = b"akastan/1";
/// Port par défaut du noyau (UDP).
pub const PORT: u16 = 47_470;
/// Port du retour de connexion (Google, Discord) sur chaque appareil : `http://127.0.0.1:53682/callback`.
pub const SSO_CALLBACK_PORT: u16 = 53_682;
/// Taille maximale d'un message de contrôle.
pub const MAX_MESSAGE: usize = 8 << 20;
/// Échantillonnage de la voix d'Alfred.
pub const VOICE_RATE: u32 = 24_000;

/// Client → noyau.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "t", rename_all = "snake_case")]
pub enum ToCore {
    /// Premier message de chaque connexion.
    Hello { version: u32, device: String, platform: String },
    /// Appairage d'un nouvel appareil (seul message accepté d'un appareil inconnu).
    Pair { code: String, device: String, platform: String, profile: ProfileChoice },
    /// Clic, raccourci, menu.
    Event(HudEvent),
    /// Ce que Monsieur vient de dire, transcrit sur le client. `wake` : la phrase commençait par « Alfred ».
    Utterance { text: String, wake: bool },
    /// Option « Scribe » : la phrase (16 kHz, PCM 16 bits, base64) est transcrite par le noyau chez ElevenLabs.
    /// N'est envoyée qu'après « Alfred » reconnu sur l'appareil, ou pendant une conversation.
    UtteranceAudio { pcm16: String, wake: bool },
    /// Monsieur coupe la parole à Alfred (le client a déjà vidé son haut-parleur).
    Interrupt,
    /// Conversation ouverte : Monsieur commence une phrase (`true`), ou elle est écartée sans être envoyée
    /// (`false`). La conversation ne se ferme pas pendant qu'il parle ou que sa phrase est transcrite.
    Hearing { active: bool },
    /// Voix d'Alfred encore en attente de lecture sur le client (ms).
    Playback { pending_ms: u32 },
    /// Secondes depuis la dernière action de Monsieur sur cet appareil (clavier, souris) ; `None` : inconnu.
    Activity { idle_secs: Option<u32> },
    /// Bruit ambiant continu depuis 5 minutes près de cet appareil (dB(A) estimés) : proposition du mode open space.
    Noisy { dba: f32 },
    /// Question avec réponse ([`ToClient::Reply`] de même `id`).
    Request { id: u64, req: Request },
    /// Réponse à [`ToClient::ReadScreen`] : ce qui est au premier plan sur l'appareil (app, fenêtre, sélection,
    /// adresse de la page, texte d'un PDF…), ou une erreur (autorisation refusée…).
    Screen { id: u64, context: Result<serde_json::Value, String> },
    /// Mode apprentissage : gestes de Monsieur relevés depuis le dernier envoi (app, fenêtre, cible
    /// d'accessibilité, texte saisi hors champs secrets).
    Learned { steps: Vec<serde_json::Value> },
    /// Réponse à [`ToClient::Act`].
    Acted { id: u64, result: Result<serde_json::Value, String> },
    /// Résultat réel d'un [`ToClient::System`] (message parti, appel lancé, Raccourci exécuté, ou l'erreur).
    SystemDone { id: u64, result: Result<serde_json::Value, String> },
}

impl ToCore {
    /// Nom du genre de message, pour les journaux (jamais son contenu).
    pub fn kind(&self) -> &'static str {
        match self {
            Self::Hello { .. } => "hello",
            Self::Pair { .. } => "pair",
            Self::Event(_) => "event",
            Self::Utterance { .. } => "utterance",
            Self::UtteranceAudio { .. } => "utterance_audio",
            Self::Interrupt => "interrupt",
            Self::Hearing { .. } => "hearing",
            Self::Playback { .. } => "playback",
            Self::Activity { .. } => "activity",
            Self::Noisy { .. } => "noisy",
            Self::Request { .. } => "request",
            Self::Screen { .. } => "screen",
            Self::Learned { .. } => "learned",
            Self::Acted { .. } => "acted",
            Self::SystemDone { .. } => "system_done",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "t", rename_all = "snake_case")]
pub enum ProfileChoice {
    /// Rejoindre un profil existant (son identifiant).
    Existing { id: String },
    /// Créer un profil (le premier appareil, ou une nouvelle personne).
    New { nickname: String },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "t", rename_all = "snake_case")]
pub enum Request {
    Settings,
    /// Clé MapTiler, pour dessiner la carte sombre sur l'appareil (appareils appairés seulement).
    MapKey,
    /// Empreinte de la voix de Monsieur, pour l'écoute de l'appareil.
    VoiceId,
    PutSettings { settings: Box<Settings> },
    SetSecret { name: String, value: String },
    DeleteSecret { name: String },
    DeleteSecretPrefix { prefix: String },
    Memory,
    ForgetNote { id: String },
    ClearNotes,
    /// Vider un bloc de la mémoire de travail (`None` : tous).
    ClearBlock { name: Option<String> },
    ForgetEpisode { id: String },
    ClearHistory,
    /// Oublier une personne (fiche effacée, jamais réapprise).
    ForgetPerson { address: String },
    /// Oublier une règle de silence.
    ForgetRule { text: String },
    /// Retirer une autonomie accordée à Alfred (il redemandera l'accord).
    RevokeAutonomy { action: String, person: String },
    /// Fournisseurs de connexion réglés par l'administrateur.
    SsoProviders,
    /// Connexion par Google ou Discord : adresse à ouvrir dans le navigateur ; le retour arrive sur
    /// `127.0.0.1:port` de cet appareil. `purpose` : « compte » (se connecter) ou « mail » (Gmail et agenda).
    SsoStart { provider: String, port: u16, purpose: String },
    /// Retour du navigateur (code d'autorisation).
    SsoFinish { state: String, code: String },
    /// Cet appareil se déconnecte du compte.
    SignOut,
    /// Administration (comptes admin seulement).
    Accounts,
    Invite { email: String },
    Uninvite { email: String },
    /// `role` : « admin » ou « membre » ; `active` : accepter (ou suspendre) un compte.
    AccountUpdate { id: String, role: Option<String>, active: Option<bool> },
    AccountRemove { id: String },
    SsoConfig,
    /// Identifiants OAuth d'un fournisseur ; `client_secret` absent : inchangé.
    PutSsoConfig { provider: String, client_id: String, client_secret: Option<String> },
    /// Connexion par e-mail et mot de passe (compte existant).
    PasswordSignIn { email: String, password: Password },
    /// Inscription par e-mail et mot de passe (10 caractères au moins). L'adresse n'est pas vérifiée : le compte
    /// suit l'inscription ouverte, sinon il attend l'accord de l'administrateur.
    PasswordSignUp { email: String, password: Password },
    /// Nouveau mot de passe du compte e-mail de l'appareil (l'actuel d'abord).
    PasswordChange { current: Password, new: Password },
    /// Règle d'inscription : ouverte à tous, domaines d'entreprise admis sans accord.
    PutSignup { public_signup: bool, allowed_domains: Vec<String> },
    /// Nouveau code d'appairage (pour ajouter un appareil).
    PairCode,
    Devices,
    RevokeDevice { id: String },
    Medic,
    /// Ce que le noyau sait faire sur sa machine (agenda du Mac, iMessage, son, navigateur).
    Capabilities,
    /// Voix ElevenLabs du compte du serveur (nom et identifiant), pour les choisir par leur nom.
    Voices,
    /// Essai d'un besoin (conversation, voix…) : bout de phrase, latence.
    Try { need: String },
    /// Fin de l'assistant de démarrage.
    Onboarded,
    /// Compte connecté sur cet appareil, relu (compte en attente : l'administrateur l'a-t-il accepté ?). Accepté :
    /// la liaison se rouvre sur son profil.
    Me,
    /// Modèles proposés par ce fournisseur (lus chez lui) : réglage en cours d'édition, clé tout juste saisie ou, à
    /// défaut, celle du coffre (seulement si l'adresse n'a pas changé : la clé ne part jamais ailleurs).
    ProviderModels { provider: Box<akastan_core::settings::Provider>, key: Option<String> },
    /// Accueil : retient ce numéro (format international) et y passe un court appel d'essai par la ligne OVH.
    TestCall { number: String },
    /// Code à usage unique envoyé par SMS au numéro, pour le vérifier.
    PhoneSendCode { number: String },
    /// Code reçu : le numéro devient celui qu'Alfred appelle.
    PhoneVerifyCode { number: String, code: String },
    /// Redémarrer le noyau (services modifiés) ; les appareils se reconnectent seuls.
    RestartCore,
    /// Rappels et alarmes à venir.
    Reminders,
    /// Banques reliées par Enable Banking.
    BankLinks,
    /// Ouvrir l'autorisation d'une banque (nom tel qu'Enable Banking le connaît, pays « FR »…).
    BankLink { bank: String, country: String },
    /// Adresse de retour de la banque (contient le code) : l'accès est enregistré.
    BankCode { url: String },
    /// Activer ou désactiver une alarme.
    SetReminderActive { id: String, active: bool },
    /// Sauter la prochaine sonnerie d'une alarme.
    SkipReminder { id: String },
    DeleteReminder { id: String },
    /// Suspendre (minutes ; 0 = jusqu'à nouvel ordre) ou reprendre (`None`) alarmes et rappels.
    PauseAlarms { minutes: Option<u32> },
    /// Veilles d'Alfred.
    Watches,
    SetWatchActive { id: String, active: bool },
    DeleteWatch { id: String },
    /// Ce que demande un serveur MCP distant pour s'authentifier (rien, une clé, OAuth).
    McpDetect { name: String, url: String },
    /// Essaie la clé d'un serveur MCP ; gardée dans le coffre si elle est acceptée.
    McpSetKey { name: String, url: String, key: String },
    /// Connexion OAuth : adresse à ouvrir (retour sur `http://127.0.0.1:<port>/callback` de l'appareil).
    McpOauthStart { name: String, url: String, port: u16 },
    /// Retour du navigateur.
    McpOauthFinish { name: String, state: String, code: String, iss: Option<String> },
    /// Oublie la clé ou les jetons d'un serveur.
    McpSignOut { name: String },
    /// Outils d'un serveur MCP (pour choisir ceux qui marchent sans validation).
    McpTools { name: String },
    /// API REST : lit la description OpenAPI (opérations, authentification annoncée).
    RestDetect { name: String, spec: String },
    /// Clé d'une API REST, gardée telle quelle dans le coffre (l'en-tête ou le paramètre vient de la description).
    RestSetKey { name: String, key: String },
    /// Connexion OAuth 2 d'une API REST enregistrée (application déclarée chez le fournisseur).
    RestOauthStart { name: String, port: u16 },
}

/// Noyau → client.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "t", rename_all = "snake_case")]
pub enum ToClient {
    Welcome {
        version: u32,
        profile: String,
        nickname: String,
        onboarded: bool,
        /// Compte connecté sur cet appareil (`None` : personne, ou noyau sans comptes).
        #[serde(default)]
        account: Option<AccountInfo>,
        /// Le noyau a des comptes : sans compte connecté, l'appareil n'accède à aucun profil.
        #[serde(default)]
        accounts_required: bool,
    },
    Paired { profile: String, nickname: String },
    Refused { reason: String },
    Hud(HudCommand),
    /// Une conversation est ouverte : le client écoute sans attendre « Alfred ».
    Conversation { active: bool },
    /// Couper la voix d'Alfred : les paquets de génération inférieure sont jetés.
    Flush { generation: u32 },
    Reply { id: u64, result: Result<Response, String> },
    /// Alfred, pendant une conversation, a besoin de ce que Monsieur regarde : lecture unique, à la demande.
    ReadScreen { id: u64 },
    /// Où sont les cartes du HUD (cadres en points, écran) : réponse par [`ToCore::Screen`] du même `id`.
    HudLayout { id: u64 },
    /// Mode apprentissage (« regarde-moi faire ») : relever les gestes de Monsieur sur tout le Mac, ou arrêter.
    Learn { on: bool },
    /// Geste d'Alfred dans une app du Mac (savoir-faire refait) : `geste` = « lire », « cliquer » ou « saisir »,
    /// élément visé par son nom d'accessibilité dans la fenêtre de `app` (amenée au premier plan).
    Act { id: u64, app: String, geste: String, cible: String, texte: String },
    /// Geste du système dont le noyau attend le résultat ([`ToCore::SystemDone`] de même `id`) : message, appel,
    /// Raccourci.
    System { id: u64, cmd: akastan_core::system::SystemCommand },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "t", rename_all = "snake_case")]
pub enum Response {
    /// Numéro enregistré sans code (le serveur n'envoie pas de SMS) : à vérifier plus tard.
    PhoneSaved,
    SsoProviders { google: bool, discord: bool },
    SsoUrl { url: String, state: String },
    /// Connexion faite. `status` « en_attente » : l'appareil attend l'accord de l'administrateur. `relink` : la
    /// liaison va se rouvrir sur le profil du compte.
    SignedIn { account: AccountInfo, relink: bool },
    Me { account: Option<AccountInfo> },
    /// Modèles annoncés par un fournisseur.
    ProviderModels { id: String, models: Vec<String> },
    /// Droits Gmail et agenda accordés pour ce compte Google.
    MailLinked { email: String },
    Accounts { accounts: Vec<AccountInfo>, invited: Vec<String> },
    SsoConfig { config: SsoConfigInfo },
    Done,
    MapKey { key: Option<String> },
    /// JSON de `akastan_voice::speaker::VoiceId`, `None` sans enrôlement.
    VoiceId { id: Option<String> },
    Settings { settings: Box<Settings>, secrets: Vec<String> },
    Memory {
        notes: Vec<Note>,
        episodes: Vec<Episode>,
        #[serde(default)]
        blocks: Vec<akastan_core::blocks::Block>,
        /// Personnes déduites des échanges (les plus importantes d'abord).
        #[serde(default)]
        people: Vec<akastan_core::people::Person>,
        /// Règles de silence apprises.
        #[serde(default)]
        rules: Vec<String>,
        /// Ce qu'Alfred fait seul (accordé par Monsieur).
        #[serde(default)]
        autonomy: Vec<akastan_core::autonomy::Grant>,
    },
    /// `code` : court, à la maison ; `invitation` : de partout (porte l'empreinte complète du noyau).
    PairCode { code: String, #[serde(default)] invitation: String, expires_in_secs: u32 },
    Devices { devices: Vec<DeviceInfo> },
    Medic { report: MedicReport },
    Capabilities { caps: Capabilities },
    /// (identifiant, nom)
    Voices { voices: Vec<(String, String)> },
    Tried { ok: bool, latency_ms: u32, detail: String },
    Reminders { items: Vec<ReminderInfo> },
    BankLinks { items: Vec<BankLinkInfo> },
    BankLinkUrl { url: String, bank: String },
    Watches { items: Vec<WatchInfo> },
    /// `mode` : none, key ou oauth.
    McpDetected { name: String, mode: String, detail: String },
    McpAuthSet { name: String, auth: akastan_core::settings::McpAuth },
    McpOauthUrl { name: String, url: String },
    McpTools { name: String, tools: Vec<McpToolInfo> },
    /// Description OpenAPI lue : authentification à utiliser, résumé (opérations, mode).
    RestDetected { name: String, auth: akastan_core::settings::McpAuth, detail: String },
}

/// Un outil d'un serveur MCP, pour les réglages.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct McpToolInfo {
    pub name: String,
    pub description: String,
    /// Déclaré en lecture seule par le serveur.
    pub read_only: bool,
}

/// Une veille, pour la page des réglages.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct WatchInfo {
    pub id: String,
    pub instruction: String,
    /// « chaque lundi à 08:00 »…
    pub schedule: String,
    pub next: i64,
    pub last: String,
    pub active: bool,
}

/// Une banque reliée : son nom, la fin de l'accès (AAAA-MM-JJ), le nombre de comptes.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct BankLinkInfo {
    pub bank: String,
    pub until: String,
    pub accounts: usize,
}

/// Un rappel ou une alarme, pour la page des réglages.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ReminderInfo {
    pub id: String,
    /// `rappel` ou `alarme`.
    pub kind: String,
    /// Échéance (millisecondes depuis 1970).
    pub due: i64,
    pub text: String,
    pub daily: bool,
    pub active: bool,
}

/// Un compte Akastan (tenu par le noyau).
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct AccountInfo {
    pub id: String,
    /// « google » ou « discord ».
    pub provider: String,
    pub email: String,
    pub name: String,
    /// « admin » ou « membre ».
    pub role: String,
    /// « actif », « en_attente » (accord de l'administrateur) ou « suspendu ».
    pub status: String,
    pub profile: String,
    pub created_at: i64,
    pub last_login: i64,
}

/// Réglages de connexion vus par l'administrateur (secrets jamais renvoyés).
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct SsoConfigInfo {
    pub google_client_id: String,
    pub google_secret_set: bool,
    pub discord_client_id: String,
    pub discord_secret_set: bool,
    /// Port du retour de connexion sur les appareils (à déclarer chez Discord).
    pub callback_port: u16,
    /// Inscription ouverte (sans accord de l'administrateur).
    #[serde(default)]
    pub public_signup: bool,
    /// Domaines d'entreprise admis sans accord (adresse vérifiée).
    #[serde(default)]
    pub allowed_domains: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct DeviceInfo {
    pub id: String,
    pub name: String,
    pub platform: String,
    pub profile: String,
    pub paired_at: i64,
    pub last_seen: i64,
    pub online: bool,
    /// Cet appareil-ci.
    pub current: bool,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Health {
    Ok,
    Warn,
    Down,
    Off,
}

/// Une ligne d'Alfred Medic : un service, où il tourne, son état, sa latence.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Check {
    pub name: String,
    /// « noyau » ou « cet appareil ».
    pub place: String,
    /// Les données quittent la maison (service en ligne).
    pub cloud: bool,
    pub health: Health,
    pub latency_ms: Option<u32>,
    pub detail: String,
    /// Groupe d'affichage : cerveau, voix, connecteurs, téléphone, système…
    pub group: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct MedicReport {
    pub checks: Vec<Check>,
    pub at: i64,
}

/// Paquet de la voix d'Alfred sur le flux audio : `[génération u32][longueur u16][Opus]`.
pub struct VoiceFrame;

impl VoiceFrame {
    pub fn encode(generation: u32, packet: &[u8]) -> Vec<u8> {
        let mut b = Vec::with_capacity(6 + packet.len());
        b.extend_from_slice(&generation.to_be_bytes());
        b.extend_from_slice(&(packet.len() as u16).to_be_bytes());
        b.extend_from_slice(packet);
        b
    }
}

/// Mot de passe en transit : jamais affiché dans une trace (`Debug` masqué).
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Password(pub String);

impl std::fmt::Debug for Password {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Password(***)")
    }
}

/// Capacités du noyau, selon le système qui l'héberge : ce qui manque s'affiche « Indisponible sur ce serveur ».
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Capabilities {
    /// « macos », « linux »…
    pub os: String,
    /// Agenda et rappels du Mac (EventKit).
    pub eventkit: bool,
    /// Messages du Mac (iMessage, SMS relayés par l'iPhone).
    pub imessage: bool,
    /// Micro et haut-parleur sur la machine du noyau.
    pub audio: bool,
    /// Navigateur intégré (Chromium).
    pub browser: bool,
    /// Autorisations macOS du noyau (absentes hors Mac) : agenda, rappels, accès complet au disque (iMessage).
    pub calendar_access: Option<bool>,
    pub reminders_access: Option<bool>,
    pub full_disk_access: Option<bool>,
}
