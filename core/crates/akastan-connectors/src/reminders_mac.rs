//! Copie des rappels d'Alfred dans l'app Rappels d'Apple (EventKit), quand le noyau tourne sur un Mac : la
//! notification arrive aussi sur l'iPhone et la montre, même si Alfred est éteint. Option (Réglages > Rappels et
//! alarmes) ; macOS demande l'autorisation une fois. Rien ne part sur le réseau ici : c'est iCloud qui synchronise,
//! si Monsieur l'a activé.

use chrono::{DateTime, Utc};

use crate::{Error, Result};

#[cfg(target_os = "macos")]
mod imp {
    use super::*;
    use block2::RcBlock;
    use objc2::runtime::Bool;
    use objc2_event_kit::{EKAlarm, EKAuthorizationStatus, EKEntityType, EKEventStore, EKReminder};
    use objc2_foundation::{NSDate, NSError, NSString};

    pub fn authorized() -> bool {
        // SAFETY : appel de classe sans état.
        unsafe { EKEventStore::authorizationStatusForEntityType(EKEntityType::Reminder) == EKAuthorizationStatus::FullAccess }
    }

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
            unsafe { store.requestFullAccessToRemindersWithCompletion(&*block as *const _ as *mut _) };
        }
        rx.await.unwrap_or(false)
    }

    pub fn add(title: &str, due: DateTime<Utc>) -> Result<String> {
        if !authorized() {
            return Err(Error::Denied("accès aux Rappels du Mac non accordé".into()));
        }
        // SAFETY : objets EventKit créés et utilisés sur ce fil uniquement.
        unsafe {
            let store = EKEventStore::new();
            let cal = store.defaultCalendarForNewReminders().ok_or(Error::Missing("liste de rappels par défaut"))?;
            let r = EKReminder::reminderWithEventStore(&store);
            r.setTitle(Some(&NSString::from_str(title)));
            r.setCalendar(Some(&cal));
            r.setNotes(Some(&NSString::from_str("Rappel d'Alfred")));
            r.addAlarm(&EKAlarm::alarmWithAbsoluteDate(&NSDate::dateWithTimeIntervalSince1970(due.timestamp() as f64)));
            store.saveReminder_commit_error(&r, true).map_err(|e| Error::Remote(e.localizedDescription().to_string()))?;
            Ok(r.calendarItemIdentifier().to_string())
        }
    }

    pub fn remove(id: &str) -> Result<bool> {
        if !authorized() {
            return Ok(false);
        }
        // SAFETY : idem.
        unsafe {
            let store = EKEventStore::new();
            let Some(item) = store.calendarItemWithIdentifier(&NSString::from_str(id)) else { return Ok(false) };
            let Ok(r) = item.downcast::<EKReminder>() else { return Ok(false) };
            store.removeReminder_commit_error(&r, true).map_err(|e| Error::Remote(e.localizedDescription().to_string()))?;
            Ok(true)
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
    pub fn add(_: &str, _: DateTime<Utc>) -> Result<String> {
        Err(Error::Missing("Rappels d'Apple (macOS uniquement)"))
    }
    pub fn remove(_: &str) -> Result<bool> {
        Ok(false)
    }
}

pub use imp::{authorized, request};

/// Ajoute un rappel (titre, échéance avec alerte) ; renvoie son identifiant EventKit.
pub async fn add(title: &str, due: DateTime<Utc>) -> Result<String> {
    let t: String = title.chars().take(300).collect();
    tokio::task::spawn_blocking(move || imp::add(&t, due)).await.map_err(|e| Error::Remote(e.to_string()))?
}

pub async fn remove(id: &str) -> Result<bool> {
    let id = id.to_string();
    tokio::task::spawn_blocking(move || imp::remove(&id)).await.map_err(|e| Error::Remote(e.to_string()))?
}
