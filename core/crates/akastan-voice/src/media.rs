//! Média d'un appel : RTP sur UDP, SRTP (SDES, AES-CM-128 / HMAC-SHA1-80), Opus 48 kHz ou G.711 A-law 8 kHz,
//! adresse publique par STUN, RTP symétrique (on répond là d'où viennent les paquets, utile derrière un NAT).
//!
//! L'audio sortant est rythmé toutes les 20 ms depuis un tampon que [`Outbound::flush`] vide instantanément
//! (interruption d'Alfred, audit B1).

use std::collections::VecDeque;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use base64::Engine as _;
use tokio::net::UdpSocket;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;
use webrtc_srtp::context::Context as Srtp;
use webrtc_srtp::protection_profile::ProtectionProfile;

use crate::audio::{AudioOut, RATE, resample};
use crate::{Error, Result};

pub const OPUS_PT: u8 = 96;
pub const PCMA_PT: u8 = 8;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Codec {
    Opus,
    Pcma,
}

impl Codec {
    pub fn rate(self) -> u32 {
        match self {
            Codec::Opus => 48_000,
            Codec::Pcma => 8_000,
        }
    }
    fn frame(self) -> usize {
        (self.rate() / 50) as usize // 20 ms
    }
}

// ------------------------------------------------------------------ G.711 A-law

pub fn alaw_encode(s: f32) -> u8 {
    let pcm = (s.clamp(-1.0, 1.0) * 32767.0) as i16;
    let sign: u8 = if pcm >= 0 { 0x80 } else { 0 };
    let mut v = if pcm >= 0 { pcm as i32 } else { -(pcm as i32) - 1 }.min(32635);
    v >>= 3;
    let (exp, mant) = if v < 32 {
        (0u8, (v >> 1) as u8)
    } else {
        let mut e = 1u8;
        let mut x = v >> 5;
        while x > 1 {
            x >>= 1;
            e += 1;
        }
        (e, ((v >> e) & 0x0f) as u8)
    };
    (sign | (exp << 4) | (mant & 0x0f)) ^ 0x55
}

pub fn alaw_decode(b: u8) -> f32 {
    let a = b ^ 0x55;
    let exp = ((a & 0x70) >> 4) as i32;
    let mant = (a & 0x0f) as i32;
    let mag = if exp == 0 { (mant << 4) + 8 } else { ((mant << 4) + 0x108) << (exp - 1) };
    (if a & 0x80 != 0 { mag } else { -mag }) as f32 / 32768.0
}

// ------------------------------------------------------------------ SDES

/// Clé SDES : 16 octets de clé + 14 de sel, en base64 pour `a=crypto`.
pub struct Sdes {
    pub key: [u8; 30],
}

impl Sdes {
    pub fn generate() -> Self {
        let mut key = [0u8; 30];
        getrandom::fill(&mut key).expect("aléa du système");
        Self { key }
    }
    pub fn inline(&self) -> String {
        base64::engine::general_purpose::STANDARD.encode(self.key)
    }
    pub fn parse(inline: &str) -> Option<Self> {
        let b64 = inline.split('|').next()?;
        let raw = base64::engine::general_purpose::STANDARD.decode(b64).ok()?;
        let key: [u8; 30] = raw.try_into().ok()?;
        Some(Self { key })
    }
    fn context(&self) -> Result<Srtp> {
        Srtp::new(&self.key[..16], &self.key[16..], ProtectionProfile::Aes128CmHmacSha1_80, None, None).map_err(|e| Error::Audio(format!("SRTP : {e}")))
    }
}

// ------------------------------------------------------------------ SDP

pub struct Offer {
    pub sdp: String,
    pub local_key: Option<Sdes>,
}

/// Offre SDP : Opus (+ SRTP obligatoire) pour Linphone, G.711 A-law en clair pour la ligne OVH (qui ne gère pas
/// SRTP ; la voix y transite comme sur n'importe quel téléphone).
pub fn offer(public: SocketAddr, codec: Codec) -> Offer {
    let id = rand_u32();
    let ip = public.ip();
    let fam = if ip.is_ipv4() { "IP4" } else { "IP6" };
    let mut s = format!("v=0\r\no=akastan {id} {id} IN {fam} {ip}\r\ns=Akastan\r\nc=IN {fam} {ip}\r\nt=0 0\r\n");
    match codec {
        Codec::Opus => {
            let key = Sdes::generate();
            s.push_str(&format!(
                "m=audio {} RTP/SAVP {OPUS_PT}\r\na=rtpmap:{OPUS_PT} opus/48000/2\r\na=fmtp:{OPUS_PT} useinbandfec=1;usedtx=0;maxaveragebitrate=32000\r\na=ptime:20\r\na=sendrecv\r\na=rtcp-mux\r\na=crypto:1 AES_CM_128_HMAC_SHA1_80 inline:{}\r\n",
                public.port(),
                key.inline()
            ));
            Offer { sdp: s, local_key: Some(key) }
        }
        Codec::Pcma => {
            s.push_str(&format!("m=audio {} RTP/AVP {PCMA_PT}\r\na=rtpmap:{PCMA_PT} PCMA/8000\r\na=ptime:20\r\na=sendrecv\r\n", public.port()));
            Offer { sdp: s, local_key: None }
        }
    }
}

