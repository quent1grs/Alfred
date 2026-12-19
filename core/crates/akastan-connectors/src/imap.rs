//! Client IMAP minimal (TLS uniquement) : ce dont Akastan a besoin chez Gmail, rien de plus.
//! Commandes : LOGIN, LIST, SELECT/EXAMINE, UID SEARCH/FETCH/STORE, APPEND, IDLE.

use std::sync::Arc;
use std::time::Duration;

use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader, ReadHalf, WriteHalf};
use tokio::net::TcpStream;
use tokio_rustls::TlsConnector;
use tokio_rustls::client::TlsStream;
use tokio_rustls::rustls::pki_types::ServerName;
use tokio_rustls::rustls::{ClientConfig, RootCertStore};

use crate::{Error, Result};

/// Une réponse non étiquetée (`* …`) ; les littéraux `{n}` sont extraits à part.
#[derive(Debug, Clone, Default)]
pub struct Untagged {
    pub line: String,
    pub literals: Vec<Vec<u8>>,
}

pub struct Imap {
    r: BufReader<ReadHalf<TlsStream<TcpStream>>>,
    w: WriteHalf<TlsStream<TcpStream>>,
    tag: u32,
}

const IO_TIMEOUT: Duration = Duration::from_secs(60);

/// Caractères qui terminent ou corrompent une ligne de commande IMAP : jamais acceptés dans une valeur.
fn forbidden(c: char) -> bool {
    matches!(c, '\r' | '\n' | '\0')
}

/// Chaîne IMAP entre guillemets. Refuse `\r`, `\n` et `\0` : une valeur venue de Monsieur ou du modèle (recherche,
/// label, identifiants) ne peut jamais ouvrir une seconde commande.
pub fn quote(s: &str) -> Result<String> {
    if s.contains(forbidden) {
        return Err(Error::Imap("caractère de contrôle refusé dans une valeur IMAP".into()));
    }
    Ok(format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\"")))
}

/// Recherche Gmail (`X-GM-RAW`), sans étiquette : entre guillemets si elle est en ASCII ; sinon en littéral UTF-8
/// avec `CHARSET UTF-8` (une chaîne entre guillemets n'admet aucun octet hors ASCII : Gmail répondait `BAD Could not
/// parse command` sur une recherche accentuée, 19/12, 12:44). Rend la ligne et, s'il y a lieu, les octets du
/// littéral à envoyer après la continuation `+`. Jamais `ENABLE UTF8=ACCEPT` en plus : les deux ne se combinent pas.
pub fn gm_raw_search(query: &str) -> Result<(String, Option<Vec<u8>>)> {
    if query.contains(forbidden) {
        return Err(Error::Imap("caractère de contrôle refusé dans une valeur IMAP".into()));
    }
    if query.is_ascii() {
        return Ok((format!("UID SEARCH X-GM-RAW {}", quote(query)?), None));
    }
    let bytes = query.as_bytes().to_vec();
    Ok((format!("UID SEARCH CHARSET UTF-8 X-GM-RAW {{{}}}", bytes.len()), Some(bytes)))
}

/// UIDs d'une réponse `UID SEARCH`.
fn search_uids(resp: &[Untagged]) -> Vec<u32> {
    resp.iter().filter_map(|u| u.line.strip_prefix("* SEARCH")).flat_map(|rest| rest.split_whitespace().filter_map(|x| x.parse::<u32>().ok())).collect()
}

/// Réponse étiquetée à une connexion (`NO …`) : vrai refus des identifiants ? Les codes passagers (serveur
/// indisponible, limite de connexions, autre session en cours) ne le sont pas ; un `NO` sans code ou avec
/// `AUTHENTICATIONFAILED`, `AUTHORIZATIONFAILED`, `EXPIRED`… l'est. Une erreur de transport n'a pas de `NO`.
pub fn auth_refused(tagged: &str) -> bool {
    const PASSING: [&str; 4] = ["[UNAVAILABLE]", "[SERVERBUG]", "[LIMIT]", "[INUSE]"];
    match tagged.trim_start().strip_prefix("NO") {
        Some(rest) => !PASSING.iter().any(|c| rest.trim_start().to_ascii_uppercase().starts_with(c)),
        None => false,
    }
}

/// Issue d'une connexion : seul un vrai refus devient [`Error::Denied`] (la surveillance s'arrête) ; réseau,
/// délai dépassé, TLS ou serveur indisponible restent des erreurs passagères (nouvel essai).
fn login_result(r: Result<()>, refused: &str) -> Result<()> {
    match r {
        Err(Error::Imap(t)) if auth_refused(&t) => Err(Error::Denied(refused.into())),
        other => other,
    }
}

