//! Signalisation SIP (rsipstack, Rust).
//!
//! - **Linphone** : SIP sur TLS vers sip.linphone.org (certificat vérifié avec les autorités du système), audio
//!   Opus 48 kHz chiffré SRTP (SDES). Les clés SRTP voyagent désormais dans un canal TLS (audit S1).
//! - **OVH** (secours) : enregistrement SIP puis appel du portable, G.711 A-law (la ligne OVH ne chiffre pas).
//!
//! Seuls les deux numéros configurés peuvent être appelés : la cible vient des réglages, jamais du modèle.

use std::sync::Arc;
use std::time::Duration;

use akastan_core::secrets::Secret;
use base64::Engine as _;
use rsipstack::EndpointBuilder;
use rsipstack::dialog::authenticate::Credential;
use rsipstack::dialog::dialog::DialogState;
use rsipstack::dialog::dialog_layer::DialogLayer;
use rsipstack::dialog::invitation::InviteOption;
use rsipstack::dialog::invite_dialog::InviteDialog;
use rsipstack::dialog::registration::Registration;
use rsipstack::sip::{HostWithPort, Transport, Uri};
use rsipstack::transport::udp::UdpConnection;
use rsipstack::transport::{SipAddr, TransportLayer};
use tokio_util::sync::CancellationToken;

use crate::media::{self, Answer, Codec, Offer, RtpSocket};
use crate::{Error, Result};

pub const LINPHONE_PROXY: &str = "sip.linphone.org:5061";
pub const STUN: &str = "stun.linphone.org:3478";

#[derive(Clone)]
pub enum LineKind {
    Linphone { target: String },
    Ovh { login: String, password: Secret, domain: String, proxy: String, mobile: String },
}

#[derive(Clone)]
pub struct Line {
    pub name: &'static str,
    pub kind: LineKind,
}

impl Line {
    pub fn linphone(target: &str) -> Self {
        let t = target.trim().trim_start_matches("sips:").trim_start_matches("sip:").to_string();
        Self { name: "linphone", kind: LineKind::Linphone { target: t } }
    }
    pub fn ovh(login: &str, password: Secret, domain: &str, proxy: &str, mobile: &str) -> Self {
        Self { name: "ovh", kind: LineKind::Ovh { login: login.trim().into(), password, domain: domain.trim().into(), proxy: proxy.trim().into(), mobile: mobile.trim().into() } }
    }
    pub fn codec(&self) -> Codec {
        match self.kind {
            LineKind::Linphone { .. } => Codec::Opus,
            LineKind::Ovh { .. } => Codec::Pcma,
        }
    }
}

/// Numéro national (+33… → 0…), chiffres seulement.
pub fn national(number: &str) -> String {
    let n: String = number.chars().filter(|c| c.is_ascii_digit() || *c == '+').collect();
    match n.strip_prefix("+33") {
        Some(rest) => format!("0{rest}"),
        None => n.trim_start_matches('+').to_string(),
    }
}

fn sip_err<E: std::fmt::Display>(e: E) -> Error {
    Error::Audio(format!("SIP : {e}"))
}

/// Autorités de certification du système, au format PEM attendu par rsipstack.
fn system_roots_pem() -> Vec<u8> {
    let mut pem = Vec::new();
    for cert in rustls_native_certs::load_native_certs().certs {
        let b64 = base64::engine::general_purpose::STANDARD.encode(cert.as_ref());
        pem.extend_from_slice(b"-----BEGIN CERTIFICATE-----\n");
        for chunk in b64.as_bytes().chunks(64) {
            pem.extend_from_slice(chunk);
            pem.push(b'\n');
        }
        pem.extend_from_slice(b"-----END CERTIFICATE-----\n");
    }
    pem
}

/// Un appel établi.
pub struct Call {
    pub dialog: InviteDialog,
    pub answer: Answer,
    pub rtp: RtpSocket,
    pub offer: Offer,
    pub cancel: CancellationToken,
    /// Fin de l'appel côté distant (BYE reçu).
    pub remote_hangup: tokio::sync::watch::Receiver<bool>,
    _ua: Arc<Ua>,
}

impl Call {
    pub async fn hangup(&self) {
        let _ = self.dialog.hangup().await;
        self.cancel.cancel();
    }
}

struct Ua {
    dialog_layer: Arc<DialogLayer>,
    contact: Uri,
    cancel: CancellationToken,
}

