//! Pseudonymisation locale et réversible avant tout envoi vers un modèle cloud.
//!
//! 1. Expressions régulières (IBAN, cartes, courriels, URL à jeton, téléphones) : déterministe, toujours actif.
//! 2. Noms connus ([`NameBook`] : personnes relevées, prénom et adresse du profil), trouvés sans tenir compte de la
//!    casse ni des accents, mot entier : instantané, aucun modèle (le modèle local expirait à chaque réveil).
//! 3. Reconnaissance d'entités optionnelle par le modèle LOCAL (personnes, organisations, adresses), hors du chemin
//!    de la voix.
//!
//! Les jetons `[PERSON_1]`, `[IBAN_1]`… sont restaurés dans la réponse du cloud.

use std::collections::HashMap;
use std::sync::{Arc, LazyLock, RwLock};

use regex::Regex;

static PATTERNS: LazyLock<Vec<(&'static str, Regex)>> = LazyLock::new(|| {
    vec![
        ("IBAN", Regex::new(r"\b[A-Z]{2}\d{2}(?:\s?[A-Z0-9]{4}){2,7}(?:\s?[A-Z0-9]{1,4})?\b").unwrap()),
        ("CARD", Regex::new(r"\b(?:\d[ -]?){13,19}\b").unwrap()),
        ("EMAIL", Regex::new(r"\b[\w.+-]+@[\w-]+\.[\w.-]+\b").unwrap()),
        ("URL", Regex::new(r"(?i)https?://\S+[?&](?:token|key|sig|code|secret|auth|api_key|access_token|jwt|password)=\S+").unwrap()),
        ("PHONE", Regex::new(r"(?:\+\d{1,3}[\s.]?|\b0)[1-9](?:[\s.-]?\d{2}){4}\b").unwrap()),
    ]
});

/// Correspondance jeton → valeur d'origine.
pub type Mapping = HashMap<String, String>;

#[derive(Default)]
pub struct Tokenizer {
    mapping: Mapping,
    reverse: HashMap<String, String>,
    counters: HashMap<String, usize>,
}

impl Tokenizer {
    /// Même valeur = même jeton partout dans la requête.
    pub fn token_for(&mut self, value: &str, kind: &str) -> String {
        if let Some(t) = self.reverse.get(value) {
            return t.clone();
        }
        let n = self.counters.entry(kind.to_string()).or_insert(0);
        *n += 1;
        let tok = format!("[{kind}_{n}]");
        self.reverse.insert(value.to_string(), tok.clone());
        self.mapping.insert(tok.clone(), value.to_string());
        tok
    }

    /// Passe déterministe (expressions régulières).
    pub fn regex_pass(&mut self, text: &str) -> String {
        let mut out = text.to_string();
        for (kind, pat) in PATTERNS.iter() {
            out = pat
                .replace_all(&out, |c: &regex::Captures| {
                    // une suite de chiffres n'est une carte que si la clé de Luhn est juste (pas un horodatage ni un id)
                    if *kind == "CARD" && !luhn(&c[0]) { c[0].to_string() } else { self.token_for(&c[0], kind) }
                })
                .into_owned();
        }
        out
    }

    /// Remplace des entités trouvées par la NER locale (les plus longues d'abord : « Jean Dupont » avant « Jean »).
    pub fn entity_pass(&mut self, texts: Vec<String>, mut entities: Vec<(String, String)>) -> Vec<String> {
        entities.sort();
        entities.dedup();
        entities.sort_by_key(|(v, _)| std::cmp::Reverse(v.chars().count()));
        let mut out = texts;
        for (value, kind) in entities {
            if value.chars().count() < 3 || value.starts_with('[') {
                continue;
            }
            let kind: String = kind.to_uppercase().chars().take(12).collect();
            let tok = self.token_for(&value, &kind);
            let Ok(re) = Regex::new(&format!(r"\b{}\b", regex::escape(&value))) else { continue };
            out = out.into_iter().map(|t| re.replace_all(&t, regex::NoExpand(&tok)).into_owned()).collect();
        }
        out
    }

