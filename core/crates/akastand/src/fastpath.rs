//! Aiguillage : les demandes simples et sans ambiguïté sont traitées tout de suite, sans le cerveau (aucune attente,
//! aucun tour d'abonnement) : l'heure, la date, un minuteur. Tout le reste va au cerveau, comme avant : une phrase
//! longue ou inhabituelle n'est jamais devinée ici.

use chrono::{DateTime, Datelike, Timelike, Utc};
use chrono_tz::Tz;

#[derive(Debug, Clone, PartialEq)]
pub enum Fast {
    Say(String),
    /// Minuteur de `minutes` (dit, puis sonne comme une alarme).
    Timer { minutes: u32, said: String },
    /// Monsieur prend congé : « Bien, Monsieur. » et la conversation se ferme, sans le cerveau.
    Farewell(String),
}

/// Prises de congé explicites (après `core` : sans « Alfred », « merci », ponctuation). Un simple « merci » en
/// passant n'en est pas une.
const FAREWELLS: [&str; 22] = [
    "disposer",
    "au revoir", "ce sera tout", "ça sera tout", "ca sera tout", "c est tout", "c est tout pour", "c est tout pour l instant",
    "ce sera tout pour l instant", "bonne nuit", "bonne soirée", "bonne soiree", "à plus tard", "a plus tard", "à plus", "a plus", "à demain",
    "a demain", "tu peux disposer", "vous pouvez disposer", "à tout à l heure", "a tout a l heure",
];

const JOURS: [&str; 7] = ["lundi", "mardi", "mercredi", "jeudi", "vendredi", "samedi", "dimanche"];
const MOIS: [&str; 12] = ["janvier", "février", "mars", "avril", "mai", "juin", "juillet", "août", "septembre", "octobre", "novembre", "décembre"];

