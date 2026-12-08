//! Agenda par adresse iCal secrète (iCloud, Google…), lecture seule.
//! Téléchargement conditionnel (`ETag` / `If-Modified-Since`, audit P4), HTTPS obligatoire, redirections limitées
//! au même hôte (audit S8). Récurrences développées avec `rrule`.

use chrono::{DateTime, Duration, NaiveDate, NaiveDateTime, TimeZone, Utc};
use chrono_tz::Tz;
use tokio::sync::Mutex;

use crate::calendar::CalEvent;
use crate::{Error, Result};

#[derive(Default)]
struct Cached {
    etag: Option<String>,
    modified: Option<String>,
    body: String,
}

pub struct IcsSource {
    http: reqwest::Client,
    url: String,
    me: String,
    tz: Tz,
    cache: Mutex<Cached>,
}

impl IcsSource {
    pub fn new(http: reqwest::Client, url: &str, me: &str, tz: Tz) -> Result<Self> {
        let url = url.trim();
        let url = url.strip_prefix("webcal://").map(|r| format!("https://{r}")).unwrap_or_else(|| url.to_string());
        if !url.starts_with("https://") {
            return Err(Error::Remote("l'adresse iCal doit être en HTTPS".into()));
        }
        Ok(Self { http, url, me: me.to_lowercase(), tz, cache: Mutex::new(Cached::default()) })
    }

    async fn fetch(&self) -> Result<String> {
        let mut c = self.cache.lock().await;
        let mut req = self.http.get(&self.url);
        if let Some(e) = &c.etag {
            req = req.header("If-None-Match", e);
        }
        if let Some(m) = &c.modified {
            req = req.header("If-Modified-Since", m);
        }
        let r = req.send().await?;
        if r.status() == reqwest::StatusCode::NOT_MODIFIED {
            return Ok(c.body.clone());
        }
        let r = r.error_for_status()?;
        c.etag = r.headers().get("etag").and_then(|v| v.to_str().ok()).map(String::from);
        c.modified = r.headers().get("last-modified").and_then(|v| v.to_str().ok()).map(String::from);
        c.body = r.text().await?;
        Ok(c.body.clone())
    }

    pub async fn events(&self, start: DateTime<Utc>, end: DateTime<Utc>) -> Result<Vec<CalEvent>> {
        let body = self.fetch().await?;
        Ok(parse(&body, start, end, self.tz, &self.me))
    }
}

/// Lignes « dépliées » (RFC 5545 : une ligne qui commence par un espace continue la précédente).
fn unfold(text: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for line in text.split('\n') {
        let line = line.trim_end_matches('\r');
        if (line.starts_with(' ') || line.starts_with('\t')) && !out.is_empty() {
            out.last_mut().unwrap().push_str(&line[1..]);
        } else {
            out.push(line.to_string());
        }
    }
    out
}

#[derive(Debug, Default, Clone)]
struct Prop {
    params: Vec<(String, String)>,
    value: String,
}

impl Prop {
    fn param(&self, k: &str) -> Option<&str> {
        self.params.iter().find(|(n, _)| n.eq_ignore_ascii_case(k)).map(|(_, v)| v.as_str())
    }
}

fn split_prop(line: &str) -> Option<(String, Prop)> {
    // le séparateur nom/valeur est le premier « : » hors guillemets
    let mut in_q = false;
    let idx = line.char_indices().find(|(_, c)| {
        if *c == '"' {
            in_q = !in_q;
        }
        *c == ':' && !in_q
    })?.0;
    let (head, value) = (&line[..idx], &line[idx + 1..]);
    let mut parts = head.split(';');
    let name = parts.next()?.to_ascii_uppercase();
    let params = parts.filter_map(|p| p.split_once('=')).map(|(k, v)| (k.to_ascii_uppercase(), v.trim_matches('"').to_string())).collect();
    Some((name, Prop { params, value: value.to_string() }))
}

fn unescape(s: &str) -> String {
    s.replace("\\n", "\n").replace("\\N", "\n").replace("\\,", ",").replace("\\;", ";").replace("\\\\", "\\")
}

