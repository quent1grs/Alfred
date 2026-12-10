//! Services derrière l'accueil et les réglages : compte Akastan, empreinte vocale, comptes e-mail, téléphone.
//!
//! L'interface ne parle qu'à des traits ; cette phase les remplit de maquettes qui simulent délais et erreurs. Les
//! vrais services (serveur de comptes, OAuth, ligne SIP Linphone/OVH déjà écrite côté noyau) se brancheront derrière
//! sans toucher aux écrans.
//!
//! Le profil saisi à l'accueil est écrit sur ce Mac après chaque écran (`profil.json`, dossier de configuration) :
//! quitter en route reprend là où on s'était arrêté. Rien ne part sur un serveur.

use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use akastan_core::settings::Settings;
use serde::{Deserialize, Serialize};

// ------------------------------------------------------------------ profil

/// Formule d'adresse : remplace la question « Sexe », intrusive.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Address {
    Monsieur,
    Madame,
    FirstName,
}

impl Address {
    pub const ALL: [Address; 3] = [Address::Monsieur, Address::Madame, Address::FirstName];

    pub fn label(self) -> &'static str {
        match self {
            Address::Monsieur => "Monsieur",
            Address::Madame => "Madame",
            Address::FirstName => "Par mon prénom",
        }
    }

    pub fn key(self) -> &'static str {
        match self {
            Address::Monsieur => "monsieur",
            Address::Madame => "madame",
            Address::FirstName => "prenom",
        }
    }

    pub fn from_key(k: &str) -> Option<Address> {
        Address::ALL.into_iter().find(|a| a.key() == k)
    }

    /// Ce qu'Alfred dira : « Monsieur », « Madame » ou le prénom.
    pub fn call(self, name: &str) -> String {
        match self {
            Address::Monsieur => "Monsieur".into(),
            Address::Madame => "Madame".into(),
            Address::FirstName => name.to_string(),
        }
    }
}

/// Compte e-mail et agenda relié.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum MailProvider {
    Google,
    Microsoft,
    ICloud,
    Other,
}

impl MailProvider {
    pub const ALL: [MailProvider; 4] = [MailProvider::Google, MailProvider::Microsoft, MailProvider::ICloud, MailProvider::Other];

    pub fn label(self) -> &'static str {
        match self {
            MailProvider::Google => "Google",
            MailProvider::Microsoft => "Microsoft (Outlook)",
            MailProvider::ICloud => "iCloud",
            MailProvider::Other => "Autre adresse",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MailAccount {
    pub provider: MailProvider,
    pub address: String,
}

/// Ce que l'accueil a appris, écrit sur ce Mac après chaque écran.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Profile {
    pub name: String,
    pub address: Option<Address>,
    /// Adresse du compte Akastan (facultatif).
    pub account: Option<String>,
    /// Empreinte vocale enregistrée (date, JJ/MM/AAAA) ; elle reste sur ce Mac.
    pub voice_enrolled: Option<String>,
    pub mails: Vec<MailAccount>,
    /// Numéro au format international (+33…).
    pub phone: Option<String>,
    pub phone_verified: bool,
    /// Ambiance choisie pendant l'accueil (0 Violet Alfred, 1 Bleu nuit, 2 Émeraude, 3 Ambre chaud).
    pub ambience: u8,
    /// Écran où reprendre.
    pub step: usize,
    /// Accueil terminé.
    pub done: bool,
}

impl Profile {
    fn path() -> Option<PathBuf> {
        if let Some(d) = std::env::var_os("AKASTAN_CLIENT_DIR") {
            return Some(PathBuf::from(d).join("profil.json"));
        }
        Settings::config_dir().ok().map(|d| d.join("profil.json"))
    }

    pub fn load() -> Self {
        Self::path().and_then(|p| std::fs::read(p).ok()).and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
    }

    /// Écriture atomique (fichier temporaire puis renommage) : une coupure ne laisse jamais un profil à moitié écrit.
    pub fn save(&self) {
        let Some(p) = Self::path() else { return };
        if let Some(dir) = p.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let Ok(bytes) = serde_json::to_vec_pretty(self) else { return };
        let tmp = p.with_extension("json.tmp");
        if std::fs::write(&tmp, bytes).is_ok() {
            let _ = std::fs::rename(&tmp, &p);
        }
    }