/// Ligne de commande complète, toujours une seule ligne : refusée si la commande contient elle-même une fin de
/// ligne ou un octet nul (seconde barrière derrière [`quote`]).
fn command_line(tag: &str, cmd: &str) -> Result<String> {
    if cmd.contains(forbidden) {
        return Err(Error::Imap("commande IMAP refusée : fin de ligne ou octet nul".into()));
    }
    Ok(format!("{tag} {cmd}\r\n"))
}

fn io<E: std::fmt::Display>(e: E) -> Error {
    Error::Imap(e.to_string())
}

impl Imap {
    pub async fn connect(host: &str, port: u16) -> Result<Self> {
        let mut roots = RootCertStore::empty();
        roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
        let cfg = ClientConfig::builder().with_root_certificates(roots).with_no_client_auth();
        let tcp = tokio::time::timeout(IO_TIMEOUT, TcpStream::connect((host, port))).await.map_err(io)?.map_err(io)?;
        let name = ServerName::try_from(host.to_string()).map_err(io)?;
        let tls = TlsConnector::from(Arc::new(cfg)).connect(name, tcp).await.map_err(io)?;
        let (r, w) = tokio::io::split(tls);
        let mut s = Self { r: BufReader::new(r), w, tag: 0 };
        let greeting = s.read_line().await?;
        if !greeting.starts_with("* OK") {
            return Err(Error::Imap("accueil inattendu".into()));
        }
        Ok(s)
    }

    async fn read_line(&mut self) -> Result<String> {
        let mut buf = Vec::new();
        let n = tokio::time::timeout(IO_TIMEOUT, self.r.read_until(b'\n', &mut buf)).await.map_err(io)?.map_err(io)?;
        if n == 0 {
            return Err(Error::Imap("connexion fermée".into()));
        }
        Ok(String::from_utf8_lossy(&buf).trim_end_matches(['\r', '\n']).to_string())
    }

    /// Lit une réponse complète, littéraux compris.
    async fn read_response(&mut self) -> Result<Untagged> {
        let mut u = Untagged::default();
        loop {
            let line = self.read_line().await?;
            let lit = line.strip_suffix('}').and_then(|l| l.rsplit_once('{')).and_then(|(_, n)| n.parse::<usize>().ok());
            u.line.push_str(&line);
            match lit {
                Some(n) if n <= 16 * 1024 * 1024 => {
                    let mut data = vec![0u8; n];
                    tokio::time::timeout(IO_TIMEOUT, self.r.read_exact(&mut data)).await.map_err(io)?.map_err(io)?;
                    u.literals.push(data);
                }
                Some(_) => return Err(Error::Imap("littéral trop grand".into())),
                None => return Ok(u),
            }
        }
    }

    fn next_tag(&mut self) -> String {
        self.tag += 1;
        format!("A{:04}", self.tag)
    }

    async fn send(&mut self, data: &[u8]) -> Result<()> {
        self.w.write_all(data).await.map_err(io)?;
        self.w.flush().await.map_err(io)
    }

    /// Envoie une commande et rend les réponses non étiquetées ; erreur si le serveur répond NO/BAD.
    pub async fn command(&mut self, cmd: &str) -> Result<Vec<Untagged>> {
        let tag = self.next_tag();
        let line = command_line(&tag, cmd)?;
        self.send(line.as_bytes()).await?;
        self.collect(&tag).await
    }

    async fn collect(&mut self, tag: &str) -> Result<Vec<Untagged>> {
        let mut out = Vec::new();
        loop {
            let r = self.read_response().await?;
            if let Some(rest) = r.line.strip_prefix(tag) {
                let rest = rest.trim_start();
                if rest.starts_with("OK") {
                    return Ok(out);
                }
                // le texte d'erreur ne contient jamais d'identifiant : la commande LOGIN n'est pas répétée
                return Err(Error::Imap(rest.chars().take(200).collect()));
            }
            out.push(r);
        }
    }

    pub async fn login(&mut self, user: &str, password: &str) -> Result<()> {
        let tag = self.next_tag();
        let cmd = format!("{tag} LOGIN {} {}\r\n", quote(user)?, quote(password)?);
        self.send(cmd.as_bytes()).await?;
        login_result(self.collect(&tag).await.map(|_| ()), "identifiants Gmail refusés")
    }

