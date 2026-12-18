//! Pliage du texte pour comparer et chercher : casse, accents et ligatures (« André » = « andre »), et termes
//! techniques que la ponctuation rendrait introuvables (`C++` → `cpp`, `C#` → `csharp`, `.NET` → `dotnet`).
//!
//! [`search_terms`] sert des deux côtés de la recherche plein texte : à l'indexation (colonne `search_text`) et
//! sur la requête, pour que les deux s'accordent toujours.

/// Minuscules, sans accents ni ligatures.
pub fn fold(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars().flat_map(char::to_lowercase) {
        match c {
            'à' | 'á' | 'â' | 'ã' | 'ä' | 'å' | 'ā' | 'ă' | 'ą' => out.push('a'),
            'ç' | 'ć' | 'č' => out.push('c'),
            'ď' => out.push('d'),
            'è' | 'é' | 'ê' | 'ë' | 'ē' | 'ė' | 'ę' | 'ě' => out.push('e'),
            'ì' | 'í' | 'î' | 'ï' | 'ī' | 'į' => out.push('i'),
            'ł' => out.push('l'),
            'ñ' | 'ń' | 'ň' => out.push('n'),
            'ò' | 'ó' | 'ô' | 'õ' | 'ö' | 'ø' | 'ō' | 'ő' => out.push('o'),
            'ŕ' | 'ř' => out.push('r'),
            'ś' | 'š' | 'ş' => out.push('s'),
            'ť' | 'ţ' => out.push('t'),
            'ù' | 'ú' | 'û' | 'ü' | 'ū' | 'ů' | 'ű' | 'ų' => out.push('u'),
            'ý' | 'ÿ' => out.push('y'),
            'ź' | 'ż' | 'ž' => out.push('z'),
            'œ' => out.push_str("oe"),
            'æ' => out.push_str("ae"),
            'ß' => out.push_str("ss"),
            c => out.push(c),
        }
    }
    out
}

/// `needle` apparaît-il dans `haystack`, sans tenir compte de la casse ni des accents ?
pub fn contains(haystack: &str, needle: &str) -> bool {
    fold(haystack).contains(&fold(needle))
}

/// Termes techniques réécrits en mots (forme pliée, en début de mot, et seulement s'ils finissent le mot).
const TERMS: [(&str, &str); 3] = [("c++", "cpp"), ("c#", "csharp"), (".net", "dotnet")];

/// Texte prêt pour l'index plein texte (et pour la requête) : plié, termes techniques réécrits. Un `+` ailleurs
/// (`+33 6…`) ou un nom de domaine (`exemple.net`) ne sont jamais touchés.
pub fn search_terms(s: &str) -> String {
    let f = fold(s);
    let mut out = String::with_capacity(f.len() + 8);
    let mut prev: Option<char> = None;
    let mut rest = f.as_str();
    'scan: while let Some(c) = rest.chars().next() {
        if prev.is_none_or(|p| !p.is_alphanumeric()) {
            for (term, word) in TERMS {
                if let Some(after) = rest.strip_prefix(term)
                    && after.chars().next().is_none_or(|n| !(n.is_alphanumeric() || n == '+' || n == '#'))
                {
                    out.push(' ');
                    out.push_str(word);
                    rest = after;
                    prev = Some('x');
                    continue 'scan;
                }
            }
        }
        out.push(c);
        prev = Some(c);
        rest = &rest[c.len_utf8()..];
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accents_case_and_ligatures() {
        assert_eq!(fold("André Œuvre ÇA Straße"), "andre oeuvre ca strasse");
        assert!(contains("Dîner chez André", "andre"));
        assert!(contains("Diner chez Andre", "André"));
    }

    #[test]
    fn technical_terms_become_words() {
        assert_eq!(search_terms("J'apprends le C++ et le C#, puis .NET."), "j'apprends le  cpp et le  csharp, puis  dotnet.");
        assert_eq!(search_terms("(C++)"), "( cpp)");
        // jamais au milieu d'un mot, d'un numéro ou d'un domaine
        assert_eq!(search_terms("abc++ +33 6 12 exemple.net c+++"), "abc++ +33 6 12 exemple.net c+++");
    }
}
