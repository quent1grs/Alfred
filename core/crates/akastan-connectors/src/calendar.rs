//! Agenda (lecture seule) : rendez-vous à venir et conflits, remontés au Vigile.

use std::sync::Arc;
use std::time::Duration as StdDuration;

use akastan_core::actions::ActionSpec;
use akastan_core::domain::{Event, Level, Sensitivity};
use async_trait::async_trait;
use chrono::{DateTime, Duration, Utc};
use chrono_tz::Tz;
use serde::Serialize;
use serde_json::{Value, json};
use tokio::sync::Mutex;

use crate::calendar_mac::MacSource;
use crate::ics::IcsSource;
use crate::{Connector, Result};

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct CalEvent {
    pub id: String,
    pub title: String,
    pub location: Option<String>,
    pub start: DateTime<Utc>,
    pub end: DateTime<Utc>,
    pub all_day: bool,
    pub updated: String,
    /// Occupé (faux pour un événement « disponible »).
    pub busy: bool,
    /// Autres participants (adresse de Monsieur exclue).
    pub attendees: Vec<String>,
    pub calendar: String,
}

/// Paires d'événements occupés qui se chevauchent (journées entières exclues).
pub fn conflicts(events: &[CalEvent]) -> Vec<(&CalEvent, &CalEvent)> {
    let busy: Vec<&CalEvent> = events.iter().filter(|e| e.busy && !e.all_day).collect();
    let mut out = Vec::new();
    for (i, a) in busy.iter().enumerate() {
        for b in &busy[i + 1..] {
            if a.start < b.end && b.start < a.end {
                out.push((*a, *b));
            }
        }
    }
    out
}

/// D'où vient l'agenda.
pub enum Source {
    Ics(IcsSource),
    Mac(MacSource),
}

pub struct Calendar {
    source: Source,
    tz: Tz,
    upcoming: Mutex<Vec<CalEvent>>,
}

impl Calendar {
    pub fn new(source: Source, tz: Tz) -> Arc<Self> {
        Arc::new(Self { source, tz, upcoming: Mutex::new(Vec::new()) })
    }

    pub async fn list(&self, start: DateTime<Utc>, end: DateTime<Utc>) -> Result<Vec<CalEvent>> {
        match &self.source {
            Source::Ics(s) => s.events(start, end).await,
            Source::Mac(m) => m.events(start, end).await,
        }
    }

    /// Rendez-vous d'un jour local (0 = aujourd'hui).
    pub async fn day(&self, offset: i64) -> Result<Vec<CalEvent>> {
        let local = Utc::now().with_timezone(&self.tz).date_naive() + Duration::days(offset);
        let start = chrono::TimeZone::from_local_datetime(&self.tz, &local.and_hms_opt(0, 0, 0).unwrap()).earliest().unwrap().with_timezone(&Utc);
        self.list(start, start + Duration::days(1)).await
    }
}

#[async_trait]
impl Connector for Calendar {
    fn name(&self) -> &'static str {
        "calendar"
    }
    fn poll_every(&self) -> Option<StdDuration> {
        Some(StdDuration::from_secs(15 * 60))
    }

    async fn poll(&self) -> Result<Vec<Event>> {
        let now = Utc::now();
        let items = self.list(now, now + Duration::days(7)).await?;
        let mut events = Vec::new();
        for e in &items {
            let mut ev = Event::new("calendar", "event", e.id.clone(), e.title.clone());
            ev.revision = e.updated.clone();
            ev.body = e.location.clone().unwrap_or_default();
            ev.deadline = Some(e.start);
            ev.sensitivity = Sensitivity::Sensitive;
            ev.public_title = Some("Rendez-vous à venir".into());
            if !e.attendees.is_empty() {
                ev = ev.hint("attendees", e.attendees.len());
            }
            events.push(ev);
        }
        for (a, b) in conflicts(&items) {
            let soon = a.start - now < Duration::hours(48);
            let mut ev = Event::new("calendar", "conflict", format!("{}|{}", a.id, b.id), format!("Conflit : « {} » et « {} »", a.title, b.title))
                .force(if soon { Level::Notify } else { Level::Dashboard }, "rule:conflit d'agenda");
            ev.deadline = Some(a.start);
            ev.public_title = Some("Conflit d'agenda".into());
            events.push(ev);
        }
        *self.upcoming.lock().await = items;
        Ok(events)
    }

    async fn snapshot(&self) -> Value {
        let tz = self.tz;
        let up = self.upcoming.lock().await.clone();
        json!({"upcoming": up.iter().take(20).map(|e| json!({
            "titre": e.title,
            "debut": e.start.with_timezone(&tz).format("%Y-%m-%d %H:%M").to_string(),
            "fin": e.end.with_timezone(&tz).format("%H:%M").to_string(),
            "lieu": e.location,
            "journee": e.all_day,
        })).collect::<Vec<_>>()})
    }

    fn actions(self: Arc<Self>) -> Vec<ActionSpec> {
        let me = self.clone();
        vec![ActionSpec::new(
            "calendar.list",
            "Lister les rendez-vous d'une période (lecture seule). Dates ISO 8601 avec fuseau.",
            json!({"type": "object", "required": ["start", "end"], "properties": {"start": {"type": "string"}, "end": {"type": "string"}}}),
            move |p: Value| {
                let me = me.clone();
                async move {
                    let parse = |k: &str| p[k].as_str().and_then(|s| DateTime::parse_from_rfc3339(s).ok()).map(|d| d.with_timezone(&Utc));
                    let (Some(s), Some(e)) = (parse("start"), parse("end")) else {
                        return Err(akastan_core::error::Error::InvalidParams("dates ISO 8601 attendues".into()));
                    };
                    let tz = me.tz;
                    let items = me.list(s, e.min(s + Duration::days(62))).await?;
                    Ok(json!(items.iter().map(|e| json!({
                        "titre": e.title, "lieu": e.location, "journee": e.all_day,
                        "debut": e.start.with_timezone(&tz).to_rfc3339(), "fin": e.end.with_timezone(&tz).to_rfc3339(),
                    })).collect::<Vec<_>>()))
                }
            },
        )
        .read_only()]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    fn ev(id: &str, h0: u32, h1: u32) -> CalEvent {
        CalEvent {
            id: id.into(),
            title: id.into(),
            location: None,
            start: Utc.with_ymd_and_hms(2026, 11, 27, h0, 0, 0).unwrap(),
            end: Utc.with_ymd_and_hms(2026, 11, 27, h1, 0, 0).unwrap(),
            all_day: false,
            updated: String::new(),
            busy: true,
            attendees: vec![],
            calendar: String::new(),
        }
    }

    #[test]
    fn finds_overlaps() {
        let list = [ev("a", 9, 11), ev("b", 10, 12), ev("c", 12, 13)];
        let c = conflicts(&list);
        assert_eq!(c.len(), 1);
        assert_eq!((c[0].0.id.as_str(), c[0].1.id.as_str()), ("a", "b"));
    }
}
