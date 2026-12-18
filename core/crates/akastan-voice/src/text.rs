//! Texte et parole : normalisation, phrase secrète, mot « Alfred », français parlé, découpage en phrases.

use std::sync::LazyLock;

use regex::Regex;
use unicode_normalization::UnicodeNormalization;

/// Minuscules, sans accents ni ponctuation.
pub fn normalize(text: &str) -> String {
    let t: String = text.to_lowercase().nfkd().filter(|c| !unicode_normalization::char::is_combining_mark(*c)).collect();
    t.split(|c: char| !c.is_ascii_alphanumeric()).filter(|w| !w.is_empty()).collect::<Vec<_>>().join(" ")
}

fn ct_eq(a: &str, b: &str) -> bool {
    a.len() == b.len() && a.bytes().zip(b.bytes()).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

/// La phrase dite correspond-elle au secret ? Tolère accents, ponctuation, un mot mal entendu ; pas une autre phrase.
pub fn passphrase_matches(said: &str, secret: &str) -> bool {
    let (s, r) = (normalize(said), normalize(secret));
    if r.is_empty() {
        return false;
    }
    if ct_eq(&s, &r) || format!(" {s} ").contains(&format!(" {r} ")) {
        return true;
    }
    let words: Vec<&str> = s.split(' ').collect();
    let n = r.split(' ').count();
    for size in [n.saturating_sub(1).max(1), n, n + 1] {
        for i in 0..words.len().saturating_sub(size) + 1 {
            let window = words[i..(i + size).min(words.len())].join(" ");
            if strsim::normalized_levenshtein(&window, &r) >= 0.85 {
                return true;
            }
        }
    }
    false
}

/// Réponses réflexes au décroché : ni une tentative, ni une erreur.
const FILLERS: [&str; 12] = ["allo", "oui", "bonjour", "bonsoir", "hello", "ouais", "salut", "pardon", "quoi", "comment", "euh", "ok"];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Unlock {
    Ok,
    Bad,
    Locked,
    Ignore,
}

#[derive(Debug, Default)]
pub struct PassphraseCheck {
    pub tries: u8,
    pub unlocked: bool,
}

impl PassphraseCheck {
    pub const MAX_TRIES: u8 = 3;

    pub fn hear(&mut self, said: &str, secret: &str) -> Unlock {
        if passphrase_matches(said, secret) {
            self.unlocked = true;
            return Unlock::Ok;
        }
        let n = normalize(said);
        let words: Vec<&str> = n.split(' ').filter(|w| !w.is_empty()).collect();
        if words.is_empty() || (words.len() <= 2 && words.iter().all(|w| FILLERS.contains(w))) {
            return Unlock::Ignore;
        }
        self.tries += 1;
        if self.tries >= Self::MAX_TRIES { Unlock::Locked } else { Unlock::Bad }
    }
}

/// Graphies d'« Alfred » admises, après [`normalize`] (minuscules, sans accents ni ponctuation) : le mot entier
/// et quelques quasi-homophones que Parakeet produit vraiment. Jamais de distance d'édition : elle acceptait des
/// mots courants (« frais », « frère », « après »…) et réveillait Alfred en pleine conversation (16/12, 09:16–09:33).
const WAKE_WORDS: [&str; 3] = ["alfred", "alfrede", "elfrid"];
// « Al Frente » : Parakeet (multilingue) sur une voix hachée par l'annulation d'écho (17/12, 17:18:36) ; jamais
// dit en français courant
const WAKE_PAIRS: [(&str, &str); 5] = [("al", "fred"), ("all", "fred"), ("el", "fred"), ("hal", "fred"), ("al", "frente")];

/// `None` si « Alfred » n'a pas été dit ; sinon la suite de la phrase (éventuellement vide).
pub fn wake_request(transcript: &str) -> Option<String> {
    static SPLIT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\b(alfr[eéèê]de?|elfrid|(?:all?|el|hal)[\s-]+fr[eéèê]d|al[\s-]+frente)\b[\s,.!?…:-]*").unwrap());
    let n = normalize(transcript);
    let words: Vec<&str> = n.split(' ').filter(|w| !w.is_empty()).collect();
    let hit = words.iter().any(|w| WAKE_WORDS.contains(w)) || words.windows(2).any(|p| WAKE_PAIRS.contains(&(p[0], p[1])));
    if !hit {
        return None;
    }
    Some(match SPLIT.splitn(transcript, 2).nth(1) {
        Some(rest) => rest.trim().to_string(),
        None => String::new(),
    })
}

/// Mot bref qui fait taire Alfred pendant qu'il parle : « stop », « chut », « arrête », « tais-toi »…
pub fn is_stop(said: &str) -> bool {
    let n = normalize(said);
    let words: Vec<&str> = n.split(' ').filter(|w| !w.is_empty()).collect();
    if words.is_empty() || words.len() > 4 {
        return false;
    }
    const STOP: [&str; 12] = ["stop", "chut", "arrete", "arretez", "arrete toi", "tais toi", "taisez vous", "silence", "ca suffit", "pause", "attends", "attendez"];
    let joined = words.join(" ");
    STOP.iter().any(|s| joined == *s || joined.starts_with(&format!("{s} ")) || joined.ends_with(&format!(" {s}")) || words.contains(s))
}

/// « Je confirme » / « annulez » dits par Monsieur (phrase courte, sans autre demande).
pub fn decision(said: &str) -> Option<bool> {
    let n = normalize(said);
    let words = n.split(' ').count();
    if words > 6 {
        return None;
    }
    const YES: [&str; 5] = ["je confirme", "confirme", "c est confirme", "je valide", "oui je confirme"];
    const NO: [&str; 5] = ["annulez", "annule", "annuler", "j annule", "non annulez"];
    if YES.iter().any(|y| n == *y || n.starts_with(&format!("{y} ")) || n.ends_with(&format!(" {y}"))) {
        return Some(true);
    }
    if NO.iter().any(|y| n == *y || n.starts_with(&format!("{y} ")) || n.ends_with(&format!(" {y}"))) {
        return Some(false);
    }
    None
}

/// Accord ou refus dit simplement (« oui », « vas-y », « non », « laisse tomber ») : ne compte que juste après
/// qu'Alfred a proposé une action (vérifié par l'appelant), car ces mots servent aussi ailleurs.
pub fn soft_decision(said: &str) -> Option<bool> {
    let n = normalize(said);
    if n.split(' ').count() > 5 {
        return None;
    }
    const YES: [&str; 19] = [
        "oui", "oui vas y", "vas y", "allez y", "envoie", "envoie le", "envoie la", "envoyez", "d accord", "oui d accord", "c est bon",
        "parfait", "exactement", "fais le", "faites le", "oui envoie", "oui envoie le", "oui envoie la", "oui fais le",
    ];
    const NO: [&str; 12] = ["non", "non merci", "laisse tomber", "laissez tomber", "n envoie pas", "ne l envoie pas", "surtout pas", "non laisse tomber", "ignore", "ignorez", "non annule", "oublie"];
    let n = n.trim_end_matches(" merci").trim_end_matches(" alfred").trim_start_matches("alfred ").to_string();
    if YES.contains(&n.as_str()) {
        return Some(true);
    }
    if NO.contains(&n.as_str()) {
        return Some(false);
    }
    None
}

/// « Plus tard » : l'action en attente repasse au briefing (ni accord ni refus).
pub fn later(said: &str) -> bool {
    let n = normalize(said);
    if n.split(' ').count() > 6 {
        return false;
    }
    let n = n.trim_end_matches(" merci").trim_end_matches(" alfred").trim_start_matches("alfred ");
    const LATER: [&str; 8] = ["plus tard", "pas maintenant", "tout a l heure", "on verra plus tard", "remets ca a plus tard", "garde ca pour plus tard", "pas tout de suite", "on verra ca plus tard"];
    LATER.contains(&n) || n.ends_with(" plus tard") && n.split(' ').count() <= 4
}

// ------------------------------------------------------------------ nombres en lettres

const UNITS: [&str; 17] = ["zéro", "un", "deux", "trois", "quatre", "cinq", "six", "sept", "huit", "neuf", "dix", "onze", "douze", "treize", "quatorze", "quinze", "seize"];
const TENS: [&str; 7] = ["", "dix", "vingt", "trente", "quarante", "cinquante", "soixante"];

fn below_100(n: u64) -> String {
    match n {
        0..=16 => UNITS[n as usize].into(),
        17..=19 => format!("dix-{}", UNITS[(n - 10) as usize]),
        20..=69 => {
            let (t, u) = (n / 10, n % 10);
            match u {
                0 => TENS[t as usize].into(),
                1 => format!("{} et un", TENS[t as usize]),
                _ => format!("{}-{}", TENS[t as usize], UNITS[u as usize]),
            }
        }
        70..=79 => {
            if n == 71 { "soixante et onze".into() } else { format!("soixante-{}", below_100(n - 60)) }
        }
        80 => "quatre-vingts".into(),
        _ => format!("quatre-vingt-{}", below_100(n - 80)),
    }
}

fn below_1000(n: u64) -> String {
    let (h, r) = (n / 100, n % 100);
    let head = match h {
        0 => String::new(),
        1 => "cent".into(),
        _ => format!("{} cent{}", UNITS[h as usize], if r == 0 { "s" } else { "" }),
    };
    match (head.is_empty(), r) {
        (true, _) => below_100(r),
        (false, 0) => head,
        (false, _) => format!("{head} {}", below_100(r)),
    }
}

/// Nombre entier en lettres (orthographe traditionnelle).
pub fn number_fr(n: u64) -> String {
    if n < 1000 {
        return below_1000(n);
    }
    let mut parts = Vec::new();
    for (scale, one, many) in [(1_000_000_000, "un milliard", "milliards"), (1_000_000, "un million", "millions")] {
        if !(n / scale).is_multiple_of(1000) || n >= scale {
            let k = n / scale % 1000;
            if k == 1 {
                parts.push(one.to_string());
            } else if k > 1 {
                parts.push(format!("{} {many}", below_1000(k)));
            }
        }
    }
    let thousands = n / 1000 % 1000;
    if thousands == 1 {
        parts.push("mille".into());
    } else if thousands > 1 {
        parts.push(format!("{} mille", below_1000(thousands).trim_end_matches('s')));
    }
    let rest = n % 1000;
    if rest > 0 {
        parts.push(below_1000(rest));
    }
    parts.join(" ")
}

const MONTHS: [&str; 12] = ["janvier", "février", "mars", "avril", "mai", "juin", "juillet", "août", "septembre", "octobre", "novembre", "décembre"];

/// Texte → français parlé, juste avant la synthèse : le signe moins ne disparaît jamais (« -142 € » ne doit pas
/// devenir « cent quarante-deux euros »), dates et indications scéniques retirées.
pub fn to_spoken(text: &str) -> String {
    static STAGE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\*[^*\n]{1,40}\*|\[[^\]\n]{1,40}\]").unwrap());
    static AMOUNT: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?P<neg>[-−–]\s?)?(?P<int>\d{1,3}(?:[  .]\d{3})+|\d+)(?:,(?P<dec>\d{1,2}))?\s?(?:€|EUR\b|euros?\b)").unwrap());
    static DATE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\b(?P<d>[0-3]?\d)/(?P<m>[01]?\d)(?:/(?P<y>\d{2,4}))?\b").unwrap());
    static NEG: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(^|[^\w\d])[-−–](\d)").unwrap());
    // « 10 h », « 10h30 », « 10 h 30 » (pas « km/h ») ; « 5 min »
    static HOURS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(^|[^\w/])(?P<h>[0-2]?\d)\s?h(?:\s?(?P<m>[0-5]\d))?\b").unwrap());
    static MINUTES: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?P<n>\d+)\s?min\b\.?").unwrap());
    // apostrophes typographiques (que les modèles de langage emploient) : la voix les lit mal (« cesste »)
    let text = &text.replace(['’', '‘', 'ʼ'], "'");
    let t = STAGE.replace_all(text, "");
    let t = AMOUNT.replace_all(&t, |c: &regex::Captures| {
        let n: u64 = c["int"].chars().filter(char::is_ascii_digit).collect::<String>().parse().unwrap_or(0);
        let mut s = format!("{}{} {}", if c.name("neg").is_some() { "moins " } else { "" }, number_fr(n), if n <= 1 { "euro" } else { "euros" });
        if let Some(d) = c.name("dec") {
            let cents: u64 = format!("{:0<2}", d.as_str()).parse().unwrap_or(0);
            if cents > 0 {
                s.push(' ');
                s.push_str(&number_fr(cents));
            }
        }
        s
    });
    let t = DATE.replace_all(&t, |c: &regex::Captures| {
        let (d, m): (u32, usize) = (c["d"].parse().unwrap_or(0), c["m"].parse().unwrap_or(0));
        if !(1..=31).contains(&d) || !(1..=12).contains(&m) {
            return c[0].to_string();
        }
        let day = if d == 1 { "premier".to_string() } else { d.to_string() };
        match c.name("y") {
            Some(y) => format!("{day} {} {}", MONTHS[m - 1], y.as_str()),
            None => format!("{day} {}", MONTHS[m - 1]),
        }
    });
    let t = HOURS.replace_all(&t, |c: &regex::Captures| {
        let h: u32 = c["h"].parse().unwrap_or(0);
        if h > 24 {
            return c[0].to_string();
        }
        let hours = match h {
            0 => "minuit".to_string(),
            1 => "une heure".to_string(),
            _ => format!("{h} heures"),
        };
        let minutes = c.name("m").map(|m| m.as_str().trim_start_matches('0')).filter(|m| !m.is_empty()).map(|m| format!(" {m}")).unwrap_or_default();
        format!("{}{hours}{minutes}", &c[1])
    });
    let t = MINUTES.replace_all(&t, |c: &regex::Captures| {
        let n: u64 = c["n"].parse().unwrap_or(0);
        format!("{n} {}", if n <= 1 { "minute" } else { "minutes" })
    });
    let t = NEG.replace_all(&t, "${1}moins ${2}");
    t.replace("Akastan", "Akastane").replace("dashboard", "tableau de bord")
}