/// Instant d'une propriété de date ; `all_day` si c'est une date sans heure.
fn when(p: &Prop, tz: Tz) -> Option<(DateTime<Utc>, bool)> {
    let v = p.value.trim();
    if p.param("VALUE") == Some("DATE") || v.len() == 8 {
        let d = NaiveDate::parse_from_str(v, "%Y%m%d").ok()?;
        return Some((tz.from_local_datetime(&d.and_hms_opt(0, 0, 0)?).earliest()?.with_timezone(&Utc), true));
    }
    if let Some(z) = v.strip_suffix('Z') {
        let n = NaiveDateTime::parse_from_str(z, "%Y%m%dT%H%M%S").ok()?;
        return Some((Utc.from_utc_datetime(&n), false));
    }
    let n = NaiveDateTime::parse_from_str(v, "%Y%m%dT%H%M%S").ok()?;
    let zone: Tz = p.param("TZID").and_then(|t| t.parse().ok()).unwrap_or(tz);
    Some((zone.from_local_datetime(&n).earliest()?.with_timezone(&Utc), false))
}

fn duration(v: &str) -> Option<Duration> {
    // P1D, PT1H30M, P1W…
    let v = v.trim().trim_start_matches('+');
    let neg = v.starts_with('-');
    let v = v.trim_start_matches('-').strip_prefix('P')?;
    let (mut total, mut num, mut in_time) = (Duration::zero(), String::new(), false);
    for c in v.chars() {
        match c {
            'T' => in_time = true,
            '0'..='9' => num.push(c),
            _ => {
                let n: i64 = num.parse().ok()?;
                num.clear();
                total += match (c, in_time) {
                    ('W', _) => Duration::weeks(n),
                    ('D', _) => Duration::days(n),
                    ('H', true) => Duration::hours(n),
                    ('M', true) => Duration::minutes(n),
                    ('S', true) => Duration::seconds(n),
                    _ => return None,
                };
            }
        }
    }
    Some(if neg { -total } else { total })
}

/// Analyse un calendrier iCal et développe les occurrences entre `start` et `end`.
pub fn parse(text: &str, start: DateTime<Utc>, end: DateTime<Utc>, tz: Tz, me: &str) -> Vec<CalEvent> {
    let mut out = Vec::new();
    let mut cur: Option<Vec<(String, Prop)>> = None;
    let mut overrides: Vec<(String, DateTime<Utc>)> = Vec::new(); // (uid, recurrence-id) remplacées
    let mut blocks: Vec<Vec<(String, Prop)>> = Vec::new();
    for line in unfold(text) {
        match line.as_str() {
            "BEGIN:VEVENT" => cur = Some(Vec::new()),
            "END:VEVENT" => {
                if let Some(b) = cur.take() {
                    blocks.push(b);
                }
            }
            _ => {
                if let (Some(b), Some(p)) = (cur.as_mut(), split_prop(&line)) {
                    b.push(p);
                }
            }
        }
    }
    for b in &blocks {
        let get = |n: &str| b.iter().find(|(k, _)| k == n).map(|(_, p)| p);
        if let (Some(uid), Some(rid)) = (get("UID"), get("RECURRENCE-ID"))
            && let Some((t, _)) = when(rid, tz) {
                overrides.push((uid.value.clone(), t));
            }
    }
    for b in &blocks {
        let get = |n: &str| b.iter().find(|(k, _)| k == n).map(|(_, p)| p);
        let all = |n: &'static str| b.iter().filter(move |(k, _)| k == n).map(|(_, p)| p);
        if get("STATUS").is_some_and(|s| s.value.eq_ignore_ascii_case("CANCELLED")) {
            continue;
        }
        let Some(ds) = get("DTSTART") else { continue };
        let Some((dtstart, all_day)) = when(ds, tz) else { continue };
        let length = get("DTEND")
            .and_then(|p| when(p, tz))
            .map(|(e, _)| e - dtstart)
            .or_else(|| get("DURATION").and_then(|p| duration(&p.value)))
            .unwrap_or(if all_day { Duration::days(1) } else { Duration::hours(1) });
        let uid = get("UID").map(|p| p.value.clone()).unwrap_or_default();
        let is_override = get("RECURRENCE-ID").is_some();
        let base = CalEvent {
            id: uid.clone(),
            title: get("SUMMARY").map(|p| unescape(&p.value)).unwrap_or_else(|| "(sans titre)".into()),
            location: get("LOCATION").map(|p| unescape(&p.value)).filter(|s| !s.is_empty()),
            start: dtstart,
            end: dtstart + length,
            all_day,
            updated: get("LAST-MODIFIED").map(|p| p.value.clone()).unwrap_or_default(),
            busy: !get("TRANSP").is_some_and(|p| p.value.eq_ignore_ascii_case("TRANSPARENT")),
            attendees: all("ATTENDEE").map(|p| p.value.to_lowercase().trim_start_matches("mailto:").to_string()).filter(|a| a != me).collect(),
            calendar: String::new(),
            recurring: false,
        };
        let occurrences: Vec<DateTime<Utc>> = match get("RRULE").filter(|_| !is_override) {
            None => vec![dtstart],
            Some(rule) => expand(ds, rule, &all("EXDATE").cloned().collect::<Vec<_>>(), tz, start - length, end).unwrap_or_else(|| vec![dtstart]),
        };
        let recurring = occurrences.len() > 1 || get("RRULE").is_some() || is_override;
        for occ in occurrences {
            if occ + length <= start || occ >= end {
                continue;
            }
            if !is_override && get("RRULE").is_some() && overrides.iter().any(|(u, t)| u == &uid && *t == occ) {
                continue; // occurrence remplacée par sa version modifiée
            }
            let mut e = base.clone();
            e.recurring = recurring;
            e.start = occ;
            e.end = occ + length;
            if recurring {
                e.id = format!("{uid}@{}", occ.format("%Y%m%dT%H%M%SZ"));
            }
            out.push(e);
        }
    }
    out.sort_by_key(|e| e.start);
    out
}