impl Drop for Ua {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

async fn user_agent(tls: bool) -> Result<(Arc<Ua>, rsipstack::transaction::endpoint::EndpointInnerRef)> {
    let cancel = CancellationToken::new();
    let tl = TransportLayer::new(cancel.clone());
    if tls {
        tl.set_tls_config(rsipstack::transport::tls::TlsConfig { ca_certs: Some(system_roots_pem()), sni_hostname: Some("sip.linphone.org".into()), ..Default::default() });
    }
    let udp = UdpConnection::create_connection("0.0.0.0:0".parse().map_err(sip_err)?, None, Some(cancel.child_token())).await.map_err(sip_err)?;
    tl.add_transport(udp.into());
    let endpoint = EndpointBuilder::new().with_cancel_token(cancel.clone()).with_transport_layer(tl).with_user_agent("Akastan").build();
    let addr = endpoint.get_addrs().first().cloned().ok_or_else(|| Error::Audio("aucune adresse SIP".into()))?;
    let host = media::local_ip().map(|ip| format!("{ip}:{}", addr.addr.port.map(|p| p.value().to_owned()).unwrap_or(5060))).unwrap_or_else(|| addr.addr.to_string());
    let contact: Uri = format!("sip:alfred@{host}").parse().map_err(sip_err)?;
    let inner = endpoint.inner.clone();
    let dialog_layer = Arc::new(DialogLayer::new(inner.clone()));
    let c = cancel.clone();
    tokio::spawn(async move {
        tokio::select! { _ = c.cancelled() => {}, _ = endpoint.serve() => {} }
    });
    Ok((Arc::new(Ua { dialog_layer, contact, cancel }), inner))
}

/// Compose la ligne et attend le décroché au plus `ring`. `Ok(None)` : pas de réponse.
pub async fn dial(line: &Line, ring: Duration) -> Result<Option<Call>> {
    let tls = matches!(line.kind, LineKind::Linphone { .. });
    let (ua, inner) = user_agent(tls).await?;
    let rtp = RtpSocket::bind(STUN).await?;
    let offer = media::offer(rtp.public, line.codec());

    let (callee, caller, destination, credential) = match &line.kind {
        LineKind::Linphone { target } => {
            let callee: Uri = format!("sip:{target};transport=tls").parse().map_err(sip_err)?;
            let caller: Uri = "sip:alfred@akastan.invalid".parse().map_err(sip_err)?;
            let dest = SipAddr { r#type: Some(Transport::Tls), addr: HostWithPort::try_from(LINPHONE_PROXY).map_err(sip_err)? };
            (callee, caller, Some(dest), None)
        }
        LineKind::Ovh { login, password, domain, proxy, mobile } => {
            let cred = Credential { username: login.clone(), password: password.expose().to_string(), realm: None, auth_username: None };
            let mut reg = Registration::new(inner.clone(), Some(cred.clone()));
            // le domaine SIP d'OVH n'a pas d'adresse : tout passe par le proxy (enregistrement compris)
            let hop = if proxy.is_empty() { domain.clone() } else { proxy.clone() };
            let hop = if hop.contains(':') { hop } else { format!("{hop}:5060") };
            reg.outbound_proxy = tokio::net::lookup_host(hop.as_str()).await.ok().and_then(|mut a| a.find(|x| x.is_ipv4()));
            if reg.outbound_proxy.is_none() {
                return Err(Error::Audio(format!("OVH : proxy introuvable ({hop})")));
            }
            let server: Uri = format!("sip:{domain}").parse().map_err(sip_err)?;
            let r = tokio::time::timeout(Duration::from_secs(10), reg.register(server, Some(300))).await.map_err(|_| Error::Audio("OVH : enregistrement sans réponse".into()))?.map_err(sip_err)?;
            if r.status_code.code() >= 300 {
                return Err(Error::Audio(format!("OVH : enregistrement refusé ({})", r.status_code.code())));
            }
            let callee: Uri = format!("sip:{}@{domain}", national(mobile)).parse().map_err(sip_err)?;
            let caller: Uri = format!("sip:{login}@{domain}").parse().map_err(sip_err)?;
            let dest = SipAddr { r#type: Some(Transport::Udp), addr: HostWithPort::try_from(hop.as_str()).map_err(sip_err)? };
            (callee, caller, Some(dest), Some(cred))
        }
    };

    let opt = InviteOption {
        callee,
        caller,
        destination,
        content_type: Some("application/sdp".into()),
        offer: Some(offer.sdp.clone().into_bytes()),
        contact: ua.contact.clone(),
        credential,
        ..Default::default()
    };
    let (state_tx, mut state_rx) = ua.dialog_layer.new_dialog_state_channel();
    let (dialog, handle) = ua.dialog_layer.do_invite_async(opt, state_tx).map_err(sip_err)?;
    let (hang_tx, hang_rx) = tokio::sync::watch::channel(false);
    tokio::spawn(async move {
        while let Some(s) = state_rx.recv().await {
            if matches!(s, DialogState::Terminated(..)) {
                let _ = hang_tx.send(true);
                return;
            }
        }
    });
    let result = match tokio::time::timeout(ring, handle).await {
        Err(_) => {
            let _ = dialog.cancel().await; // pas de réponse : on raccroche avant la messagerie
            return Ok(None);
        }
        Ok(joined) => joined.map_err(|e| Error::Audio(format!("SIP : {e:?}")))?,
    };
    let (_, resp) = result.map_err(sip_err)?;
    let Some(resp) = resp else { return Ok(None) };
    if resp.status_code.code() != 200 {
        tracing::info!(ligne = line.name, code = resp.status_code.code(), "appel non abouti");
        return Ok(None);
    }
    let answer = media::parse_answer(&String::from_utf8_lossy(resp.body()))?;
    Ok(Some(Call { dialog, answer, rtp, offer, cancel: CancellationToken::new(), remote_hangup: hang_rx, _ua: ua }))
}

/// Vérifie la signalisation sans appeler personne : connexion TLS à Linphone (certificat vérifié) puis OPTIONS.
pub async fn probe_linphone() -> Result<u16> {
    let (ua, _inner) = user_agent(true).await?;
    let target: Uri = "sip:sip.linphone.org;transport=tls".parse().map_err(sip_err)?;
    let dest = SipAddr { r#type: Some(Transport::Tls), addr: HostWithPort::try_from(LINPHONE_PROXY).map_err(sip_err)? };
    let code = ua.options(target, dest).await?;
    Ok(code)
}

impl Ua {
    async fn options(&self, target: Uri, dest: SipAddr) -> Result<u16> {
        use rsipstack::sip::Method;
        use rsipstack::transaction::key::{TransactionKey, TransactionRole};
        use rsipstack::transaction::transaction::Transaction;
        let inner = self.dialog_layer.endpoint.clone();
        // comme l'INVITE de rsipstack : Via en TLS, la réponse revient par la même connexion
        let mut local = inner.transport_layer.get_listen_addrs().first().cloned().ok_or_else(|| Error::Audio("aucune adresse SIP".into()))?;
        local.r#type = Some(Transport::Tls);
        let via = inner.get_via(Some(local), None).map_err(sip_err)?;
        let from = rsipstack::sip::typed::From { display_name: None, uri: "sip:alfred@akastan.invalid".parse().map_err(sip_err)?, params: vec![rsipstack::sip::Param::Tag(rsipstack::sip::uri::Tag::new("akastan"))] };
        let to = rsipstack::sip::typed::To { display_name: None, uri: target.clone(), params: vec![] };
        let req = inner.make_request(Method::Options, target, via, from, to, 1, None);
        let key = TransactionKey::from_request(&req, TransactionRole::Client).map_err(sip_err)?;
        let mut tx = Transaction::new_client(key, req, inner, None);
        tx.destination = Some(dest);
        tx.send().await.map_err(sip_err)?;
        while let Some(msg) = tokio::time::timeout(Duration::from_secs(8), tx.receive()).await.map_err(|_| Error::Audio("OPTIONS sans réponse".into()))? {
            if let rsipstack::sip::SipMessage::Response(r) = msg
                && r.status_code.code() >= 200 {
                    return Ok(r.status_code.code());
                }
        }
        Err(Error::Audio("OPTIONS interrompu".into()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn numbers() {
        assert_eq!(national("+33 6 12 34 56 78"), "0612345678");
        assert_eq!(national("06 12"), "0612");
        assert!(system_roots_pem().starts_with(b"-----BEGIN CERTIFICATE-----"));
    }
}