    /// Remplace les noms connus du carnet (mot entier, casse et accents ignorés, les plus longs d'abord). Le jeton
    /// garde la forme écrite dans le texte, restaurée telle quelle.
    pub fn names_pass(&mut self, text: &str, index: &NameIndex) -> String {
        if index.by_first.is_empty() {
            return text.to_string();
        }
        let words = words(text);
        let mut out = String::with_capacity(text.len());
        let (mut last, mut i) = (0, 0);
        'scan: while i < words.len() {
            if let Some(cands) = index.by_first.get(&words[i].0) {
                for (seq, kind) in cands {
                    if seq.len() <= words.len() - i && seq.iter().zip(&words[i..]).all(|(a, b)| *a == b.0) {
                        let (start, end) = (words[i].1, words[i + seq.len() - 1].2);
                        out.push_str(&text[last..start]);
                        out.push_str(&self.token_for(&text[start..end], kind));
                        last = end;
                        i += seq.len();
                        continue 'scan;
                    }
                }
            }
            i += 1;
        }
        out.push_str(&text[last..]);
        out
    }

    pub fn mapping(&self) -> &Mapping {
        &self.mapping
    }

    pub fn into_mapping(self) -> Mapping {
        self.mapping
    }
}

/// Mots du texte (suites de lettres et de chiffres) : forme pliée, début et fin dans le texte d'origine.
fn words(text: &str) -> Vec<(String, usize, usize)> {
    let mut out = Vec::new();
    let mut start: Option<usize> = None;
    for (i, c) in text.char_indices().chain(std::iter::once((text.len(), ' '))) {
        match (c.is_alphanumeric(), start) {
            (true, None) => start = Some(i),
            (false, Some(s)) => {
                out.push((crate::fold::fold(&text[s..i]), s, i));
                start = None;
            }
            _ => {}
        }
    }
    out
}

/// Noms prêts à chercher : indexés par leur premier mot plié, les plus longs d'abord.
#[derive(Default)]
pub struct NameIndex {
    by_first: HashMap<String, Vec<(Vec<String>, String)>>,
}

impl NameIndex {
    fn build(entries: impl IntoIterator<Item = (String, String)>) -> Self {
        let mut by_first: HashMap<String, Vec<(Vec<String>, String)>> = HashMap::new();
        for (name, kind) in entries {
            let seq: Vec<String> = words(&name).into_iter().map(|w| w.0).collect();
            // un mot seul de moins de 3 lettres (« Al », « de ») masquerait n'importe quoi
            if seq.is_empty() || (seq.len() == 1 && seq[0].chars().count() < 3) {
                continue;
            }
            let list = by_first.entry(seq[0].clone()).or_default();
            if !list.iter().any(|(s, _)| *s == seq) {
                list.push((seq, kind));
            }
        }
        for list in by_first.values_mut() {
            list.sort_by_key(|(s, _)| std::cmp::Reverse(s.len()));
        }
        Self { by_first }
    }

    pub fn len(&self) -> usize {
        self.by_first.values().map(Vec::len).sum()
    }

    pub fn is_empty(&self) -> bool {
        self.by_first.is_empty()
    }
}

/// Carnet des noms à masquer avant le cloud, en mémoire : personnes relevées (`people`) et entrées du profil
/// (prénom, adresse). Rechargé au relevé des personnes, purgé aussitôt par « oublie tout sur X ».
#[derive(Default)]
pub struct NameBook {
    people: RwLock<Vec<String>>,
    profile: RwLock<Vec<(String, String)>>,
    index: RwLock<Arc<NameIndex>>,
}

impl NameBook {
    /// Noms des personnes relevées : le nom complet et chacun de ses mots d'au moins 3 lettres (« Dupont » seul).
    pub fn set_people(&self, names: impl IntoIterator<Item = String>) {
        *self.people.write().unwrap_or_else(|e| e.into_inner()) = names.into_iter().filter(|n| !n.trim().is_empty() && !n.contains('@')).collect();
        self.rebuild();
    }

    /// Entrées du profil (valeur, genre : `PERSON`, `ADDRESS`).
    pub fn set_profile(&self, entries: Vec<(String, String)>) {
        let entries: Vec<(String, String)> = entries.into_iter().filter(|(v, _)| !v.trim().is_empty()).collect();
        let mut p = self.profile.write().unwrap_or_else(|e| e.into_inner());
        if *p == entries {
            return;
        }
        *p = entries;
        drop(p);
        self.rebuild();
    }

    /// « Oublie tout sur X » : les noms qui le contiennent (casse et accents ignorés) quittent la mémoire.
    pub fn forget(&self, who: &str) {
        let w = crate::fold::fold(who);
        if w.trim().is_empty() {
            return;
        }
        self.people.write().unwrap_or_else(|e| e.into_inner()).retain(|n| !crate::fold::fold(n).contains(&w));
        self.profile.write().unwrap_or_else(|e| e.into_inner()).retain(|(v, _)| !crate::fold::fold(v).contains(&w));
        self.rebuild();
    }

    pub fn index(&self) -> Arc<NameIndex> {
        self.index.read().unwrap_or_else(|e| e.into_inner()).clone()
    }

