//! Services réels de l'accueil, par le noyau : compte (Google, Discord), Gmail et agenda reliés par Google, appel
//! d'essai. La connexion s'ouvre dans le navigateur ; le noyau garde les secrets.

use std::sync::{Arc, LazyLock};

use akastan_link::client::Remote;
use akastan_link::proto::{Request, Response};

use crate::services::{AccountService, MailAccounts, MailProvider, Pending, Services, SignIn, SignedIn, Telephony, VoiceEnrollment};

/// Exécuteur des connexions (port de retour du navigateur) : un fil, réveillé seulement pendant l'accueil.
static RUNTIME: LazyLock<Option<tokio::runtime::Runtime>> =
    LazyLock::new(|| tokio::runtime::Builder::new_multi_thread().worker_threads(1).thread_name("akastan-compte").enable_all().build().ok());

fn on_runtime<T: Send + 'static>(fut: impl std::future::Future<Output = Result<T, String>> + Send + 'static) -> Pending<T> {
    Box::pin(async move {
        let Some(rt) = RUNTIME.as_ref() else { return Err("exécuteur indisponible".into()) };
        rt.spawn(fut).await.unwrap_or_else(|_| Err("connexion interrompue".into()))
    })
}

/// Relie un compte Google (Gmail et agenda) au profil, depuis les Réglages ; `add` : un compte de plus, choisi dans
/// la fenêtre de Google. Rend l'adresse reliée.
pub fn link_google(remote: Remote, add: bool) -> Pending<String> {
    on_runtime(async move {
        match akastan_link::client::sso(&remote, "google", if add { "mail_add" } else { "mail" }, open_browser).await? {
            Response::MailLinked { email } => Ok(email),
            _ => Err("Réponse inattendue du noyau.".into()),
        }
    })
}

fn open_browser(url: &str) {
    let _ = std::process::Command::new("open").arg(url).spawn();
}

pub struct Live {
    remote: Remote,
}

impl Live {
    pub fn services(remote: Remote, voice: Arc<dyn VoiceEnrollment>) -> Services {
        let live = Arc::new(Self { remote });
        Services { account: live.clone(), voice, mail: live.clone(), phone: live }
    }
}

impl AccountService for Live {
    fn password(&self, email: String, password: String, create: bool) -> Pending<SignedIn> {
        let r = self.remote.clone();
        on_runtime(async move {
            let password = akastan_link::proto::Password(password);
            let req = if create { Request::PasswordSignUp { email, password } } else { Request::PasswordSignIn { email, password } };
            match r.call(req).await? {
                Response::SignedIn { account, .. } => match account.status.as_str() {
                    "suspendu" => Err("Ce compte est suspendu par l'administrateur.".into()),
                    s => Ok(SignedIn { email: account.email, pending: s == "en_attente" }),
                },
                _ => Err("Réponse inattendue du noyau.".into()),
            }
        })
    }
    fn sign_in(&self, with: SignIn) -> Pending<SignedIn> {
        let r = self.remote.clone();
        let provider = match with {
            SignIn::Google => "google",
            SignIn::Discord => "discord",
        };
        on_runtime(async move {
            match akastan_link::client::sso(&r, provider, "signin", open_browser).await? {
                Response::SignedIn { account, .. } => match account.status.as_str() {
                    "suspendu" => Err("Ce compte est suspendu par l'administrateur.".into()),
                    s => Ok(SignedIn { email: account.email, pending: s == "en_attente" }),
                },
                _ => Err("Réponse inattendue du noyau.".into()),
            }
        })
    }
}

impl MailAccounts for Live {
    fn connect(&self, provider: MailProvider) -> Pending<String> {
        let r = self.remote.clone();
        on_runtime(async move {
            match provider {
                MailProvider::Google => match akastan_link::client::sso(&r, "google", "mail", open_browser).await? {
                    Response::MailLinked { email } => Ok(email),
                    _ => Err("Réponse inattendue du noyau.".into()),
                },
                MailProvider::ICloud | MailProvider::Other => Err("Pour celui-ci, il faut un mot de passe d'application : Réglages → E-mails et agenda.".into()),
                MailProvider::Microsoft => Err("Outlook n'est pas encore pris en charge.".into()),
            }
        })
    }
}

impl Telephony for Live {
    fn send_code(&self, number: String) -> Pending<bool> {
        let r = self.remote.clone();
        on_runtime(async move {
            match r.call(Request::PhoneSendCode { number }).await? {
                Response::Done => Ok(true),
                Response::PhoneSaved => Ok(false),
                _ => Err("Réponse inattendue du noyau.".into()),
            }
        })
    }
    fn verify_code(&self, number: String, code: String) -> Pending<()> {
        let r = self.remote.clone();
        on_runtime(async move {
            match r.call(Request::PhoneVerifyCode { number, code }).await? {
                Response::Done => Ok(()),
                _ => Err("Réponse inattendue du noyau.".into()),
            }
        })
    }
    fn test_call(&self, number: String) -> Pending<()> {
        let r = self.remote.clone();
        on_runtime(async move {
            match r.call(Request::TestCall { number }).await? {
                Response::Done => Ok(()),
                _ => Err("Réponse inattendue du noyau.".into()),
            }
        })
    }
}