#[derive(Debug, PartialEq)]
pub struct Answer {
    pub addr: SocketAddr,
    pub codec: Codec,
    pub remote_key: Option<String>,
}

pub fn parse_answer(sdp: &str) -> Result<Answer> {
    let mut ip = None;
    let mut port = None;
    let mut pts: Vec<u8> = Vec::new();
    let mut key = None;
    for line in sdp.lines().map(str::trim) {
        if let Some(c) = line.strip_prefix("c=IN IP4 ").or(line.strip_prefix("c=IN IP6 ")) {
            ip = c.split('/').next().and_then(|x| x.parse::<std::net::IpAddr>().ok());
        } else if let Some(m) = line.strip_prefix("m=audio ") {
            let mut it = m.split_whitespace();
            port = it.next().and_then(|p| p.parse::<u16>().ok());
            it.next();
            pts = it.filter_map(|p| p.parse().ok()).collect();
        } else if let Some(c) = line.strip_prefix("a=crypto:") {
            // « 1 AES_CM_128_HMAC_SHA1_80 inline:KEY|… »
            let mut it = c.split_whitespace();
            it.next();
            if it.next() == Some("AES_CM_128_HMAC_SHA1_80") {
                key = it.next().and_then(|k| k.strip_prefix("inline:")).map(String::from);
            }
        }
    }
    let addr = SocketAddr::new(ip.ok_or_else(|| Error::Audio("réponse SDP sans adresse".into()))?, port.ok_or_else(|| Error::Audio("réponse SDP sans port".into()))?);
    let codec = if pts.contains(&OPUS_PT) || sdp.to_ascii_lowercase().contains("opus/48000") {
        Codec::Opus
    } else if pts.contains(&PCMA_PT) {
        Codec::Pcma
    } else {
        return Err(Error::Audio("aucun codec commun".into()));
    };
    Ok(Answer { addr, codec, remote_key: key })
}

fn rand_u32() -> u32 {
    let mut b = [0u8; 4];
    getrandom::fill(&mut b).expect("aléa");
    u32::from_le_bytes(b)
}

// ------------------------------------------------------------------ STUN (RFC 5389, requête de liaison)

/// Adresse publique vue par un serveur STUN pour ce socket.
pub async fn stun(sock: &UdpSocket, server: &str) -> Result<SocketAddr> {
    let mut tid = [0u8; 12];
    getrandom::fill(&mut tid).expect("aléa");
    let mut req = vec![0x00, 0x01, 0x00, 0x00, 0x21, 0x12, 0xa4, 0x42];
    req.extend_from_slice(&tid);
    let target = tokio::net::lookup_host(server).await.map_err(|e| Error::Audio(e.to_string()))?.find(|a| a.is_ipv4()).ok_or_else(|| Error::Audio("STUN introuvable".into()))?;
    let mut buf = [0u8; 512];
    for _ in 0..3 {
        sock.send_to(&req, target).await.map_err(|e| Error::Audio(e.to_string()))?;
        let Ok(Ok((n, _))) = tokio::time::timeout(Duration::from_millis(800), sock.recv_from(&mut buf)).await else { continue };
        let m = &buf[..n];
        if n < 20 || m[8..20] != tid {
            continue;
        }
        let mut i = 20;
        while i + 4 <= n {
            let (t, len) = (u16::from_be_bytes([m[i], m[i + 1]]), u16::from_be_bytes([m[i + 2], m[i + 3]]) as usize);
            let v = &m[i + 4..(i + 4 + len).min(n)];
            if (t == 0x0020 || t == 0x0001) && v.len() >= 8 && v[1] == 0x01 {
                let xor = t == 0x0020;
                let port = u16::from_be_bytes([v[2], v[3]]) ^ if xor { 0x2112 } else { 0 };
                let mut ip = [v[4], v[5], v[6], v[7]];
                if xor {
                    for (k, b) in ip.iter_mut().enumerate() {
                        *b ^= [0x21, 0x12, 0xa4, 0x42][k];
                    }
                }
                return Ok(SocketAddr::from((ip, port)));
            }
            i += 4 + len.div_ceil(4) * 4;
        }
    }
    Err(Error::Audio("pas de réponse STUN".into()))
}

// ------------------------------------------------------------------ session RTP