/// Phrase réduite à l'essentiel : minuscules, sans « Alfred », politesse ni ponctuation.
fn core(text: &str) -> String {
    let mut t = format!(" {} ", text.to_lowercase().replace(['’', '\''], " ").replace(|c: char| c.is_ascii_punctuation() && c != ':', " "));
    for p in [" alfred ", " s il te plaît ", " s il te plait ", " s il vous plaît ", " s il vous plait ", " dis moi ", " dites moi ", " est ce que ", " tu peux ", " pouvez vous ", " vous pouvez ", " me ", " moi ", " merci "] {
        t = t.replace(p, " ");
    }
    t.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn number(w: &str) -> Option<u32> {
    if let Ok(n) = w.parse::<u32>() {
        return Some(n);
    }
    Some(match w {
        "un" | "une" => 1,
        "deux" => 2,
        "trois" => 3,
        "quatre" => 4,
        "cinq" => 5,
        "six" => 6,
        "sept" => 7,
        "huit" => 8,
        "neuf" => 9,
        "dix" => 10,
        "onze" => 11,
        "douze" => 12,
        "quinze" => 15,
        "vingt" => 20,
        "trente" => 30,
        "quarante" => 40,
        "quarante-cinq" => 45,
        "cinquante" => 50,
        "soixante" => 60,
        _ => return None,
    })
}

fn timer(t: &str) -> Option<u32> {
    if !t.contains("minuteur") && !t.contains("chrono") {
        return None;
    }
    let words: Vec<&str> = t.split_whitespace().collect();
    for (i, w) in words.iter().enumerate() {
        let unit = words.get(i + 1).copied().unwrap_or("");
        if let Some(n) = number(w) {
            if matches!(unit, "minute" | "minutes" | "min" | "mn") {
                return Some(n);
            }
            if unit.starts_with("heure") || unit == "h" {
                return Some(n * 60);
            }
            if unit.starts_with("seconde") || unit == "s" {
                return Some(1); // moins d'une minute : une minute
            }
        }
    }
    None
}

/// « Montre-moi la météo », « affiche-moi l'agenda », « mets-moi le trajet à l'écran » : Monsieur veut seulement
/// voir. Une fois l'affichage fait, la voix d'Alfred se tait (il voit l'écran). « Montre-moi… et dis-moi… » parle.
pub fn display_only(text: &str) -> bool {
    let t = text.trim().to_lowercase().replace(['’', '\''], " ").replace('-', " ");
    let t = t.trim_start_matches(|c: char| !c.is_alphanumeric());
    let t = t.strip_prefix("alfred").map(|r| r.trim_start_matches(|c: char| !c.is_alphanumeric())).unwrap_or(t);
    let verb = ["montre moi", "montrez moi", "affiche moi", "affichez moi", "affiche ", "montre ", "mets moi", "mettez moi"].iter().any(|v| t.starts_with(v));
    let talk = ["dis moi", "dites moi", "explique", "lis moi", "lisez", "raconte", "résume", "?"].iter().any(|w| t.contains(w));
    let mets = !(t.starts_with("mets") || t.starts_with("mettez")) || t.contains("écran");
    verb && !talk && mets
}

pub fn answer(text: &str, now: DateTime<Utc>, tz: Tz) -> Option<Fast> {
    let t = core(text);
    if t.split_whitespace().count() > 9 {
        return None; // phrase longue : le cerveau comprend mieux
    }
    if FAREWELLS.contains(&t.as_str()) || t.strip_prefix("au revoir ").is_some_and(|r| r.split_whitespace().count() <= 1) {
        return Some(Fast::Farewell("Bien, Monsieur.".into()));
    }
    let l = now.with_timezone(&tz);
    if let Some(m) = timer(&t)
        && (1..=600).contains(&m)
    {
        let label = if m % 60 == 0 { format!("{} heure{}", m / 60, if m >= 120 { "s" } else { "" }) } else { format!("{m} minute{}", if m > 1 { "s" } else { "" }) };
        return Some(Fast::Timer { minutes: m, said: format!("Minuteur de {label}, c'est parti.") });
    }
    let asks_time = ["quelle heure est il", "quelle heure il est", "il est quelle heure", "quelle heure"].iter().any(|p| t == *p);
    if asks_time {
        return Some(Fast::Say(format!("Il est {} h {:02}.", l.hour(), l.minute())));
    }
    let asks_date = ["quel jour sommes nous", "quel jour on est", "on est quel jour", "quel jour est on", "quelle est la date", "quelle date sommes nous", "on est le combien", "quel jour", "la date"].iter().any(|p| t == *p);
    if asks_date {
        return Some(Fast::Say(format!("Nous sommes {} {} {}.", JOURS[l.weekday().num_days_from_monday() as usize], if l.day() == 1 { "1er".to_string() } else { l.day().to_string() }, MOIS[l.month0() as usize])));
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    #[test]
    fn simple_requests_only() {
        let paris = chrono_tz::Europe::Paris;
        let now = Utc.with_ymd_and_hms(2026, 11, 28, 13, 5, 0).unwrap(); // 14 h 05
        assert_eq!(answer("Alfred, quelle heure est-il ?", now, paris), Some(Fast::Say("Il est 14 h 05.".into())));
        assert_eq!(answer("On est quel jour ?", now, paris), Some(Fast::Say("Nous sommes samedi 28 novembre.".into())));
        assert_eq!(answer("Mets un minuteur de 10 minutes s'il te plaît", now, paris), Some(Fast::Timer { minutes: 10, said: "Minuteur de 10 minutes, c'est parti.".into() }));
        assert_eq!(answer("minuteur deux heures", now, paris), Some(Fast::Timer { minutes: 120, said: "Minuteur de 2 heures, c'est parti.".into() }));
        assert!(matches!(answer("lance un chrono de trois minutes", now, paris), Some(Fast::Timer { minutes: 3, .. })));
        for bye in ["Merci Alfred, ce sera tout.", "Au revoir Alfred", "Bonne nuit !", "Merci, c'est tout pour l'instant", "Tu peux disposer"] {
            assert_eq!(answer(bye, now, paris), Some(Fast::Farewell("Bien, Monsieur.".into())), "{bye}");
        }
        assert_eq!(answer("Merci Alfred", now, paris), None, "un merci en passant ne ferme pas la conversation");
        assert_eq!(answer("C'est tout ce que tu as trouvé ?", now, paris), None);
        // le reste va au cerveau
        assert_eq!(answer("À quelle heure part le train pour Paris ?", now, paris), None);
        assert_eq!(answer("Quelle heure est-il à New York ?", now, paris), None);
        assert_eq!(answer("Mets un minuteur", now, paris), None);
        assert_eq!(answer("Raconte-moi la journée de demain et quelle heure je me lève", now, paris), None);
    }

    #[test]
    fn display_only_requests() {
        assert!(super::display_only("Montre-moi la météo de demain."));
        assert!(super::display_only("Alfred, affiche-moi l'agenda de la semaine"));
        assert!(super::display_only("mets-moi le trajet à l'écran"));
        assert!(!super::display_only("Montre-moi la météo et dis-moi s'il faut un parapluie"));
        assert!(!super::display_only("Quel temps fera-t-il demain ?"));
        assert!(!super::display_only("Mets-moi un rappel demain à 9 h"));
    }
}