/// Découpe un flux de texte en phrases à dire dès qu'elles sont complètes.
#[derive(Default)]
pub struct Sentences {
    buf: String,
}

impl Sentences {
    /// Ajoute du texte ; renvoie les phrases terminées.
    pub fn push(&mut self, chunk: &str) -> Vec<String> {
        self.buf.push_str(chunk);
        let mut out = Vec::new();
        loop {
            let cut = self.buf.char_indices().find(|(i, c)| {
                matches!(c, '.' | '!' | '?' | '…' | ';' | ':')
                    && self.buf[i + c.len_utf8()..].starts_with(|n: char| n.is_whitespace())
                    // pas de coupure dans « 3.5 » ni après une abréviation courte
                    && !self.buf[..*i].ends_with(|p: char| p.is_ascii_digit())
            });
            match cut {
                Some((i, c)) if i + c.len_utf8() >= 12 => {
                    let s = self.buf[..i + c.len_utf8()].trim().to_string();
                    self.buf.drain(..i + c.len_utf8());
                    out.push(s);
                }
                _ => return out,
            }
        }
    }

    pub fn finish(&mut self) -> Option<String> {
        let s = std::mem::take(&mut self.buf).trim().to_string();
        (!s.is_empty()).then_some(s)
    }
}

#[cfg(test)]
mod spoken_tests {
    use super::to_spoken;