/// Audio sortant : tampon à `RATE` interne (16 kHz… non : à la fréquence du codec), rythmé par le fil d'envoi.
#[derive(Clone)]
pub struct Outbound {
    buf: Arc<Mutex<VecDeque<f32>>>,
    rate: u32,
    gain: f32,
    level: Arc<AtomicU32>,
}

impl AudioOut for Outbound {
    fn push(&self, samples: &[f32], rate: u32) {
        let s = resample(samples, rate, self.rate);
        self.buf.lock().unwrap().extend(s.into_iter().map(|x| x * self.gain));
    }
    fn flush(&self) {
        self.buf.lock().unwrap().clear();
    }
    fn pending_secs(&self) -> f32 {
        self.buf.lock().unwrap().len() as f32 / self.rate as f32
    }
    fn level(&self) -> f32 {
        (self.level.load(Ordering::Relaxed) as f32 / 1000.0 * 2.5).min(1.0)
    }
}

pub struct RtpSocket {
    pub sock: Arc<UdpSocket>,
    pub public: SocketAddr,
}

impl RtpSocket {
    pub async fn bind(stun_server: &str) -> Result<Self> {
        let sock = UdpSocket::bind("0.0.0.0:0").await.map_err(|e| Error::Audio(e.to_string()))?;
        let local = sock.local_addr().map_err(|e| Error::Audio(e.to_string()))?;
        let public = match stun(&sock, stun_server).await {
            Ok(p) => p,
            Err(e) => {
                tracing::info!(erreur = %e, "STUN indisponible : adresse locale annoncée");
                SocketAddr::new(local_ip().unwrap_or(local.ip()), local.port())
            }
        };
        Ok(Self { sock: Arc::new(sock), public })
    }
}

/// Adresse IP locale de sortie (sans envoyer de paquet).
pub fn local_ip() -> Option<std::net::IpAddr> {
    let s = std::net::UdpSocket::bind("0.0.0.0:0").ok()?;
    s.connect("8.8.8.8:80").ok()?;
    Some(s.local_addr().ok()?.ip())
}