    /// Connexion par jeton Google (SASL XOAUTH2, en une ligne : Gmail accepte la réponse initiale).
    pub async fn login_xoauth2(&mut self, user: &str, token: &str) -> Result<()> {
        use base64::Engine as _;
        let tag = self.next_tag();
        let sasl = base64::engine::general_purpose::STANDARD.encode(crate::google::xoauth2(user, token));
        self.send(format!("{tag} AUTHENTICATE XOAUTH2 {sasl}\r\n").as_bytes()).await?;
        // refus : Gmail envoie d'abord un défi (« + … ») ; une ligne vide le clôt avant la réponse finale
        loop {
            let r = self.read_response().await?;
            if r.line.starts_with('+') {
                self.send(b"\r\n").await?;
                continue;
            }
            if let Some(rest) = r.line.strip_prefix(tag.as_str()) {
                let rest = rest.trim_start();
                let r = if rest.starts_with("OK") { Ok(()) } else { Err(Error::Imap(rest.chars().take(200).collect())) };
                return login_result(r, "accès Gmail refusé : reliez Gmail de nouveau (Réglages → E-mails et agenda)");
            }
        }
    }

    /// Dossiers spéciaux (`\All`, `\Drafts`…) → nom, indépendamment de la langue du compte.
    pub async fn special_folders(&mut self) -> Result<Vec<(String, String)>> {
        let mut out = Vec::new();
        for u in self.command("LIST \"\" \"*\"").await? {
            let Some(rest) = u.line.strip_prefix("* LIST (") else { continue };
            let Some((flags, tail)) = rest.split_once(')') else { continue };
            // tail : ` "/" "[Gmail]/All Mail"` ou ` "/" INBOX`
            let tail = tail.trim();
            let name = match tail.split_once(' ') {
                Some((_, n)) => n.trim().to_string(),
                None => continue,
            };
            let name = if name.starts_with('"') {
                name
            } else {
                let Ok(n) = quote(&name) else { continue };
                n
            };
            for f in flags.split_whitespace() {
                if matches!(f, "\\All" | "\\Drafts" | "\\Sent" | "\\Trash") {
                    out.push((f.to_string(), name.clone()));
                }
            }
        }
        Ok(out)
    }

    pub async fn uid_search(&mut self, criteria: &str) -> Result<Vec<u32>> {
        Ok(search_uids(&self.command(&format!("UID SEARCH {criteria}")).await?))
    }

    /// Recherche Gmail (`X-GM-RAW`), accents compris (voir [`gm_raw_search`]).
    pub async fn uid_search_raw(&mut self, query: &str) -> Result<Vec<u32>> {
        let resp = match gm_raw_search(query)? {
            (cmd, None) => self.command(&cmd).await?,
            (cmd, Some(bytes)) => self.command_literal(&cmd, &bytes).await?,
        };
        Ok(search_uids(&resp))
    }

    /// Commande terminée par un littéral synchronisant : la ligne, la continuation `+` du serveur, puis les octets
    /// (sans `LITERAL+` : la continuation est toujours attendue). Un refus à la place (`NO`, `BAD`) est rendu tel quel.
    async fn command_literal(&mut self, cmd: &str, data: &[u8]) -> Result<Vec<Untagged>> {
        let tag = self.next_tag();
        let line = command_line(&tag, cmd)?;
        self.send(line.as_bytes()).await?;
        loop {
            let l = self.read_line().await?;
            if l.starts_with('+') {
                break;
            }
            if let Some(rest) = l.strip_prefix(tag.as_str()) {
                return Err(Error::Imap(rest.trim_start().chars().take(200).collect()));
            }
            if !l.starts_with("* ") {
                return Err(Error::Imap("continuation attendue".into()));
            }
            // notification du serveur (`* 12 EXISTS`…) avant la continuation : ignorée
        }
        self.send(data).await?;
        self.send(b"\r\n").await?;
        self.collect(&tag).await
    }

    pub async fn append(&mut self, folder: &str, flags: &str, message: &[u8]) -> Result<()> {
        let tag = self.next_tag();
        self.send(format!("{tag} APPEND {folder} ({flags}) {{{}}}\r\n", message.len()).as_bytes()).await?;
        let cont = self.read_line().await?;
        if !cont.starts_with('+') {
            return Err(Error::Imap("APPEND refusé".into()));
        }
        self.send(message).await?;
        self.send(b"\r\n").await?;
        self.collect(&tag).await.map(|_| ())
    }