fn expand(ds: &Prop, rule: &Prop, exdates: &[Prop], tz: Tz, from: DateTime<Utc>, to: DateTime<Utc>) -> Option<Vec<DateTime<Utc>>> {
    let mut spec = String::new();
    let start_line = match ds.param("TZID") {
        Some(t) => format!("DTSTART;TZID={t}:{}", ds.value),
        None if ds.value.len() == 8 => format!("DTSTART;TZID={}:{}T000000", tz.name(), ds.value),
        None if ds.value.ends_with('Z') => format!("DTSTART:{}", ds.value),
        None => format!("DTSTART;TZID={}:{}", tz.name(), ds.value),
    };
    spec.push_str(&start_line);
    spec.push('\n');
    spec.push_str(&format!("RRULE:{}", rule.value));
    for ex in exdates {
        for v in ex.value.split(',') {
            let line = match ex.param("TZID") {
                Some(t) => format!("\nEXDATE;TZID={t}:{v}"),
                None if v.len() == 8 => format!("\nEXDATE;TZID={}:{v}T000000", tz.name()),
                None => format!("\nEXDATE:{v}"),
            };
            spec.push_str(&line);
        }
    }
    let set: rrule::RRuleSet = spec.parse().ok()?;
    let set = set.after(from.with_timezone(&rrule::Tz::UTC)).before(to.with_timezone(&rrule::Tz::UTC));
    Some(set.all(500).dates.into_iter().map(|d| d.with_timezone(&Utc)).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    const ICS: &str = "BEGIN:VCALENDAR\r\nBEGIN:VEVENT\r\nUID:a\r\nDTSTART;TZID=Europe/Paris:20261127T093000\r\nDTEND;TZID=Europe/Paris:20261127T100000\r\nSUMMARY:Point \r\n équipe\r\nATTENDEE;PARTSTAT=ACCEPTED:mailto:claire@example.com\r\nEND:VEVENT\r\nBEGIN:VEVENT\r\nUID:b\r\nDTSTART;TZID=Europe/Paris:20261123T080000\r\nDURATION:PT2H\r\nRRULE:FREQ=WEEKLY;BYDAY=MO,FR\r\nEXDATE;TZID=Europe/Paris:20261130T080000\r\nSUMMARY:Cours d\\, IaaS\r\nEND:VEVENT\r\nBEGIN:VEVENT\r\nUID:c\r\nDTSTART;VALUE=DATE:20261128\r\nSUMMARY:Anniversaire\r\nSTATUS:CANCELLED\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";

    #[test]
    fn parses_and_expands() {
        let tz = chrono_tz::Europe::Paris;
        let start = Utc.with_ymd_and_hms(2026, 11, 26, 0, 0, 0).unwrap();
        let end = start + Duration::days(10);
        let ev = parse(ICS, start, end, tz, "moi@example.com");
        let titles: Vec<_> = ev.iter().map(|e| (e.title.as_str(), e.start.with_timezone(&tz).format("%d %H:%M").to_string())).collect();
        assert_eq!(titles, vec![("Cours d, IaaS", "27 08:00".to_string()), ("Point équipe", "27 09:30".to_string()), ("Cours d, IaaS", "04 08:00".to_string())]);
        assert_eq!(ev[1].attendees, vec!["claire@example.com"]);
        assert!(ev.iter().all(|e| e.title != "Anniversaire"));
    }

    #[test]
    fn durations() {
        assert_eq!(duration("PT1H30M"), Some(Duration::minutes(90)));
        assert_eq!(duration("P1D"), Some(Duration::days(1)));
        assert_eq!(duration("x"), None);
    }
}