/// Démarre l'envoi et la réception. Renvoie la sortie audio et le flux entrant (16 kHz mono).
pub fn start(rtp: &RtpSocket, answer: &Answer, local_key: Option<&Sdes>, gain: f32, cancel: CancellationToken) -> Result<(Outbound, mpsc::UnboundedReceiver<Vec<f32>>)> {
    let codec = answer.codec;
    let (mut enc_ctx, mut dec_ctx) = match (local_key, &answer.remote_key) {
        (Some(l), Some(r)) => (Some(l.context()?), Some(Sdes::parse(r).ok_or_else(|| Error::Audio("clé SRTP distante invalide".into()))?.context()?)),
        (Some(_), None) => return Err(Error::Audio("le correspondant refuse le chiffrement SRTP".into())),
        _ => (None, None),
    };
    let out = Outbound { buf: Arc::new(Mutex::new(VecDeque::new())), rate: codec.rate(), gain, level: Arc::new(AtomicU32::new(0)) };
    let (tx, rx) = mpsc::unbounded_channel();
    let remote = Arc::new(Mutex::new(answer.addr));

    // réception
    let (sock, rem, c) = (rtp.sock.clone(), remote.clone(), cancel.clone());
    tokio::spawn(async move {
        let mut dec = match codec {
            Codec::Opus => opus::Decoder::new(48_000, opus::Channels::Mono).ok(),
            Codec::Pcma => None,
        };
        let mut buf = vec![0u8; 2048];
        let mut pcm = vec![0f32; 5760];
        let mut latched = false;
        loop {
            let r = tokio::select! { _ = c.cancelled() => return, r = sock.recv_from(&mut buf) => r };
            let Ok((n, from)) = r else { continue };
            let pkt = match dec_ctx.as_mut() {
                Some(ctx) => match ctx.decrypt_rtp(&buf[..n]) {
                    Ok(p) => p.to_vec(),
                    Err(_) => continue, // paquet non authentifié : ignoré
                },
                None => buf[..n].to_vec(),
            };
            if pkt.len() < 12 || pkt[0] >> 6 != 2 {
                continue;
            }
            if !latched {
                *rem.lock().unwrap() = from; // RTP symétrique
                latched = true;
            }
            let cc = (pkt[0] & 0x0f) as usize;
            let mut off = 12 + 4 * cc;
            if pkt[0] & 0x10 != 0 && pkt.len() >= off + 4 {
                off += 4 + 4 * u16::from_be_bytes([pkt[off + 2], pkt[off + 3]]) as usize;
            }
            if off > pkt.len() {
                continue;
            }
            let payload = &pkt[off..];
            let samples: Vec<f32> = match (&mut dec, codec) {
                (Some(d), Codec::Opus) => match d.decode_float(payload, &mut pcm, false) {
                    Ok(k) => resample(&pcm[..k], 48_000, RATE),
                    Err(_) => continue,
                },
                _ => resample(&payload.iter().map(|&b| alaw_decode(b)).collect::<Vec<_>>(), 8_000, RATE),
            };
            if tx.send(samples).is_err() {
                return;
            }
        }
    });

    // envoi, rythmé toutes les 20 ms (silence quand Alfred se tait : la ligne reste vivante)
    let (sock, rem, o, c) = (rtp.sock.clone(), remote, out.clone(), cancel);
    tokio::spawn(async move {
        let mut enc = match codec {
            Codec::Opus => opus::Encoder::new(48_000, opus::Channels::Mono, opus::Application::Voip).ok(),
            Codec::Pcma => None,
        };
        let ssrc = rand_u32();
        let (mut seq, mut ts) = ((rand_u32() & 0xffff) as u16, rand_u32());
        let frame = codec.frame();
        let mut tick = tokio::time::interval(Duration::from_millis(20));
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Burst);
        let mut payload = vec![0u8; 1500];
        loop {
            tokio::select! { _ = c.cancelled() => return, _ = tick.tick() => {} }
            let pcm: Vec<f32> = {
                let mut q = o.buf.lock().unwrap();
                (0..frame).map(|_| q.pop_front().unwrap_or(0.0)).collect()
            };
            o.level.store((pcm.iter().fold(0f32, |m, s| m.max(s.abs())) * 1000.0) as u32, Ordering::Relaxed);
            let body: Vec<u8> = match (&mut enc, codec) {
                (Some(e), Codec::Opus) => match e.encode_float(&pcm, &mut payload) {
                    Ok(k) => payload[..k].to_vec(),
                    Err(_) => continue,
                },
                _ => pcm.iter().map(|&s| alaw_encode(s)).collect(),
            };
            let pt = if codec == Codec::Opus { OPUS_PT } else { PCMA_PT };
            let mut pkt = Vec::with_capacity(12 + body.len());
            pkt.extend_from_slice(&[0x80, pt]);
            pkt.extend_from_slice(&seq.to_be_bytes());
            pkt.extend_from_slice(&ts.to_be_bytes());
            pkt.extend_from_slice(&ssrc.to_be_bytes());
            pkt.extend_from_slice(&body);
            seq = seq.wrapping_add(1);
            ts = ts.wrapping_add(frame as u32);
            let wire = match enc_ctx.as_mut() {
                Some(ctx) => match ctx.encrypt_rtp(&pkt) {
                    Ok(b) => b.to_vec(),
                    Err(_) => continue,
                },
                None => pkt,
            };
            let to = *rem.lock().unwrap();
            let _ = sock.send_to(&wire, to).await;
        }
    });
    Ok((out, rx))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn alaw_roundtrip() {
        for s in [-0.9f32, -0.2, -0.01, 0.0, 0.01, 0.3, 0.95] {
            let d = alaw_decode(alaw_encode(s));
            assert!((d - s).abs() < 0.03, "{s} → {d}");
        }
    }

    #[test]
    fn sdp_roundtrip() {
        let o = offer("203.0.113.7:40000".parse().unwrap(), Codec::Opus);
        assert!(o.sdp.contains("RTP/SAVP 96") && o.sdp.contains("a=crypto:1 AES_CM_128_HMAC_SHA1_80 inline:"));
        let ans = "v=0\r\nc=IN IP4 198.51.100.2\r\nm=audio 7078 RTP/SAVP 96\r\na=rtpmap:96 opus/48000/2\r\na=crypto:1 AES_CM_128_HMAC_SHA1_80 inline:".to_string() + &o.local_key.unwrap().inline() + "\r\n";
        let a = parse_answer(&ans).unwrap();
        assert_eq!(a.addr, "198.51.100.2:7078".parse().unwrap());
        assert_eq!(a.codec, Codec::Opus);
        assert!(Sdes::parse(a.remote_key.as_deref().unwrap()).is_some());
        assert!(parse_answer("c=IN IP4 1.2.3.4\r\nm=audio 5 RTP/AVP 0\r\n").is_err());
    }

    #[test]
    fn srtp_roundtrip() {
        let k = Sdes::generate();
        let (mut a, mut b) = (k.context().unwrap(), Sdes::parse(&k.inline()).unwrap().context().unwrap());
        let pkt = [0x80u8, 96, 0, 1, 0, 0, 0, 1, 0, 0, 0, 9, 1, 2, 3, 4];
        let enc = a.encrypt_rtp(&pkt).unwrap();
        assert_ne!(&enc[12..16], &pkt[12..16]);
        assert_eq!(&b.decrypt_rtp(&enc).unwrap()[..], &pkt[..]);
    }
}