    fn rebuild(&self) {
        let people = self.people.read().unwrap_or_else(|e| e.into_inner()).clone();
        let profile = self.profile.read().unwrap_or_else(|e| e.into_inner()).clone();
        let mut entries: Vec<(String, String)> = Vec::new();
        for n in people {
            entries.extend(words(&n).into_iter().map(|w| (n[w.1..w.2].to_string(), "PERSON".to_string())).filter(|(w, _)| w.chars().count() >= 3 && !w.chars().all(|c| c.is_numeric())));
            entries.push((n, "PERSON".into()));
        }
        entries.extend(profile);
        *self.index.write().unwrap_or_else(|e| e.into_inner()) = Arc::new(NameIndex::build(entries));
    }
}

pub fn restore(text: &str, mapping: &Mapping) -> String {
    let mut out = text.to_string();
    for (tok, value) in mapping {
        out = out.replace(tok.as_str(), value);
    }
    out
}

/// Le texte contient-il un IBAN ou un numéro de carte réel (clé de Luhn juste) ?
pub fn has_bank_number(text: &str) -> bool {
    PATTERNS.iter().any(|(kind, pat)| match *kind {
        "IBAN" => pat.is_match(text),
        "CARD" => pat.find_iter(text).any(|m| luhn(m.as_str())),
        _ => false,
    })
}

/// Clé de Luhn (numéros de carte) ; espaces et tirets ignorés.
fn luhn(s: &str) -> bool {
    let digits: Vec<u32> = s.chars().filter_map(|c| c.to_digit(10)).collect();
    if digits.len() < 13 {
        return false;
    }
    let sum: u32 = digits.iter().rev().enumerate().map(|(i, &d)| if i % 2 == 1 { let x = d * 2; if x > 9 { x - 9 } else { x } } else { d }).sum();
    sum.is_multiple_of(10)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cards_need_a_valid_luhn_key() {
        assert!(luhn("4111 1111 1111 1111"));
        assert!(!luhn("1733673600000")); // horodatage Unix en millisecondes
        let mut a = Tokenizer::default();
        let out = a.regex_pass("carte 4111-1111-1111-1111, envoyé à 1733673600000");
        assert!(out.contains("[CARD_1]") && out.contains("1733673600000"));
        assert!(a.regex_pass("https://x.fr/cb?access_token=abc").contains("[URL_"));
    }

    #[test]
    fn regex_tokens_are_consistent_and_reversible() {
        let mut t = Tokenizer::default();
        let a = t.regex_pass("Écris à jean@exemple.fr, IBAN FR76 3000 6000 0112 3456 7890 189, tél 06 12 34 56 78");
        let b = t.regex_pass("Rappel : jean@exemple.fr");
        assert!(!a.contains("jean@exemple.fr") && !a.contains("FR76") && !a.contains("06 12"));
        assert!(a.contains("[EMAIL_1]") && b.contains("[EMAIL_1]"));
        let mapping = t.into_mapping();
        assert_eq!(restore("Réponds à [EMAIL_1]", &mapping), "Réponds à jean@exemple.fr");
    }

    /// Noms connus : mot entier, casse et accents ignorés, nom complet avant le nom seul, forme écrite restaurée.
    #[test]
    fn known_names_are_masked_without_a_model() {
        let book = NameBook::default();
        book.set_people(["André Dupont".to_string(), "Zoé O'Connor".to_string()]);
        book.set_profile(vec![("81 route de Vienne".into(), "ADDRESS".into())]);
        let mut t = Tokenizer::default();
        let text = "andre dupont a vu Dupont, puis ZOE O'CONNOR au 81 Route de Vienne ; dupontel n'est pas lui.";
        let out = t.names_pass(text, &book.index());
        assert_eq!(out, "[PERSON_1] a vu [PERSON_2], puis [PERSON_3] au [ADDRESS_1] ; dupontel n'est pas lui.");
        assert_eq!(restore(&out, t.mapping()), text);
        // oublié : plus masqué, plus en mémoire
        book.forget("Andre");
        let out = Tokenizer::default().names_pass("André Dupont", &book.index());
        assert_eq!(out, "André Dupont");
    }

    #[test]
    fn longest_entity_first() {
        let mut t = Tokenizer::default();
        let out = t.entity_pass(
            vec!["Jean Dupont et Jean".into()],
            vec![("Jean".into(), "PERSON".into()), ("Jean Dupont".into(), "PERSON".into())],
        );
        assert_eq!(out[0], "[PERSON_1] et [PERSON_2]");
    }
}
