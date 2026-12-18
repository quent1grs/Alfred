//! Comptes Akastan, tenus par le noyau (`<données>/core/`). Aucun serveur sur Internet : le noyau est le serveur
//! de comptes.
//!
//! - `accounts.json` (0600) : comptes (Google, Discord, ou e-mail et mot de passe), invitations par courriel. Un
//!   compte e-mail n'y garde que l'empreinte Argon2id de son mot de passe (sel aléatoire), jamais le mot de passe.
//! - `sso.json` (0600) : identifiants OAuth réglés par l'administrateur.
//!
//! Règles : le premier compte devient administrateur et garde le profil principal (les données d'avant les
//! comptes) ; un courriel invité entre aussitôt avec son propre profil ; les autres attendent l'accord de
//! l'administrateur. Sans envoi de courriel, une adresse saisie avec un mot de passe n'est pas vérifiée : ni
//! invitation ni domaine d'entreprise ne la font entrer d'office (seule l'inscription ouverte le fait).

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use akastan_core::store::now_ms;
use akastan_link::proto::{AccountInfo, SsoConfigInfo, SSO_CALLBACK_PORT};
use serde::{Deserialize, Serialize};

pub const ADMIN: &str = "admin";
pub const MEMBER: &str = "membre";
pub const ACTIVE: &str = "actif";
pub const PENDING: &str = "en_attente";
pub const SUSPENDED: &str = "suspendu";

#[derive(Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct Account {
    pub id: String,
    pub provider: String,
    /// Identifiant stable chez le fournisseur (`sub` Google, `id` Discord).
    pub subject: String,
    pub email: String,
    pub name: String,
    pub role: String,
    pub status: String,
    /// Profil chiffré de la personne (vide tant que l'administrateur n'a pas accepté le compte).
    pub profile: String,
    pub created_at: i64,
    #[serde(default)]
    pub last_login: i64,
    /// Comptes e-mail : empreinte Argon2id (format PHC) du mot de passe. Jamais envoyée aux appareils.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub password_hash: String,
}

/// Sans l'empreinte du mot de passe : rien de secret dans une trace.
impl std::fmt::Debug for Account {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Account").field("id", &self.id).field("provider", &self.provider).field("email", &self.email).field("role", &self.role).field("status", &self.status).field("profile", &self.profile).finish_non_exhaustive()
    }
}

impl Account {
    pub fn info(&self) -> AccountInfo {
        AccountInfo {
            id: self.id.clone(),
            provider: self.provider.clone(),
            email: self.email.clone(),
            name: self.name.clone(),
            role: self.role.clone(),
            status: self.status.clone(),
            profile: self.profile.clone(),
            created_at: self.created_at,
            last_login: self.last_login,
        }
    }

