//! Contacts du Mac (framework Contacts) : trouver une personne par son nom pour l'appeler ou lui écrire.
//! Autorisation demandée une fois par macOS (« Akastan souhaite accéder à vos contacts »). Lecture seule.
//!
//! Coût de confidentialité : seuls les contacts dont le nom correspond à la demande (au plus quelques-uns, avec
//! leurs numéros et adresses) partent au cerveau ; jamais le carnet entier.

/// Une personne du carnet, telle que montrée au cerveau.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct Person {
    pub nom: String,
    /// (libellé, numéro) : « mobile », « domicile »…
    pub telephones: Vec<(String, String)>,
    pub emails: Vec<String>,
}

/// Au plus autant de personnes par recherche.
pub const MAX: usize = 6;

#[cfg(target_os = "macos")]
mod imp {
    use super::*;
    use block2::RcBlock;
    use objc2::rc::Retained;
    use objc2::runtime::{Bool, ProtocolObject};
    use objc2_contacts::{
        CNAuthorizationStatus, CNContact, CNContactEmailAddressesKey, CNContactFamilyNameKey, CNContactGivenNameKey, CNContactNicknameKey, CNContactOrganizationNameKey,
        CNContactPhoneNumbersKey, CNContactStore, CNEntityType, CNKeyDescriptor, CNLabeledValue,
    };
    use objc2_foundation::{NSArray, NSError, NSString};

    pub fn authorized() -> bool {
        // SAFETY : appel de classe sans état.
        let s = unsafe { CNContactStore::authorizationStatusForEntityType(CNEntityType::Contacts) };
        s == CNAuthorizationStatus::Authorized || s == CNAuthorizationStatus::Limited
    }

    /// Demande l'accès (fenêtre de macOS la première fois) ; `true` si accordé.
    pub async fn request() -> bool {
        if authorized() {
            return true;
        }
        let (tx, rx) = tokio::sync::oneshot::channel::<bool>();
        let tx = std::sync::Mutex::new(Some(tx));
        {
            // SAFETY : magasin créé sur ce fil ; le bloc ne capture que l'émetteur.
            let store = unsafe { CNContactStore::new() };
            let block = RcBlock::new(move |granted: Bool, _err: *mut NSError| {
                if let Some(t) = tx.lock().unwrap().take() {
                    let _ = t.send(granted.as_bool());
                }
            });
            unsafe { store.requestAccessForEntityType_completionHandler(CNEntityType::Contacts, &block) };
        }
        rx.await.unwrap_or(false)
    }

    fn label(l: Option<Retained<NSString>>) -> String {
        // SAFETY : fonction de classe sur une chaîne valide.
        l.map(|l| unsafe { CNLabeledValue::<NSString>::localizedStringForLabel(&l) }.to_string()).unwrap_or_default()
    }

    pub fn find(name: &str) -> Result<Vec<Person>, String> {
        if !authorized() {
            return Err("accès aux contacts du Mac non accordé (Réglages Système > Confidentialité > Contacts)".into());
        }
        let q: String = name.chars().filter(|c| !c.is_control()).take(80).collect();
        if q.trim().is_empty() {
            return Err("nom vide".into());
        }
        // SAFETY : objets Contacts créés et lus sur ce fil uniquement ; clés : constantes du framework.
        unsafe {
            let store = CNContactStore::new();
            let pred = CNContact::predicateForContactsMatchingName(&NSString::from_str(q.trim()));
            let keys: Vec<&ProtocolObject<dyn CNKeyDescriptor>> = [CNContactGivenNameKey, CNContactFamilyNameKey, CNContactNicknameKey, CNContactOrganizationNameKey, CNContactPhoneNumbersKey, CNContactEmailAddressesKey]
                .into_iter()
                .map(ProtocolObject::from_ref)
                .collect();
            let keys = NSArray::from_slice(&keys);
            let list = store.unifiedContactsMatchingPredicate_keysToFetch_error(&pred, &keys).map_err(|e| e.localizedDescription().to_string())?;
            let mut out = Vec::new();
            for c in list.iter().take(MAX) {
                let full = format!("{} {}", c.givenName(), c.familyName()).trim().to_string();
                let nom = if !full.is_empty() { full } else if !c.nickname().is_empty() { c.nickname().to_string() } else { c.organizationName().to_string() };
                let telephones = c.phoneNumbers().iter().map(|v| (label(v.label()), v.value().stringValue().to_string())).collect();
                let emails = c.emailAddresses().iter().map(|v| v.value().to_string()).collect();
                out.push(Person { nom, telephones, emails });
            }
            Ok(out)
        }
    }
}

#[cfg(target_os = "macos")]
pub use imp::{authorized, find, request};

#[cfg(not(target_os = "macos"))]
pub fn authorized() -> bool {
    false
}
#[cfg(not(target_os = "macos"))]
pub async fn request() -> bool {
    false
}
#[cfg(not(target_os = "macos"))]
pub fn find(_: &str) -> Result<Vec<Person>, String> {
    Err("contacts : sur Mac seulement pour l'instant".into())
}
