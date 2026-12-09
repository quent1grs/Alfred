//! Pseudonymisation locale et réversible avant tout envoi vers un modèle cloud.
//!
//! 1. Expressions régulières (IBAN, cartes, courriels, URL à jeton, téléphones) : déterministe, toujours actif.
//! 2. Reconnaissance d'entités optionnelle par le modèle LOCAL (personnes, organisations, adresses).
//!
//! Les jetons `[PERSON_1]`, `[IBAN_1]`… sont restaurés dans la réponse du cloud.

use std::collections::HashMap;
use std::sync::LazyLock;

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

    pub fn mapping(&self) -> &Mapping {
        &self.mapping
    }

    pub fn into_mapping(self) -> Mapping {
        self.mapping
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