    /// Attend une nouveauté (`EXISTS`) dans le dossier sélectionné, au plus `max` (Gmail coupe après ~29 min).
    pub async fn idle(&mut self, max: Duration) -> Result<bool> {
        let tag = self.next_tag();
        self.send(format!("{tag} IDLE\r\n").as_bytes()).await?;
        let cont = self.read_line().await?;
        if !cont.starts_with('+') {
            return Err(Error::Imap("IDLE refusé".into()));
        }
        let deadline = tokio::time::Instant::now() + max;
        let mut changed = false;
        loop {
            let mut buf = Vec::new();
            match tokio::time::timeout_at(deadline, self.r.read_until(b'\n', &mut buf)).await {
                Err(_) => break,
                Ok(Err(e)) => return Err(io(e)),
                Ok(Ok(0)) => return Err(Error::Imap("connexion fermée".into())),
                Ok(Ok(_)) => {
                    let l = String::from_utf8_lossy(&buf);
                    if l.contains("EXISTS") {
                        changed = true;
                        break;
                    }
                }
            }
        }
        self.send(b"DONE\r\n").await?;
        self.collect(&tag).await?;
        Ok(changed)
    }

    pub async fn logout(mut self) {
        let _ = self.command("LOGOUT").await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn quoting() {
        assert_eq!(quote(r#"a"b\c"#).unwrap(), r#""a\"b\\c""#);
        assert_eq!(quote("facture été").unwrap(), "\"facture été\"");
    }

    /// Réseau coupé, délai dépassé ou serveur indisponible : erreur passagère ; seul un refus d'identifiants
    /// arrête la surveillance.
    #[test]
    fn network_errors_are_not_refusals() {
        for passing in ["connexion fermée", "deadline has elapsed", "received fatal alert: HandshakeFailure", "NO [UNAVAILABLE] Temporary System Problem", "NO [LIMIT] Too many simultaneous connections", "BAD Could not parse command"] {
            assert!(!auth_refused(passing), "{passing}");
            assert!(matches!(login_result(Err(Error::Imap(passing.into())), "refus"), Err(Error::Imap(_))), "{passing}");
        }
        for refused in ["NO [AUTHENTICATIONFAILED] Invalid credentials (Failure)", "NO [ALERT] Application-specific password required", "NO LOGIN failed", "  NO [EXPIRED] Password expired"] {
            assert!(auth_refused(refused), "{refused}");
            assert!(matches!(login_result(Err(Error::Imap(refused.into())), "refus"), Err(Error::Denied(_))), "{refused}");
        }
        assert!(login_result(Ok(()), "refus").is_ok());
    }

    /// Recherche accentuée : littéral UTF-8 avec `CHARSET UTF-8`, longueur en octets (pas en caractères) ; en ASCII,
    /// une seule ligne entre guillemets, comme avant.
    #[test]
    fn accented_search_goes_as_utf8_literal() {
        let (cmd, lit) = gm_raw_search("from:Hélène café").unwrap();
        assert_eq!(cmd, "UID SEARCH CHARSET UTF-8 X-GM-RAW {19}");
        assert_eq!(lit.as_deref(), Some("from:Hélène café".as_bytes()));
        assert_eq!("from:Hélène café".len(), 19);
        assert!(!cmd.contains("ENABLE") && command_line("A0001", &cmd).is_ok());
        let (cmd, lit) = gm_raw_search("from:claire facture").unwrap();
        assert_eq!((cmd.as_str(), lit), ("UID SEARCH X-GM-RAW \"from:claire facture\"", None));
        assert!(gm_raw_search("Hélène\r\nA0002 SELECT INBOX").is_err(), "fin de ligne refusée, même en littéral");
        let resp = [Untagged { line: "* SEARCH 4 17 230".into(), literals: vec![] }, Untagged { line: "* 3 EXISTS".into(), literals: vec![] }];
        assert_eq!(search_uids(&resp), [4, 17, 230]);
    }

    /// Injection : une recherche ou un label contenant une fin de ligne ou un octet nul ne produit jamais une
    /// seconde commande, ni par `quote`, ni par la ligne finale.
    #[test]
    fn no_command_injection() {
        for evil in ["x\r\nA0002 SELECT INBOX", "x\nSELECT INBOX", "x\rSELECT INBOX", "x\0y", "\r\n"] {
            assert!(quote(evil).is_err(), "{evil:?}");
            let raw = format!("UID SEARCH X-GM-RAW \"{evil}\"");
            assert!(command_line("A0001", &raw).is_err(), "{evil:?}");
        }
        let ok = command_line("A0001", &format!("UID SEARCH X-GM-RAW {}", quote("from:\"Léa\" \\ facture").unwrap())).unwrap();
        assert_eq!(ok.matches("\r\n").count(), 1);
        assert!(ok.ends_with("\r\n") && !ok[..ok.len() - 2].contains(['\r', '\n', '\0']));
    }
}