    #[test]
    fn hours_minutes_and_apostrophes() {
        assert_eq!(to_spoken("Rendez-vous à 10 h."), "Rendez-vous à 10 heures.");
        assert_eq!(to_spoken("Départ 10h30, arrivée 11 h 05"), "Départ 10 heures 30, arrivée 11 heures 5");
        assert_eq!(to_spoken("à 1 h du matin"), "à une heure du matin");
        assert_eq!(to_spoken("dans 5 min"), "dans 5 minutes");
        assert_eq!(to_spoken("vent à 30 km/h"), "vent à 30 km/h");
        assert_eq!(to_spoken("C’est prêt"), "C'est prêt");
    }
}

#[cfg(test)]
mod stop_tests {
    use super::is_stop;

    /// Seul « Alfred » (et ses rares graphies admises) réveille : jamais un mot courant, même proche à l'oreille.
    #[test]
    fn only_alfred_wakes() {
        use super::wake_request;
        assert_eq!(wake_request("Al Frente, la météo").as_deref(), Some("la météo"));
        for yes in ["Alfred", "alfred.", "ALFRED, la météo", "Alfrède", "alfrede", "Alfréd", "All Fred", "al fred", "El Fred", "Hal Fred", "Elfrid", "Pas maintenant, Alfred", "Al Frente.", "al frente, la météo"] {
            assert!(wake_request(yes).is_some(), "{yes}");
        }
        for no in [
            "En fait, le but, c'est que tu dois faire une demande", "après", "Ça marche ?", "C'est frais", "prêt", "un frère", "offert", "c'est vrai",
            "Fred, la météo", "elle fred", "à fred", "alfrè", "alfredo", "Wilfried", "Alfa Romeo", "bonjour à tous", "", "Maxime. Max", "Ben non.", "Spur des axes.", "frente", "en frente", "Elle fait... elle",
        ] {
            assert!(wake_request(no).is_none(), "{no}");
        }
    }

