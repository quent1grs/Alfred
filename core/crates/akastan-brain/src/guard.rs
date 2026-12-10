//! Garde réseau des MCP personnels (anti-SSRF) : HTTPS seulement, et jamais vers la machine du serveur ni son
//! réseau local, même par un nom de domaine qui y pointerait ou par une redirection.

use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

/// Adresse joignable sur Internet : ni boucle locale, ni réseau privé, ni lien local, ni plages réservées.
pub fn public_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v) => {
            let [a, b, ..] = v.octets();
            !(v.is_loopback()
                || v.is_private()
                || v.is_link_local()
                || v.is_unspecified()
                || v.is_broadcast()
                || v.is_multicast()
                || v.is_documentation()
                || a == 0
                || (a == 100 && (64..128).contains(&b)) // partage d'adresses des opérateurs (100.64.0.0/10)
                || (a == 198 && (b == 18 || b == 19)) // bancs d'essai
                || a >= 240)
        }
        IpAddr::V6(v) => {
            if let Some(v4) = v.to_ipv4_mapped() {
                return public_ip(IpAddr::V4(v4));
            }
            let s = v.segments();
            !(v.is_loopback()
                || v.is_unspecified()
                || v.is_multicast()
                || (s[0] & 0xfe00) == 0xfc00 // adresses locales uniques (fc00::/7)
                || (s[0] & 0xffc0) == 0xfe80 // lien local (fe80::/10)
                || (s[0] == 0x2001 && s[1] == 0x0db8) // documentation
                || (s[0] == 0x0064 && s[1] == 0xff9b)) // NAT64 : cache une IPv4, possiblement privée
        }
    }
}

/// Adresse d'un MCP personnel : HTTPS, sans identifiants, et pas d'IP privée écrite en clair.
pub fn check_url(u: &url::Url) -> Result<(), String> {
    if u.scheme() != "https" {
        return Err("HTTPS obligatoire pour un service personnel".into());
    }
    if !u.username().is_empty() || u.password().is_some() {
        return Err("pas d'identifiants dans l'adresse".into());
    }
    match u.host() {
        Some(url::Host::Ipv4(ip)) if !public_ip(IpAddr::V4(ip)) => Err("adresse du réseau local refusée".into()),
        Some(url::Host::Ipv6(ip)) if !public_ip(IpAddr::V6(ip)) => Err("adresse du réseau local refusée".into()),
        Some(url::Host::Domain(d)) if d.eq_ignore_ascii_case("localhost") || d.to_ascii_lowercase().ends_with(".localhost") || d.ends_with(".local") => Err("adresse du réseau local refusée".into()),
        None => Err("adresse sans hôte".into()),
        _ => Ok(()),
    }
}

/// Résolveur qui ne rend que des adresses publiques : un domaine pointé vers 127.0.0.1 ou 192.168.x échoue.
struct PublicOnly;

impl reqwest::dns::Resolve for PublicOnly {
    fn resolve(&self, name: reqwest::dns::Name) -> reqwest::dns::Resolving {
        let host = name.as_str().to_string();
        Box::pin(async move {
            let all: Vec<SocketAddr> = tokio::net::lookup_host((host.as_str(), 0)).await?.collect();
            let ok: Vec<SocketAddr> = all.into_iter().filter(|a| public_ip(a.ip())).collect();
            if ok.is_empty() {
                return Err(format!("{host} : adresse du réseau local refusée").into());
            }
            let addrs: reqwest::dns::Addrs = Box::new(ok.into_iter());
            Ok(addrs)
        })
    }
}

/// Client HTTP d'un MCP personnel : résolution filtrée, redirections vérifiées, aucun mandataire (proxy).
pub fn client(timeout: Duration) -> reqwest::Result<reqwest::Client> {
    reqwest::Client::builder()
        .timeout(timeout)
        .https_only(true)
        .no_proxy()
        .dns_resolver(Arc::new(PublicOnly))
        .redirect(reqwest::redirect::Policy::custom(|a| {
            if a.previous().len() >= 3 {
                a.error("trop de redirections")
            } else if check_url(a.url()).is_err() {
                a.error("redirection vers le réseau local refusée")
            } else {
                a.follow()
            }
        }))
        .user_agent(concat!("Akastan/", env!("CARGO_PKG_VERSION")))
        .build()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn private_and_local_addresses_are_refused() {
        for ip in ["127.0.0.1", "10.1.2.3", "172.16.0.1", "172.31.255.255", "192.168.1.10", "169.254.169.254", "0.0.0.0", "100.64.0.1", "::1", "fe80::1", "fd00::1", "::ffff:192.168.1.1", "::ffff:127.0.0.1"] {
            assert!(!public_ip(ip.parse().unwrap()), "{ip}");
        }
        for ip in ["1.1.1.1", "172.32.0.1", "8.8.8.8", "2606:4700:4700::1111"] {
            assert!(public_ip(ip.parse().unwrap()), "{ip}");
        }
    }

    #[test]
    fn personal_urls_need_https_and_a_public_host() {
        let ok = |u: &str| check_url(&url::Url::parse(u).unwrap()).is_ok();
        assert!(ok("https://mcp.notion.com/mcp"));
        assert!(!ok("http://mcp.notion.com/mcp"));
        assert!(!ok("https://127.0.0.1/mcp"));
        assert!(!ok("https://[::1]/mcp"));
        assert!(!ok("https://192.168.1.20:8443/mcp"));
        assert!(!ok("https://localhost/mcp"));
        assert!(!ok("https://user:pw@mcp.notion.com/mcp"));
    }

    #[tokio::test]
    async fn a_name_resolving_to_loopback_is_refused() {
        // « localhost » passe par le résolveur : seules des adresses locales, donc refus
        let r = reqwest::dns::Resolve::resolve(&PublicOnly, "localhost".parse().unwrap()).await;
        assert!(r.is_err());
    }
}
