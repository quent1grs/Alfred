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

    /// Ce qu'Alfred dira : « Monsieur », « Madame » ou le prénom.
    pub fn call(self, name: &str) -> String {
        match self {
            Address::Monsieur => "Monsieur".into(),
            Address::Madame => "Madame".into(),
            Address::FirstName => name.to_string(),
        }
    }
}

/// Tranche d'âge : sert à régler la taille du texte et le débit de la voix, jamais à autre chose.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum AgeRange {
    Under30,
    From30To49,
    From50To69,
    Over70,
    NoAnswer,
}

impl AgeRange {
    pub const ALL: [AgeRange; 5] = [AgeRange::Under30, AgeRange::From30To49, AgeRange::From50To69, AgeRange::Over70, AgeRange::NoAnswer];

    pub fn label(self) -> &'static str {
        match self {
            AgeRange::Under30 => "Moins de 30 ans",
            AgeRange::From30To49 => "30 à 49 ans",
            AgeRange::From50To69 => "50 à 69 ans",
            AgeRange::Over70 => "70 ans et plus",
            AgeRange::NoAnswer => "Je préfère ne pas répondre",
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
    pub age: Option<AgeRange>,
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
    Apple,
    Google,
}

/// Compte Akastan : sauvegarde des réglages seulement (jamais l'empreinte vocale).
pub trait AccountService: Send + Sync {
    /// Connexion par Apple ou Google (navigateur) ; renvoie l'adresse du compte.
    fn sign_in(&self, with: SignIn) -> Pending<String>;
    /// Envoie un code à 6 chiffres à cette adresse (sans mot de passe).
    fn send_code(&self, email: String) -> Pending<()>;
    /// Vérifie le code reçu ; renvoie l'adresse du compte.
    fn verify_code(&self, email: String, code: String) -> Pending<String>;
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

/// Téléphone : Alfred appelle ce numéro pour vérifier qu'il est le bon.
pub trait Telephony: Send + Sync {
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
    fn sign_in(&self, with: SignIn) -> Pending<String> {
        later(1200, move || Ok(match with {
            SignIn::Apple => "vous@icloud.com".into(),
            SignIn::Google => "vous@gmail.com".into(),
        }))
    }
    fn send_code(&self, email: String) -> Pending<()> {
        later(700, move || if email.contains('@') && email.contains('.') { Ok(()) } else { Err("Cette adresse ne semble pas complète.".into()) })
    }
    fn verify_code(&self, email: String, code: String) -> Pending<String> {
        // maquette : tout code à 6 chiffres sauf 000000 est accepté
        later(600, move || if code.len() == 6 && code.chars().all(|c| c.is_ascii_digit()) && code != "000000" { Ok(email) } else { Err("Ce code ne correspond pas. Vérifiez le dernier e-mail reçu.".into()) })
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