    pub fn is_admin(&self) -> bool {
        self.role == ADMIN && self.status == ACTIVE
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct Book {
    accounts: Vec<Account>,
    #[serde(default)]
    invited: Vec<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct Client {
    pub client_id: String,
    #[serde(default)]
    pub client_secret: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct SsoConfig {
    #[serde(default)]
    pub google: Client,
    #[serde(default)]
    pub discord: Client,
    /// Inscription ouverte : une personne non invitée entre aussitôt (sinon elle attend l'accord de
    /// l'administrateur). Une ligne de `sso.json` : `"public_signup": true`.
    #[serde(default)]
    pub public_signup: bool,
    /// Domaines d'entreprise (« boite.fr ») : une adresse vérifiée de l'un d'eux entre aussitôt, sans accord.
    #[serde(default)]
    pub allowed_domains: Vec<String>,
}

impl SsoConfig {
    /// Adresse vérifiée par le fournisseur, d'un domaine autorisé (comparaison exacte, en minuscules).
    pub fn domain_allowed(&self, email: &str, verified: bool) -> bool {
        let e = norm(email);
        let Some((local, domain)) = e.rsplit_once('@') else { return false };
        verified && !local.is_empty() && self.allowed_domains.iter().any(|d| norm(d) == domain)
    }

    pub fn client(&self, provider: &str) -> Option<&Client> {
        let c = match provider {
            "google" => &self.google,
            "discord" => &self.discord,
            _ => return None,
        };
        (!c.client_id.is_empty()).then_some(c)
    }

    pub fn info(&self) -> SsoConfigInfo {
        SsoConfigInfo {
            google_client_id: self.google.client_id.clone(),
            google_secret_set: !self.google.client_secret.is_empty(),
            discord_client_id: self.discord.client_id.clone(),
            discord_secret_set: !self.discord.client_secret.is_empty(),
            callback_port: SSO_CALLBACK_PORT,
            public_signup: self.public_signup,
            allowed_domains: self.allowed_domains.clone(),
        }
    }
}

/// Ce que la connexion a donné.
#[derive(Debug, Clone, PartialEq)]
pub enum Outcome {
    /// Compte actif (créé ou retrouvé).
    Active(Account),
    /// Compte créé ou connu, en attente de l'administrateur (ou suspendu).
    Waiting(Account),
}

/// Identité vérifiée auprès du fournisseur.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Identity {
    pub provider: String,
    pub subject: String,
    pub email: String,
    pub email_verified: bool,
    pub name: String,
}

pub struct Accounts {
    dir: PathBuf,
    lock: Mutex<()>,
}

/// Écriture atomique (0600) : fichier temporaire écrit et synchronisé sur disque, puis renommé. Une coupure laisse
/// l'ancien fichier ou le nouveau, jamais un fichier à moitié écrit.
fn write_private(path: &Path, data: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    let tmp = path.with_extension("tmp");
    let mut o = std::fs::OpenOptions::new();
    o.write(true).create(true).truncate(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut o, 0o600);
    let mut f = o.open(&tmp)?;
    f.write_all(data)?;
    f.sync_all()?;
    drop(f);
    std::fs::rename(&tmp, path)?;
    // le renommage lui-même, durable
    #[cfg(unix)]
    if let Some(dir) = path.parent() {
        let _ = std::fs::File::open(dir).and_then(|d| d.sync_all());
    }
    Ok(())
}

fn new_id() -> String {
    let mut b = [0u8; 8];
    let _ = getrandom::fill(&mut b);
    hex::encode(b)
}

fn norm(email: &str) -> String {
    email.trim().to_lowercase()
}

/// Fournisseur des comptes e-mail et mot de passe.
pub const EMAIL: &str = "email";
/// Mot de passe : 10 caractères au moins ; 256 au plus (le hachage coûte, une saisie géante ne doit pas peser).
pub const PASSWORD_MIN: usize = 10;
pub const PASSWORD_MAX: usize = 256;
/// Réponse unique à un échec de connexion : ni l'adresse ni le mot de passe ne sont désignés.
pub const BAD_LOGIN: &str = "E-mail ou mot de passe incorrect.";

/// Adresse e-mail en minuscules, de forme plausible (sans envoi, on ne peut pas faire mieux).
fn check_email(email: &str) -> Result<String, String> {
    let e = email.trim().to_ascii_lowercase();
    let ok = e.len() <= 254 && !e.chars().any(char::is_whitespace) && e.rsplit_once('@').is_some_and(|(l, d)| !l.is_empty() && d.contains('.') && !d.starts_with('.') && !d.ends_with('.'));
    if ok { Ok(e) } else { Err("Adresse e-mail invalide.".into()) }
}

/// Empreinte Argon2id (paramètres recommandés, sel aléatoire) d'un mot de passe. Lent (~20 Mo, quelques dizaines
/// de ms) : à appeler hors du fil asynchrone.
pub fn hash_password(password: &str) -> Result<String, String> {
    use argon2::password_hash::PasswordHasher;
    let n = password.chars().count();
    if n < PASSWORD_MIN {
        return Err(format!("Mot de passe trop court : {PASSWORD_MIN} caractères au moins."));
    }
    if n > PASSWORD_MAX {
        return Err(format!("Mot de passe trop long : {PASSWORD_MAX} caractères au plus."));
    }
    argon2::Argon2::default().hash_password(password.as_bytes()).map(|h| h.to_string()).map_err(|_| "hachage du mot de passe impossible".to_string())
}

/// Le mot de passe correspond-il à l'empreinte ? (comparaison en temps constant, faite par `argon2`). Sans
/// empreinte (compte inconnu), une empreinte factice est vérifiée quand même : même durée, l'adresse ne se trahit pas.
pub fn verify_password(password: &str, hash: Option<&str>) -> bool {
    use argon2::password_hash::PasswordVerifier;
    static DUMMY: OnceLock<String> = OnceLock::new();
    let dummy = DUMMY.get_or_init(|| hash_password("mot-de-passe-factice-jamais-valide").unwrap_or_default());
    let (h, real) = match hash {
        Some(h) => (h, true),
        None => (dummy.as_str(), false),
    };
    if password.chars().count() > PASSWORD_MAX {
        return false;
    }
    let ok = argon2::password_hash::phc::PasswordHash::new(h).is_ok_and(|p| argon2::Argon2::default().verify_password(password.as_bytes(), &p).is_ok());
    ok && real
}

/// Freins aux essais de mot de passe : par adresse (5 échecs) et par appareil (10 échecs), blocage de 15 min.
/// En mémoire : un redémarrage du noyau les remet à zéro.
pub struct Throttle {
    tries: Mutex<HashMap<String, (u32, Instant)>>,
}

impl Default for Throttle {
    fn default() -> Self {
        Self { tries: Mutex::new(HashMap::new()) }
    }
}

const THROTTLE_WINDOW: Duration = Duration::from_secs(15 * 60);

impl Throttle {
    fn limit(key: &str) -> u32 {
        if key.starts_with("mail:") { 5 } else { 10 }
    }

    /// Essai permis ? Sinon, le temps d'attente restant.
    pub fn check(&self, key: &str, now: Instant) -> Result<(), Duration> {
        let t = self.tries.lock().unwrap_or_else(|e| e.into_inner());
        match t.get(key) {
            Some((n, since)) if *n >= Self::limit(key) && now.duration_since(*since) < THROTTLE_WINDOW => Err(THROTTLE_WINDOW - now.duration_since(*since)),
            _ => Ok(()),
        }
    }

    /// Un échec de plus (la fenêtre de 15 min part du premier échec).
    pub fn fail(&self, key: &str, now: Instant) {
        let mut t = self.tries.lock().unwrap_or_else(|e| e.into_inner());
        // pas de croissance sans fin : les fenêtres passées s'oublient
        if t.len() > 10_000 {
            t.retain(|_, (_, since)| now.duration_since(*since) < THROTTLE_WINDOW);
        }
        let e = t.entry(key.to_string()).or_insert((0, now));
        if now.duration_since(e.1) >= THROTTLE_WINDOW {
            *e = (0, now);
        }
        e.0 += 1;
    }

    pub fn ok(&self, key: &str) {
        self.tries.lock().unwrap_or_else(|e| e.into_inner()).remove(key);
    }
}

impl Accounts {
    pub fn new(core_dir: &Path) -> Self {
        let _ = std::fs::create_dir_all(core_dir);
        Self { dir: core_dir.to_path_buf(), lock: Mutex::new(()) }
    }

    /// Comptes du noyau. Fichier absent : serveur vierge. Fichier présent mais vide ou illisible : erreur, jamais
    /// un carnet vide (le premier venu deviendrait administrateur et l'écriture suivante effacerait les comptes).
    fn book(&self) -> Result<Book, String> {
        let path = self.dir.join("accounts.json");
        let bytes = match std::fs::read(&path) {
            Ok(b) => b,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Book::default()),
            Err(e) => return Err(self.unreadable(&e.to_string())),
        };
        serde_json::from_slice(&bytes).map_err(|e| self.unreadable(&e.to_string()))
    }

    fn unreadable(&self, why: &str) -> String {
        tracing::error!(erreur = why, dossier = %self.dir.display(), "accounts.json illisible : comptes bloqués jusqu'à réparation (copie de secours : accounts.json.bak)");
        "Comptes du serveur illisibles : connexion impossible jusqu'à réparation (voir accounts.json.bak).".into()
    }

    /// Enregistre le carnet ; la version précédente, lisible, est gardée en `accounts.json.bak`.
    fn save(&self, b: &Book) -> Result<(), String> {
        let path = self.dir.join("accounts.json");
        let bytes = serde_json::to_vec_pretty(b).map_err(|e| e.to_string())?;
        if let Ok(old) = std::fs::read(&path)
            && serde_json::from_slice::<Book>(&old).is_ok()
        {
            write_private(&path.with_extension("json.bak"), &old).map_err(|e| format!("copie de secours des comptes : {e}"))?;
        }
        write_private(&path, &bytes).map_err(|e| format!("enregistrement des comptes : {e}"))
    }

    /// Lit, modifie et enregistre sous verrou ; rien n'est écrit si le carnet est illisible.
    fn edit<T>(&self, f: impl FnOnce(&mut Book) -> T) -> Result<T, String> {
        let _g = self.lock.lock().unwrap_or_else(|e| e.into_inner());
        let mut b = self.book()?;
        let out = f(&mut b);
        self.save(&b)?;
        Ok(out)
    }

    /// Comptes ; vide si le carnet est illisible (l'erreur est journalisée).
    pub fn list(&self) -> Vec<Account> {
        self.book().map(|b| b.accounts).unwrap_or_default()
    }

    pub fn invited(&self) -> Vec<String> {
        self.book().map(|b| b.invited).unwrap_or_default()
    }

    /// Le noyau a des comptes : un appareil sans compte connecté n'accède plus à aucun profil. Carnet illisible :
    /// `true` (fermé : jamais traité comme un serveur vierge).
    pub fn any(&self) -> bool {
        self.book().map_or(true, |b| !b.accounts.is_empty())
    }

    pub fn get(&self, id: &str) -> Option<Account> {
        self.book().ok()?.accounts.into_iter().find(|a| a.id == id)
    }

    /// Connexion d'une identité vérifiée. `new_profile` crée le profil d'un nouveau membre (son surnom en
    /// argument) et rend son identifiant.
    /// Serveur ouvert aux appareils inconnus (salle d'attente sans code d'appairage) : seulement une fois un
    /// administrateur en place (sinon le premier venu le deviendrait) et une connexion Google ou Discord réglée.
    pub fn open_server(&self) -> bool {
        let c = self.sso();
        self.list().iter().any(|a| a.is_admin() && a.status == ACTIVE) && (c.client("google").is_some() || c.client("discord").is_some())
    }

    pub fn sign_in(&self, who: &Identity, new_profile: impl FnOnce(&str) -> Result<String, String>) -> Result<Outcome, String> {
        self.enter(who, None, new_profile)
    }

    /// Connexion (`password_hash` absent) ou inscription par e-mail (`password_hash` : empreinte du nouveau mot de
    /// passe ; refusée si le compte existe déjà).
    fn enter(&self, who: &Identity, password_hash: Option<String>, new_profile: impl FnOnce(&str) -> Result<String, String>) -> Result<Outcome, String> {
        let c = self.sso();
        let (public, allowed) = (c.public_signup, c.domain_allowed(&who.email, who.email_verified));
        self.edit(|b| {
            let now = now_ms();
            // inscription par mot de passe sur une adresse déjà prise par un compte Google ou Discord : refusée (adresse
            // non vérifiée ; elle ne doit ni doubler ni rejoindre ce compte)
            if password_hash.is_some()
                && let Some(other) = b.accounts.iter().find(|a| !who.email.is_empty() && norm(&a.email) == norm(&who.email))
            {
                let with = match other.provider.as_str() {
                    "google" => "Google",
                    "discord" => "Discord",
                    _ => "votre mot de passe",
                };
                return Err(format!("Un compte existe déjà avec cette adresse : connectez-vous avec {with}."));
            }
            if let Some(a) = b.accounts.iter_mut().find(|a| a.provider == who.provider && a.subject == who.subject) {
                if password_hash.is_some() {
                    return Err("Un compte existe déjà avec cette adresse : connectez-vous.".into());
                }
                a.last_login = now;
                if !who.email.is_empty() {
                    a.email = who.email.clone();
                }
                if !who.name.is_empty() {
                    a.name = who.name.clone();
                }
                return Ok(if a.status == ACTIVE { Outcome::Active(a.clone()) } else { Outcome::Waiting(a.clone()) });
            }
            let first = b.accounts.is_empty();
            let email = norm(&who.email);
            // une invitation ne vaut que pour une adresse vérifiée par le fournisseur
            let invited = who.email_verified && !email.is_empty() && b.invited.iter().any(|e| norm(e) == email);
            let nickname = if who.name.trim().is_empty() { email.split('@').next().unwrap_or("Membre").to_string() } else { who.name.clone() };
            let (role, status, profile) = if first {
                (ADMIN, ACTIVE, akastan_core::profiles::MAIN.to_string())
            } else if invited || allowed || public {
                (MEMBER, ACTIVE, new_profile(&nickname)?)
            } else {
                (MEMBER, PENDING, String::new())
            };
            let a = Account {
                id: new_id(),
                provider: who.provider.clone(),
                subject: who.subject.clone(),
                email: who.email.clone(),
                name: who.name.clone(),
                role: role.into(),
                status: status.into(),
                profile,
                created_at: now,
                last_login: now,
                password_hash: password_hash.unwrap_or_default(),
            };
            if invited {
                b.invited.retain(|e| norm(e) != email);
            }
            b.accounts.push(a.clone());
            Ok(if a.status == ACTIVE { Outcome::Active(a) } else { Outcome::Waiting(a) })
        })?
    }

    pub fn invite(&self, email: &str) -> Result<(), String> {
        let e = norm(email);
        if !e.contains('@') || e.len() > 254 {
            return Err("adresse invalide".into());
        }
        self.edit(|b| {
            if !b.invited.contains(&e) {
                b.invited.push(e);
            }
        })
    }

    pub fn uninvite(&self, email: &str) -> Result<(), String> {
        let e = norm(email);
        self.edit(|b| b.invited.retain(|x| *x != e))
    }

    /// Change le rôle ou l'état d'un compte. Accepter un compte sans profil lui en crée un. Le dernier
    /// administrateur actif ne peut pas être rétrogradé ni suspendu.
    pub fn update(&self, id: &str, role: Option<&str>, active: Option<bool>, new_profile: impl FnOnce(&str) -> Result<String, String>) -> Result<Account, String> {
        self.edit(|b| {
            let admins = b.accounts.iter().filter(|a| a.is_admin()).count();
            let a = b.accounts.iter_mut().find(|a| a.id == id).ok_or("compte inconnu")?;
            let losing_admin = a.is_admin() && (role.is_some_and(|r| r != ADMIN) || active == Some(false));
            if losing_admin && admins <= 1 {
                return Err("il faut au moins un administrateur actif".into());
            }
            if let Some(r) = role {
                if r != ADMIN && r != MEMBER {
                    return Err("rôle inconnu".into());
                }
                a.role = r.into();
            }
            match active {
                Some(true) => {
                    if a.profile.is_empty() {
                        let nick = if a.name.is_empty() { a.email.clone() } else { a.name.clone() };
                        a.profile = new_profile(&nick)?;
                    }
                    a.status = ACTIVE.into();
                }
                Some(false) => a.status = SUSPENDED.into(),
                None => {}
            }
            Ok(a.clone())
        })?
    }

    /// Secours d'un serveur sans écran (`akastand admin promote`) : le compte de cette adresse
    /// devient administrateur actif, avec un profil s'il n'en avait pas.
    pub fn promote(&self, email: &str, new_profile: impl FnOnce(&str) -> Result<String, String>) -> Result<Account, String> {
        let email = email.trim().to_lowercase();
        let ids: Vec<String> = self.book()?.accounts.into_iter().filter(|a| a.email == email).map(|a| a.id).collect();
        match ids.as_slice() {
            [] => Err(format!("aucun compte pour {email} : connectez-vous d'abord une fois avec cette adresse")),
            [id] => self.update(id, Some(ADMIN), Some(true), new_profile),
            _ => Err(format!("plusieurs comptes pour {email} (Google, Discord, mot de passe) : réglez-le depuis Administration")),
        }
    }

    /// Retire un compte (son profil et ses données restent sur le noyau).
    pub fn remove(&self, id: &str) -> Result<(), String> {
        self.edit(|b| {
            let admins = b.accounts.iter().filter(|a| a.is_admin()).count();
            if b.accounts.iter().any(|a| a.id == id && a.is_admin()) && admins <= 1 {
                return Err("il faut au moins un administrateur actif".into());
            }
            b.accounts.retain(|a| a.id != id);
            Ok(())
        })?
    }

    pub fn sso(&self) -> SsoConfig {
        std::fs::read(self.dir.join("sso.json")).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
    }

    /// Inscription par e-mail : `hash` vient de [`hash_password`] (calculé hors du verrou, c'est lent).
    pub fn password_sign_up(&self, email: &str, hash: String, new_profile: impl FnOnce(&str) -> Result<String, String>) -> Result<Outcome, String> {
        let email = check_email(email)?;
        // adresse non vérifiée (pas de courriel envoyé) : ni invitation ni domaine d'entreprise ne s'appliquent
        let who = Identity { provider: EMAIL.into(), subject: email.clone(), email, email_verified: false, name: String::new() };
        self.enter(&who, Some(hash), new_profile)
    }

    /// Empreinte du mot de passe d'un compte e-mail (rien s'il n'existe pas).
    /// Nouvelle empreinte du mot de passe d'un compte e-mail.
    pub fn set_password(&self, id: &str, hash: String) -> Result<(), String> {
        self.edit(|b| {
            let a = b.accounts.iter_mut().find(|a| a.id == id && a.provider == EMAIL).ok_or("ce compte ne se connecte pas par mot de passe")?;
            a.password_hash = hash;
            Ok(())
        })?
    }

    pub fn password_hash_of(&self, email: &str) -> Option<String> {
        let e = norm(email);
        self.book().ok()?.accounts.into_iter().find(|a| a.provider == EMAIL && a.subject == e).map(|a| a.password_hash).filter(|h| !h.is_empty())
    }

    /// Connexion par e-mail, mot de passe déjà vérifié : dernier passage noté, état du compte.
    pub fn password_signed_in(&self, email: &str) -> Result<Outcome, String> {
        let e = norm(email);
        self.edit(|b| {
            let a = b.accounts.iter_mut().find(|a| a.provider == EMAIL && a.subject == e).ok_or(BAD_LOGIN)?;
            a.last_login = now_ms();
            Ok(if a.status == ACTIVE { Outcome::Active(a.clone()) } else { Outcome::Waiting(a.clone()) })
        })?
    }

    pub fn put_sso(&self, provider: &str, client_id: &str, client_secret: Option<&str>) -> Result<(), String> {
        let _g = self.lock.lock().unwrap_or_else(|e| e.into_inner());
        let mut c = self.sso();
        let slot = match provider {
            "google" => &mut c.google,
            "discord" => &mut c.discord,
            _ => return Err("fournisseur inconnu".into()),
        };
        slot.client_id = client_id.trim().to_string();
        if let Some(s) = client_secret {
            slot.client_secret = s.trim().to_string();
        }
        let bytes = serde_json::to_vec_pretty(&c).map_err(|e| e.to_string())?;
        write_private(&self.dir.join("sso.json"), &bytes).map_err(|e| e.to_string())
    }

    /// Règle d'inscription : ouverte à tous, et domaines d'entreprise admis sans accord.
    pub fn put_signup(&self, public_signup: bool, allowed_domains: &[String]) -> Result<(), String> {
        let mut domains = Vec::new();
        for d in allowed_domains {
            let t = norm(d);
            let t = t.trim_start_matches('@');
            if t.is_empty() {
                continue;
            }
            // un domaine nu (pas d'adresse, de chemin ni de port)
            if akastan_link::transport::server_domain(t).as_deref() != Some(t) {
                return Err(format!("domaine invalide : {d}"));
            }
            if !domains.iter().any(|x| x == t) {
                domains.push(t.to_string());
            }
        }
        let _g = self.lock.lock().unwrap_or_else(|e| e.into_inner());
        let mut c = self.sso();
        c.public_signup = public_signup;
        c.allowed_domains = domains;
        let bytes = serde_json::to_vec_pretty(&c).map_err(|e| e.to_string())?;
        write_private(&self.dir.join("sso.json"), &bytes).map_err(|e| e.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn who(sub: &str, email: &str, verified: bool) -> Identity {
        Identity { provider: "google".into(), subject: sub.into(), email: email.into(), email_verified: verified, name: String::new() }
    }

    #[test]
    fn first_is_admin_invited_enter_others_wait() {
        let dir = std::env::temp_dir().join(format!("akastan-accounts-{}", std::process::id()));
        let acc = Accounts::new(&dir);
        assert!(!acc.open_server(), "sans administrateur, jamais ouvert");
        let mut n = 0;
        let mut mk = |_: &str| {
            n += 1;
            Ok(format!("p{n}"))
        };
        let Outcome::Active(admin) = acc.sign_in(&who("1", "a@x.fr", true), &mut mk).unwrap() else { panic!() };
        assert_eq!((admin.role.as_str(), admin.profile.as_str()), (ADMIN, akastan_core::profiles::MAIN));
        acc.invite("B@x.fr").unwrap();
        // invitation : seulement avec une adresse vérifiée
        assert!(matches!(acc.sign_in(&who("2", "b@x.fr", false), &mut mk).unwrap(), Outcome::Waiting(_)));
        let Outcome::Active(b) = acc.sign_in(&who("3", "b@x.fr", true), &mut mk).unwrap() else { panic!() };
        assert_eq!(b.profile, "p1");
        assert!(acc.invited().is_empty());
        // retour du même compte : retrouvé
        assert!(matches!(acc.sign_in(&who("1", "a@x.fr", true), &mut mk).unwrap(), Outcome::Active(a) if a.id == admin.id));
        // l'unique administrateur ne peut pas se suspendre
        assert!(acc.update(&admin.id, None, Some(false), &mut mk).is_err());
        assert!(acc.remove(&admin.id).is_err());
        assert!(acc.update(&admin.id, Some(MEMBER), None, &mut mk).is_err(), "ni se rétrograder");
        // un administrateur suspendu ne compte pas : le dernier actif reste protégé
        let b_admin = acc.update(&b.id, Some(ADMIN), None, &mut mk).unwrap();
        acc.update(&b_admin.id, None, Some(false), &mut mk).unwrap();
        assert!(acc.update(&admin.id, Some(MEMBER), None, &mut mk).is_err());
        // accepter un compte en attente lui crée un profil
        let waiting = acc.list().into_iter().find(|a| a.status == PENDING).unwrap();
        let ok = acc.update(&waiting.id, None, Some(true), &mut mk).unwrap();
        assert_eq!((ok.status.as_str(), ok.profile.as_str()), (ACTIVE, "p2"));
        acc.put_sso("google", " id ", Some("s")).unwrap();
        acc.put_sso("google", "id2", None).unwrap();
        assert_eq!(acc.sso().google, Client { client_id: "id2".into(), client_secret: "s".into() });
        // administrateur en place et connexion réglée : serveur ouvert aux appareils inconnus
        assert!(acc.open_server());
        // inscription ouverte (une ligne de sso.json) : une inconnue entre aussitôt
        assert!(matches!(acc.sign_in(&who("4", "c@x.fr", true), &mut mk).unwrap(), Outcome::Waiting(_)));
        let mut c = acc.sso();
        c.public_signup = true;
        std::fs::write(dir.join("sso.json"), serde_json::to_vec(&c).unwrap()).unwrap();
        assert!(matches!(acc.sign_in(&who("5", "d@x.fr", true), &mut mk).unwrap(), Outcome::Active(_)));
        // secours sans écran : un membre devient administrateur actif
        let d = acc.promote(" D@x.fr ", &mut mk).unwrap();
        assert!(d.is_admin());
        assert!(acc.promote("inconnu@x.fr", &mut mk).is_err());
        // une adresse à deux comptes : pas de choix à l'aveugle
        assert!(acc.promote("b@x.fr", &mut mk).is_err());
        // deux administrateurs actifs : l'un peut redevenir membre
        acc.update(&d.id, Some(MEMBER), None, &mut mk).unwrap();
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn argon2id_hashes_are_salted_and_verified() {
        assert!(hash_password("court").is_err(), "10 caractères au moins");
        let h = hash_password("cheval-batterie-agrafe").unwrap();
        assert!(h.starts_with("$argon2id$"), "{h}");
        assert!(!h.contains("cheval"));
        assert_ne!(h, hash_password("cheval-batterie-agrafe").unwrap(), "sel aléatoire");
        assert!(verify_password("cheval-batterie-agrafe", Some(&h)));
        assert!(!verify_password("cheval-batterie-agrafE", Some(&h)));
        // compte inconnu : toujours non, après le même travail
        assert!(!verify_password("cheval-batterie-agrafe", None));
        assert!(!verify_password(&"x".repeat(PASSWORD_MAX + 1), Some(&h)));
    }

    #[test]
    fn throttle_blocks_then_forgets() {
        let t = Throttle::default();
        let now = Instant::now();
        for _ in 0..5 {
            assert!(t.check("mail:a@x.fr", now).is_ok());
            t.fail("mail:a@x.fr", now);
        }
        assert!(t.check("mail:a@x.fr", now).is_err(), "5 échecs : bloqué");
        assert!(t.check("mail:b@x.fr", now).is_ok(), "une autre adresse ne l'est pas");
        // l'appareil a droit à 10 échecs
        for _ in 0..9 {
            t.fail("dev:f", now);
        }
        assert!(t.check("dev:f", now).is_ok());
        t.fail("dev:f", now);
        assert!(t.check("dev:f", now).is_err());
        // 15 min plus tard : de nouveau permis
        assert!(t.check("mail:a@x.fr", now + THROTTLE_WINDOW).is_ok());
        t.ok("dev:f");
        assert!(t.check("dev:f", now).is_ok());
    }

    #[test]
    fn email_sign_up_refuses_an_address_taken_by_sso() {
        let dir = std::env::temp_dir().join(format!("akastan-dup-{}", std::process::id()));
        let book = Accounts::new(&dir);
        let google = Identity { provider: "google".into(), subject: "g1".into(), email: "Ana@Boite.fr".into(), email_verified: true, name: "Ana".into() };
        book.enter(&google, None, |_| Ok("p".into())).unwrap();
        let e = book.password_sign_up("ana@boite.fr", "h".into(), |_| Ok("p".into())).unwrap_err();
        assert!(e.contains("Google"), "{e}");
        assert_eq!(book.book().unwrap().accounts.len(), 1);
    }

    /// `accounts.json` vide ou corrompu : aucune connexion ne crée d'administrateur, rien n'écrase le fichier, et
    /// le serveur reste fermé (jamais traité comme vierge).
    #[test]
    fn unreadable_accounts_fail_closed() {
        for (i, bad) in [&b""[..], b"{\"accounts\": [", b"\x00\x00garbage"].into_iter().enumerate() {
            let dir = std::env::temp_dir().join(format!("akastan-bad-{}-{i}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            let book = Accounts::new(&dir);
            std::fs::write(dir.join("accounts.json"), bad).unwrap();
            let who = Identity { provider: "google".into(), subject: "intrus".into(), email: "intrus@x.fr".into(), email_verified: true, name: "Intrus".into() };
            assert!(book.sign_in(&who, |_| Ok("p".into())).is_err());
            assert!(book.password_sign_up("intrus@x.fr", "h".into(), |_| Ok("p".into())).is_err());
            assert!(book.invite("a@b.fr").is_err());
            assert!(book.promote("intrus@x.fr", |_| Ok("p".into())).is_err());
            assert!(book.any(), "jamais vierge");
            assert!(book.list().is_empty() && book.get("x").is_none() && !book.open_server());
            assert_eq!(std::fs::read(dir.join("accounts.json")).unwrap(), bad, "fichier d'origine intact");
            assert!(!dir.join("accounts.json.bak").exists());
            let _ = std::fs::remove_dir_all(&dir);
        }
    }

    /// Écriture atomique et copie de secours : la version précédente reste lisible en `accounts.json.bak`.
    #[test]
    fn saves_keep_a_backup() {
        let dir = std::env::temp_dir().join(format!("akastan-bak-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let book = Accounts::new(&dir);
        let who = Identity { provider: "google".into(), subject: "g1".into(), email: "ana@boite.fr".into(), email_verified: true, name: "Ana".into() };
        assert!(matches!(book.sign_in(&who, |_| Ok("p".into())).unwrap(), Outcome::Active(a) if a.is_admin()));
        assert!(!dir.join("accounts.json.bak").exists(), "rien à sauvegarder au premier enregistrement");
        book.invite("leo@boite.fr").unwrap();
        let bak: Book = serde_json::from_slice(&std::fs::read(dir.join("accounts.json.bak")).unwrap()).unwrap();
        assert_eq!((bak.accounts.len(), bak.invited.len()), (1, 0));
        assert_eq!(book.invited(), vec!["leo@boite.fr".to_string()]);
        assert!(!dir.join("accounts.tmp").exists());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            for f in ["accounts.json", "accounts.json.bak"] {
                assert_eq!(std::fs::metadata(dir.join(f)).unwrap().permissions().mode() & 0o777, 0o600, "{f}");
            }
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn email_accounts_never_bypass_domains_or_invitations() {
        let dir = std::env::temp_dir().join(format!("akastan-email-{}", std::process::id()));
        let acc = Accounts::new(&dir);
        let mut n = 0;
        let mut mk = |_: &str| {
            n += 1;
            Ok(format!("p{n}"))
        };
        let h = || hash_password("mot-de-passe-solide").unwrap();
        // premier compte : administrateur, même par e-mail
        let Outcome::Active(admin) = acc.password_sign_up("  Admin@X.fr ", h(), &mut mk).unwrap() else { panic!() };
        assert_eq!((admin.role.as_str(), admin.email.as_str(), admin.provider.as_str()), (ADMIN, "admin@x.fr", EMAIL));
        assert!(!format!("{admin:?}").contains("argon2"), "empreinte absente des traces");
        assert!(acc.password_sign_up("admin@x.fr", h(), &mut mk).is_err(), "déjà inscrit");
        assert!(acc.password_sign_up("pas-une-adresse", h(), &mut mk).is_err());
        // domaine d'entreprise et invitation : sans adresse vérifiée, en attente
        acc.put_signup(false, &["boite.fr".into()]).unwrap();
        acc.invite("ines@x.fr").unwrap();
        assert!(matches!(acc.password_sign_up("ana@boite.fr", h(), &mut mk).unwrap(), Outcome::Waiting(_)));
        assert!(matches!(acc.password_sign_up("ines@x.fr", h(), &mut mk).unwrap(), Outcome::Waiting(_)));
        assert_eq!(acc.invited(), vec!["ines@x.fr".to_string()], "l'invitation reste pour Google ou Discord");
        // inscription ouverte : actif
        acc.put_signup(true, &[]).unwrap();
        assert!(matches!(acc.password_sign_up("zoe@y.fr", h(), &mut mk).unwrap(), Outcome::Active(_)));
        // connexion : l'empreinte stockée vérifie le mot de passe
        let stored = acc.password_hash_of("ZOE@y.fr").unwrap();
        assert!(verify_password("mot-de-passe-solide", Some(&stored)));
        assert!(matches!(acc.password_signed_in("zoe@y.fr").unwrap(), Outcome::Active(_)));
        assert!(acc.password_hash_of("inconnu@y.fr").is_none());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn allowed_domains_enter_only_verified_and_exact() {
        let dir = std::env::temp_dir().join(format!("akastan-domains-{}", std::process::id()));
        let acc = Accounts::new(&dir);
        let mut n = 0;
        let mut mk = |_: &str| {
            n += 1;
            Ok(format!("p{n}"))
        };
        acc.sign_in(&who("0", "admin@x.fr", true), &mut mk).unwrap();
        assert!(acc.put_signup(false, &["boite.fr/x".into()]).is_err(), "pas d'adresse ni de chemin");
        acc.put_signup(false, &[" @Boite.FR ".into(), "boite.fr".into()]).unwrap();
        assert_eq!(acc.sso().allowed_domains, vec!["boite.fr".to_string()]);
        // domaine admis, adresse vérifiée (casse indifférente) : actif aussitôt
        assert!(matches!(acc.sign_in(&who("1", "Ana@BOITE.fr", true), &mut mk).unwrap(), Outcome::Active(_)));
        // non vérifiée, sous-domaine, domaine voisin ou piégé : en attente
        for (sub, email, v) in [("2", "b@boite.fr", false), ("3", "c@x.boite.fr", true), ("4", "d@fausseboite.fr", true), ("5", "e@boite.fr.pirate.com", true)] {
            assert!(matches!(acc.sign_in(&who(sub, email, v), &mut mk).unwrap(), Outcome::Waiting(_)), "{email}");
        }
        let _ = std::fs::remove_dir_all(dir);
    }
}
