//! Compte Google relié par « Continuer avec Google » : jeton d'accès (fourni et renouvelé par le noyau) et agenda
//! Google (API Calendar, lecture seule). Gmail s'en sert aussi, en IMAP et SMTP avec XOAUTH2.

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use chrono::{DateTime, NaiveDate, Utc};
use serde_json::Value;

use crate::calendar::CalEvent;
use crate::{Error, Result};

/// Fin des messages d'un accès Google retiré (à relier par Monsieur) ; toute autre erreur de jeton est passagère.
pub const RELINK: &str = "reliez Gmail de nouveau";

/// L'erreur de jeton dit-elle que l'accès est retiré (et non une panne passagère, réseau ou serveur) ?
pub fn token_revoked(err: &str) -> bool {
    err.contains(RELINK) || err.contains("compte Google non relié") || err.contains("connexion Google non réglée")
}

/// Jeton d'accès Google valable (renouvelé au besoin par celui qui l'implémente). Erreur d'accès retiré : voir
/// [`token_revoked`].
pub trait AccessToken: Send + Sync {
    fn token(&self) -> Pin<Box<dyn Future<Output = std::result::Result<String, String>> + Send + '_>>;
}

/// Chaîne SASL XOAUTH2 (avant base64) : `user=…\x01auth=Bearer …\x01\x01`.
pub fn xoauth2(user: &str, token: &str) -> String {
    format!("user={user}\x01auth=Bearer {token}\x01\x01")
}

pub struct GoogleCalendar {
    http: reqwest::Client,
    token: Arc<dyn AccessToken>,
    me: String,
}

impl GoogleCalendar {
    pub fn new(http: reqwest::Client, token: Arc<dyn AccessToken>, me: &str) -> Self {
        Self { http, token, me: me.trim().to_lowercase() }
    }

    pub async fn events(&self, start: DateTime<Utc>, end: DateTime<Utc>) -> Result<Vec<CalEvent>> {
        let token = self.token.token().await.map_err(Error::Denied)?;
        let mut out = Vec::new();
        let mut page: Option<String> = None;
        // quelques pages au plus : un agenda très chargé reste borné
        for _ in 0..5 {
            let mut q = vec![
                ("timeMin", start.to_rfc3339()),
                ("timeMax", end.to_rfc3339()),
                ("singleEvents", "true".to_string()),
                ("orderBy", "startTime".to_string()),
                ("maxResults", "250".to_string()),
            ];
            if let Some(p) = &page {
                q.push(("pageToken", p.clone()));
            }
            let v: Value = self
                .http
                .get("https://www.googleapis.com/calendar/v3/calendars/primary/events")
                .bearer_auth(&token)
                .query(&q)
                .send()
                .await?
                .error_for_status()?
                .json()
                .await?;
            out.extend(v["items"].as_array().into_iter().flatten().filter_map(|e| self.event(e)));
            page = v["nextPageToken"].as_str().map(String::from);
            if page.is_none() {
                break;
            }
        }
        Ok(out)
    }

    fn event(&self, e: &Value) -> Option<CalEvent> {
        if e["status"].as_str() == Some("cancelled") {
            return None;
        }
        // refusé par Monsieur : ne compte pas
        let mine = e["attendees"].as_array().into_iter().flatten().find(|a| a["self"].as_bool() == Some(true));
        if mine.is_some_and(|a| a["responseStatus"].as_str() == Some("declined")) {
            return None;
        }
        let at = |v: &Value| -> Option<(DateTime<Utc>, bool)> {
            if let Some(dt) = v["dateTime"].as_str() {
                return DateTime::parse_from_rfc3339(dt).ok().map(|d| (d.with_timezone(&Utc), false));
            }
            let d = NaiveDate::parse_from_str(v["date"].as_str()?, "%Y-%m-%d").ok()?;
            Some((d.and_hms_opt(0, 0, 0)?.and_utc(), true))
        };
        let (start, all_day) = at(&e["start"])?;
        let (end, _) = at(&e["end"])?;
        let s = |k: &str| e[k].as_str().unwrap_or_default().to_string();
        Some(CalEvent {
            id: s("id"),
            title: if s("summary").is_empty() { "(sans titre)".into() } else { s("summary") },
            location: Some(s("location")).filter(|l| !l.is_empty()),
            start,
            end,
            all_day,
            updated: s("updated"),
            busy: e["transparency"].as_str() != Some("transparent"),
            attendees: e["attendees"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|a| a["email"].as_str())
                .map(str::to_lowercase)
                .filter(|a| *a != self.me)
                .collect(),
            calendar: "Google".into(),
            recurring: e["recurringEventId"].is_string(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Fixed;
    impl AccessToken for Fixed {
        fn token(&self) -> Pin<Box<dyn Future<Output = std::result::Result<String, String>> + Send + '_>> {
            Box::pin(async { Ok("t".into()) })
        }
    }

    #[test]
    fn google_events() {
        let _ = rustls::crypto::ring::default_provider().install_default();
        let c = GoogleCalendar::new(reqwest::Client::new(), Arc::new(Fixed), "Moi@x.fr");
        let e = serde_json::json!({"id": "1", "summary": "Dentiste", "start": {"dateTime": "2026-12-10T14:00:00+01:00"}, "end": {"dateTime": "2026-12-10T15:00:00+01:00"},
            "attendees": [{"email": "moi@x.fr", "self": true, "responseStatus": "accepted"}, {"email": "Dr@x.fr"}], "updated": "u"});
        let ev = c.event(&e).unwrap();
        assert_eq!((ev.title.as_str(), ev.all_day, ev.attendees.clone()), ("Dentiste", false, vec!["dr@x.fr".to_string()]));
        assert_eq!(ev.start.to_rfc3339(), "2026-12-10T13:00:00+00:00");
        let day = serde_json::json!({"id": "2", "start": {"date": "2026-12-24"}, "end": {"date": "2026-12-25"}, "transparency": "transparent"});
        let ev = c.event(&day).unwrap();
        assert!(ev.all_day && !ev.busy && ev.title == "(sans titre)");
        let declined = serde_json::json!({"id": "3", "start": {"date": "2026-12-24"}, "end": {"date": "2026-12-25"}, "attendees": [{"self": true, "responseStatus": "declined"}]});
        assert!(c.event(&declined).is_none());
        assert_eq!(xoauth2("a@x.fr", "tok"), "user=a@x.fr\x01auth=Bearer tok\x01\x01");
    }
}