    /// Prénom, formule et ambiance gardés par le noyau : ils priment (vrai si le profil local a changé).
    pub fn adopt(&mut self, g: &akastan_core::settings::General) -> bool {
        let before = (self.name.clone(), self.address, self.ambience);
        if !g.first_name.trim().is_empty() {
            self.name = g.first_name.trim().to_string();
        }
        if let Some(a) = Address::from_key(&g.address_form) {
            self.address = Some(a);
        }
        if !g.first_name.is_empty() || !g.address_form.is_empty() {
            self.ambience = g.ambience.min(3);
        }
        before != (self.name.clone(), self.address, self.ambience)
    }

    /// Le profil local vers les réglages du noyau.
    pub fn write_to(&self, g: &mut akastan_core::settings::General) {
        g.first_name = self.name.clone();
        g.address_form = self.address.map(|a| a.key().to_string()).unwrap_or_default();
        g.ambience = self.ambience;
        let call = self.call();
        if !call.is_empty() {
            g.user_name = call;
        }
    }

    /// Reprend ce que le noyau sait (au branchement d'un appareil) et l'enregistre s'il y a du neuf.
    pub fn sync_from(g: &akastan_core::settings::General) {
        let mut p = Self::load();
        if p.adopt(g) {
            p.save();
        }
    }

    /// Comment Alfred s'adresse à vous (prénom par défaut).
    pub fn call(&self) -> String {
        self.address.map(|a| a.call(&self.name)).unwrap_or_else(|| self.name.clone())
    }
}

// ------------------------------------------------------------------ services

/// Réponse asynchrone d'un service ; l'erreur est une phrase prête à afficher.
pub type Pending<T> = Pin<Box<dyn Future<Output = Result<T, String>> + Send>>;

/// Façon d'ouvrir le compte Akastan.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SignIn {
    Google,
    Discord,
}

/// Connexion faite : adresse du compte, et s'il attend encore l'accord de l'administrateur.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SignedIn {
    pub email: String,
    pub pending: bool,
}

/// Compte Akastan, tenu par le noyau : chaque membre de la famille a le sien (et son propre Alfred).
pub trait AccountService: Send + Sync {
    /// Connexion ou inscription par Google ou Discord (navigateur).
    fn sign_in(&self, with: SignIn) -> Pending<SignedIn>;
    /// Connexion (`create` faux) ou inscription par e-mail et mot de passe.
    fn password(&self, email: String, password: String, create: bool) -> Pending<SignedIn>;
}

/// Résultat d'une phrase lue pour l'empreinte vocale.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PhraseCheck {
    Good,
    /// Trop de bruit autour : on recommence la phrase.
    Noisy,
    /// Presque rien entendu.
    TooShort,
}

/// Empreinte vocale, calculée et gardée sur ce Mac.
pub trait VoiceEnrollment: Send + Sync {
    /// Oublie les phrases déjà jugées (nouveau calibrage).
    fn reset(&self) {}
    /// Juge une phrase lue (`pcm` : son à 16 kHz, oublié ensuite) : `voiced` secondes de parole, `noise` niveau du
    /// fond (0 à 1).
    fn check_phrase(&self, pcm: Vec<f32>, voiced: f32, noise: f32) -> Pending<PhraseCheck>;
    /// Calcule et enregistre l'empreinte une fois les phrases lues.
    fn finish(&self) -> Pending<()>;
}

/// Comptes e-mail et agenda : la connexion s'ouvre dans le navigateur.
pub trait MailAccounts: Send + Sync {
    fn connect(&self, provider: MailProvider) -> Pending<String>;
}

/// Téléphone : code reçu par SMS pour vérifier le numéro, puis appel d'essai facultatif.
pub trait Telephony: Send + Sync {
    /// `true` : code envoyé ; `false` : numéro enregistré sans code (le serveur n'envoie pas de SMS).
    fn send_code(&self, number: String) -> Pending<bool>;
    fn verify_code(&self, number: String, code: String) -> Pending<()>;
    fn test_call(&self, number: String) -> Pending<()>;
}

/// Tous les services de l'interface.
#[derive(Clone)]
pub struct Services {
    pub account: Arc<dyn AccountService>,
    pub voice: Arc<dyn VoiceEnrollment>,
    pub mail: Arc<dyn MailAccounts>,
    pub phone: Arc<dyn Telephony>,
}

impl Services {
    /// Maquettes de cette phase.
    pub fn mock() -> Self {
        Self { account: Arc::new(Mock), voice: Arc::new(Mock), mail: Arc::new(Mock), phone: Arc::new(Mock) }
    }
}

/// Maquette : délais réalistes, erreurs sur des cas précis (pour voir les écrans d'erreur).
struct Mock;