    #[test]
    fn short_stop_words() {
        for w in ["Stop.", "chut", "Arrête !", "tais-toi", "Alfred, stop", "attends"] {
            assert!(is_stop(w), "{w}");
        }
        for w in ["arrête de chercher les prix et donne-moi la météo", "quelle heure est-il", ""] {
            assert!(!is_stop(w), "{w}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn passphrase() {
        assert!(passphrase_matches("Les sanglots longs des violons", "les sanglots longs des violons"));
        assert!(passphrase_matches("euh, les sanglot longs des violons !", "Les sanglots longs des violons"));
        assert!(!passphrase_matches("bonjour Alfred", "Les sanglots longs des violons"));
        let mut c = PassphraseCheck::default();
        assert_eq!(c.hear("Allô ?", "secret phrase ici"), Unlock::Ignore);
        assert_eq!(c.hear("autre chose", "secret phrase ici"), Unlock::Bad);
    }

    #[test]
    fn wake() {
        assert_eq!(wake_request("Alfred, quel temps demain ?").as_deref(), Some("quel temps demain ?"));
        assert_eq!(wake_request("Alfréd").as_deref(), Some(""));
        assert_eq!(wake_request("Al fred, la météo").as_deref(), Some("la météo"));
        assert_eq!(wake_request("bonjour à tous"), None);
    }

    #[test]
    fn decisions() {
        assert_eq!(decision("Je confirme."), Some(true));
        assert_eq!(decision("Oui, je confirme"), Some(true));
        assert_eq!(decision("Annulez !"), Some(false));
        // transcriptions réelles de Whisper
        assert_eq!(decision("Alfred, annulé."), Some(false));
        assert_eq!(decision("Alfred, je confirme."), Some(true));
        assert_eq!(decision("je confirme que demain il pleut et que j'ai rendez-vous chez le dentiste"), None);
        assert_eq!(decision("quel temps fait-il"), None);
        assert_eq!(soft_decision("Vas-y."), Some(true));
        assert_eq!(soft_decision("D'accord"), Some(true));
        assert_eq!(soft_decision("Laisse tomber"), Some(false));
        assert!(later("Plus tard."));
        assert!(later("Pas maintenant, Alfred"));
        assert!(!later("rappelle-moi plus tard de faire les courses et d'appeler maman ce soir"));
        assert_eq!(soft_decision("pas maintenant"), None);
    }

    #[test]
    fn numbers() {
        assert_eq!(number_fr(71), "soixante et onze");
        assert_eq!(number_fr(80), "quatre-vingts");
        assert_eq!(number_fr(97), "quatre-vingt-dix-sept");
        assert_eq!(number_fr(200), "deux cents");
        assert_eq!(number_fr(1240), "mille deux cent quarante");
        assert_eq!(number_fr(2_000_000), "deux millions");
    }

    #[test]
    fn spoken() {
        assert_eq!(to_spoken("Solde : -142 € *pause*"), "Solde : moins cent quarante-deux euros ");
        assert_eq!(to_spoken("Le 1/12, 1 240,50 €."), "Le premier décembre, mille deux cent quarante euros cinquante.");
        assert_eq!(to_spoken("Il fera -3 degrés"), "Il fera moins 3 degrés");
    }

    #[test]
    fn sentences() {
        let mut s = Sentences::default();
        assert!(s.push("Bonjour Monsieur").is_empty());
        assert_eq!(s.push(". Il fait 3.5 degrés. Et").as_slice(), ["Bonjour Monsieur.", "Il fait 3.5 degrés."]);
        assert_eq!(s.finish().as_deref(), Some("Et"));
    }
}

#[cfg(test)]
mod soft_decision_tests {
    use super::soft_decision;

    #[test]
    fn simple_yes_and_no() {
        for y in ["Oui.", "Vas-y", "Oui, envoie-le", "D'accord", "Envoie !", "c'est bon"] {
            assert_eq!(soft_decision(y), Some(true), "{y}");
        }
        for n in ["Non.", "Laisse tomber", "Non merci"] {
            assert_eq!(soft_decision(n), Some(false), "{n}");
        }
        assert_eq!(soft_decision("Oui mais change le texte d'abord"), None, "une demande, pas un accord");
        assert_eq!(soft_decision("Envoie-lui plutôt un mail"), None);
    }
}
