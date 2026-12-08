//! Agenda du Mac (EventKit) : tous les calendriers configurés sur la machine (iCloud, Google, Exchange…), sans
//! adresse secrète ni réseau. Autorisation demandée une fois par macOS (« Akastan souhaite accéder à votre
//! calendrier »). Lecture, et ajout d'un événement quand Monsieur le demande (sans carte).

use chrono::{DateTime, Utc};

use crate::calendar::CalEvent;
use crate::{Error, Result};

#[cfg(target_os = "macos")]
mod imp {
    use super::*;
    use block2::RcBlock;
    use chrono::TimeZone;
    use objc2::runtime::Bool;
    use objc2_event_kit::{EKAuthorizationStatus, EKEntityType, EKEventAvailability, EKEventStore};
    use objc2_foundation::{NSDate, NSError};

    pub fn authorized() -> bool {
        // SAFETY : appel de classe sans état.
        let s = unsafe { EKEventStore::authorizationStatusForEntityType(EKEntityType::Event) };
        s == EKAuthorizationStatus::FullAccess
    }

    /// Demande l'accès (affiche la fenêtre de macOS la première fois) ; `true` si accordé.
    pub async fn request() -> bool {
        if authorized() {
            return true;
        }
        let (tx, rx) = tokio::sync::oneshot::channel::<bool>();
        let tx = std::sync::Mutex::new(Some(tx));
        {
            // SAFETY : magasin créé et utilisé sur ce fil ; le bloc ne capture que l'émetteur.
            let store = unsafe { EKEventStore::new() };
            let block = RcBlock::new(move |granted: Bool, _err: *mut NSError| {
                if let Some(t) = tx.lock().unwrap().take() {
                    let _ = t.send(granted.as_bool());
                }
            });
            unsafe { store.requestFullAccessToEventsWithCompletion(&*block as *const _ as *mut _) };
        }
        rx.await.unwrap_or(false)
    }

    fn to_utc(d: &NSDate) -> DateTime<Utc> {
        let secs = d.timeIntervalSince1970();
        Utc.timestamp_opt(secs.floor() as i64, 0).single().unwrap_or_else(Utc::now)
    }

    /// Ajoute un événement au calendrier par défaut ; renvoie son identifiant EventKit.
    pub fn add(title: &str, start: DateTime<Utc>, end: DateTime<Utc>, all_day: bool, notes: &str) -> Result<String> {
        use objc2_event_kit::{EKEvent, EKSpan};
        use objc2_foundation::NSString;
        if !authorized() {
            return Err(Error::Denied("accès à l'agenda du Mac non accordé (Réglages Système > Confidentialité > Calendriers)".into()));
        }
        // SAFETY : objets EventKit créés et utilisés sur ce fil uniquement.
        unsafe {
            let store = EKEventStore::new();
            let cal = store.defaultCalendarForNewEvents().ok_or(Error::Missing("calendrier par défaut"))?;
            let ev = EKEvent::eventWithEventStore(&store);
            ev.setTitle(Some(&NSString::from_str(title)));
            ev.setStartDate(Some(&NSDate::dateWithTimeIntervalSince1970(start.timestamp() as f64)));
            ev.setEndDate(Some(&NSDate::dateWithTimeIntervalSince1970(end.timestamp() as f64)));
            ev.setAllDay(all_day);
            if !notes.is_empty() {
                ev.setNotes(Some(&NSString::from_str(notes)));
            }
            ev.setCalendar(Some(&cal));
            store.saveEvent_span_commit_error(&ev, EKSpan::ThisEvent, true).map_err(|e| Error::Remote(e.localizedDescription().to_string()))?;
            Ok(ev.calendarItemIdentifier().to_string())
        }
    }

    pub fn events(start: DateTime<Utc>, end: DateTime<Utc>, exclude: &[String]) -> Result<Vec<CalEvent>> {
        if !authorized() {
            return Err(Error::Denied("accès à l'agenda du Mac non accordé".into()));
        }
        // SAFETY : objets EventKit créés et lus sur ce fil uniquement.
        unsafe {
            let store = EKEventStore::new();
            let s = NSDate::dateWithTimeIntervalSince1970(start.timestamp() as f64);
            let e = NSDate::dateWithTimeIntervalSince1970(end.timestamp() as f64);
            let pred = store.predicateForEventsWithStartDate_endDate_calendars(&s, &e, None);
            let list = store.eventsMatchingPredicate(&pred);
            let mut out = Vec::new();
            for ev in list.iter() {
                let calendar = ev.calendar().map(|c| c.title().to_string()).unwrap_or_default();
                if exclude.iter().any(|x| x.eq_ignore_ascii_case(&calendar)) {
                    continue;
                }
                let start = to_utc(&ev.startDate());
                out.push(CalEvent {
                    id: format!("{}@{}", ev.calendarItemIdentifier(), start.timestamp()),
                    title: ev.title().to_string(),
                    location: ev.location().map(|l| l.to_string()).filter(|l| !l.is_empty()),
                    start,
                    end: to_utc(&ev.endDate()),
                    all_day: ev.isAllDay(),
                    updated: ev.lastModifiedDate().map(|d| d.timeIntervalSince1970().to_string()).unwrap_or_default(),
                    busy: ev.availability() != EKEventAvailability::Free,
                    attendees: ev.attendees().map(|a| a.iter().map(|p| p.URL().absoluteString().map(|s| s.to_string()).unwrap_or_default().trim_start_matches("mailto:").to_lowercase()).collect()).unwrap_or_default(),
                    calendar,
                    recurring: ev.hasRecurrenceRules(),
                });
            }
            out.sort_by_key(|e| e.start);
            Ok(out)
        }
    }
}

#[cfg(not(target_os = "macos"))]
mod imp {
    use super::*;
    pub fn authorized() -> bool {
        false
    }
    pub async fn request() -> bool {
        false
    }
    pub fn events(_: DateTime<Utc>, _: DateTime<Utc>, _: &[String]) -> Result<Vec<CalEvent>> {
        Err(Error::Missing("agenda du Mac (macOS uniquement)"))
    }
    pub fn add(_: &str, _: DateTime<Utc>, _: DateTime<Utc>, _: bool, _: &str) -> Result<String> {
        Err(Error::Missing("agenda du Mac (macOS uniquement)"))
    }
}

pub use imp::{authorized, request};

/// Source « agenda du Mac ».
pub struct MacSource {
    pub exclude: Vec<String>,
}

impl MacSource {
    pub async fn events(&self, start: DateTime<Utc>, end: DateTime<Utc>) -> Result<Vec<CalEvent>> {
        let ex = self.exclude.clone();
        tokio::task::spawn_blocking(move || imp::events(start, end, &ex)).await.map_err(|e| Error::Remote(e.to_string()))?
    }

    pub async fn add(&self, title: &str, start: DateTime<Utc>, end: DateTime<Utc>, all_day: bool, notes: &str) -> Result<String> {
        let (t, n): (String, String) = (title.chars().take(200).collect(), notes.chars().take(2000).collect());
        // pas encore autorisé : la fenêtre de macOS s'ouvre maintenant, plutôt qu'un renvoi vers les réglages
        if !imp::authorized() && !imp::request().await {
            return Err(Error::Denied("Monsieur a refusé l'accès à l'agenda (Réglages Système > Confidentialité > Calendriers pour revenir dessus)".into()));
        }
        tokio::task::spawn_blocking(move || imp::add(&t, start, end, all_day, &n)).await.map_err(|e| Error::Remote(e.to_string()))?
    }
}