/// Attend sans bloquer un fil de l'interface (les maquettes tournent sur l'exécuteur de fond).
fn later<T: Send + 'static>(ms: u64, f: impl FnOnce() -> Result<T, String> + Send + 'static) -> Pending<T> {
    Box::pin(async move {
        let (tx, rx) = tokio::sync::oneshot::channel();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(ms));
            let _ = tx.send(f());
        });
        rx.await.unwrap_or_else(|_| Err("service interrompu".into()))
    })
}

impl AccountService for Mock {
    fn password(&self, email: String, password: String, _create: bool) -> Pending<SignedIn> {
        later(900, move || if password.chars().count() < 10 { Err("Mot de passe trop court : 10 caractères au moins.".into()) } else { Ok(SignedIn { email, pending: false }) })
    }
    fn sign_in(&self, with: SignIn) -> Pending<SignedIn> {
        later(1200, move || Ok(SignedIn { email: match with {
            SignIn::Google => "vous@gmail.com".into(),
            SignIn::Discord => "vous@discord.fr".into(),
        }, pending: false }))
    }
}

impl VoiceEnrollment for Mock {
    fn check_phrase(&self, _pcm: Vec<f32>, voiced: f32, noise: f32) -> Pending<PhraseCheck> {
        later(350, move || Ok(if noise > 0.35 { PhraseCheck::Noisy } else if voiced < 1.0 { PhraseCheck::TooShort } else { PhraseCheck::Good }))
    }
    fn finish(&self) -> Pending<()> {
        later(900, || Ok(()))
    }
}

impl MailAccounts for Mock {
    fn connect(&self, provider: MailProvider) -> Pending<String> {
        later(1400, move || Ok(match provider {
            MailProvider::Google => "vous@gmail.com".into(),
            MailProvider::Microsoft => "vous@outlook.fr".into(),
            MailProvider::ICloud => "vous@icloud.com".into(),
            MailProvider::Other => "vous@exemple.fr".into(),
        }))
    }
}

impl Telephony for Mock {
    fn send_code(&self, number: String) -> Pending<bool> {
        later(1200, move || if number.len() >= 12 { Ok(true) } else { Err("Ce numéro semble incomplet.".into()) })
    }
    fn verify_code(&self, _number: String, code: String) -> Pending<()> {
        later(600, move || if code.trim() == "123456" { Ok(()) } else { Err("Code incorrect (maquette : 123456).".into()) })
    }
    fn test_call(&self, number: String) -> Pending<()> {
        later(2500, move || if number.len() >= 12 { Ok(()) } else { Err("Ce numéro semble incomplet.".into()) })
    }
}

// ------------------------------------------------------------------ numéro de téléphone

/// Chiffres d'un numéro français saisi librement (« 06 12… », « +33 6… », « 0033 6… ») : les 9 chiffres après le 0.
pub fn french_digits(input: &str) -> String {
    let d: String = input.chars().filter(char::is_ascii_digit).collect();
    let d = d.strip_prefix("0033").or_else(|| if input.trim_start().starts_with('+') { d.strip_prefix("33") } else { None }).map(str::to_string).unwrap_or(d);
    let d = d.strip_prefix('0').map(str::to_string).unwrap_or(d);
    d.chars().take(9).collect()
}

/// Mise en forme pendant la saisie : « 06 12 34 56 78 ».
pub fn format_french(input: &str) -> String {
    let d = french_digits(input);
    if d.is_empty() {
        return String::new();
    }
    let full = format!("0{d}");
    full.as_bytes().chunks(2).map(|c| String::from_utf8_lossy(c).into_owned()).collect::<Vec<_>>().join(" ")
}

/// Format international, si le numéro est complet.
pub fn international(input: &str) -> Option<String> {
    let d = french_digits(input);
    (d.len() == 9).then(|| format!("+33{d}"))
}

/// Date du jour, JJ/MM/AAAA.
pub fn today() -> String {
    chrono::Local::now().format("%d/%m/%Y").to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn french_numbers() {
        assert_eq!(format_french("0612345678"), "06 12 34 56 78");
        assert_eq!(format_french("+33 6 12 34 56 78"), "06 12 34 56 78");
        assert_eq!(format_french("0033612345678"), "06 12 34 56 78");
        assert_eq!(format_french("061"), "06 1");
        assert_eq!(international("06 12 34 56 78").as_deref(), Some("+33612345678"));
        assert_eq!(international("06 12"), None);
    }

    #[test]
    fn address_call() {
        assert_eq!(Address::FirstName.call("Marie"), "Marie");
        assert_eq!(Address::Madame.call("Marie"), "Madame");
    }
}
