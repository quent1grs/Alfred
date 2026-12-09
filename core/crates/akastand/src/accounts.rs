//! Comptes Akastan, tenus par le noyau (`<données>/core/`). Aucun serveur sur Internet : le noyau est le serveur
//! de comptes.
//!
//! - `accounts.json` (0600) : comptes (Google ou Discord), invitations par courriel.
//! - `sso.json` (0600) : identifiants OAuth réglés par l'administrateur.
//!
//! Règles : le premier compte devient administrateur et garde le profil principal (les données d'avant les
//! comptes) ; un courriel invité entre aussitôt avec son propre profil ; les autres attendent l'accord de
//! l'administrateur.

use std::path::{Path, PathBuf};
use std::sync::Mutex;

use akastan_core::store::now_ms;
use akastan_link::proto::{AccountInfo, SsoConfigInfo, SSO_CALLBACK_PORT};
use serde::{Deserialize, Serialize};

pub const ADMIN: &str = "admin";
pub const MEMBER: &str = "membre";
pub const ACTIVE: &str = "actif";
pub const PENDING: &str = "en_attente";
pub const SUSPENDED: &str = "suspendu";

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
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

fn write_private(path: &Path, data: &[u8]) -> std::io::Result<()> {
    let tmp = path.with_extension("tmp");
    #[cfg(unix)]
    {
        use std::io::Write;
        use std::os::unix::fs::OpenOptionsExt;
        let mut f = std::fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(&tmp)?;
        f.write_all(data)?;
    }
    #[cfg(not(unix))]
    std::fs::write(&tmp, data)?;
    std::fs::rename(tmp, path)
}

fn new_id() -> String {
    let mut b = [0u8; 8];
    let _ = getrandom::fill(&mut b);
    hex::encode(b)
}

fn norm(email: &str) -> String {
    email.trim().to_lowercase()
}

impl Accounts {
    pub fn new(core_dir: &Path) -> Self {
        let _ = std::fs::create_dir_all(core_dir);
        Self { dir: core_dir.to_path_buf(), lock: Mutex::new(()) }
    }

    fn book(&self) -> Book {
        std::fs::read(self.dir.join("accounts.json")).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
    }

    fn save(&self, b: &Book) {
        if let Ok(bytes) = serde_json::to_vec_pretty(b) {
            let _ = write_private(&self.dir.join("accounts.json"), &bytes);
        }
    }

    fn edit<T>(&self, f: impl FnOnce(&mut Book) -> T) -> T {
        let _g = self.lock.lock().unwrap_or_else(|e| e.into_inner());
        let mut b = self.book();
        let out = f(&mut b);
        self.save(&b);
        out
    }

    pub fn list(&self) -> Vec<Account> {
        self.book().accounts
    }

    pub fn invited(&self) -> Vec<String> {
        self.book().invited
    }

    /// Le noyau a des comptes : un appareil sans compte connecté n'accède plus à aucun profil.
    pub fn any(&self) -> bool {
        !self.book().accounts.is_empty()
    }

    pub fn get(&self, id: &str) -> Option<Account> {
        self.book().accounts.into_iter().find(|a| a.id == id)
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
        let c = self.sso();
        let (public, allowed) = (c.public_signup, c.domain_allowed(&who.email, who.email_verified));
        self.edit(|b| {
            let now = now_ms();
            if let Some(a) = b.accounts.iter_mut().find(|a| a.provider == who.provider && a.subject == who.subject) {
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
            };
            if invited {
                b.invited.retain(|e| norm(e) != email);
            }
            b.accounts.push(a.clone());
            Ok(if a.status == ACTIVE { Outcome::Active(a) } else { Outcome::Waiting(a) })
        })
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
        });
        Ok(())
    }

    pub fn uninvite(&self, email: &str) {
        let e = norm(email);
        self.edit(|b| b.invited.retain(|x| *x != e));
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
        })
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
        })
    }

    pub fn sso(&self) -> SsoConfig {
        std::fs::read(self.dir.join("sso.json")).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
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
