//! Mémoire de travail d'Alfred, organisée par lui-même (à la manière de Letta, ex-MemGPT) : quelques **blocs**
//! courts toujours sous ses yeux (Monsieur, ses proches, ses projets, ses préférences, ses habitudes, la façon de
//! le servir), qu'il réécrit au fil des conversations et que le modèle local réorganise chaque nuit à partir des
//! notes datées. Les notes restent les **archives** (faits datés, à la manière de Zep), consultables par
//! `memoire.chercher` avec les résumés des conversations.
//!
//! Même garde que les notes : après du contenu externe, réécrire un bloc demande l'accord de Monsieur.

use rusqlite::params;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::actions::ActionSpec;
use crate::error::{Error, Result};
use crate::store::{Db, now_ms};

/// Longueur maximale d'un bloc.
pub const MAX_BLOCK: usize = 700;

/// Les blocs : (nom, titre, ce qu'il contient).
pub const BLOCKS: [(&str, &str, &str); 6] = [
    ("monsieur", "Monsieur", "qui il est : situation, métier, santé, valeurs, ce qui compte pour lui"),
    ("proches", "Ses proches", "famille, amis, collègues : prénoms, liens, dates importantes"),
    ("projets", "Ses projets", "en cours, objectifs, échéances, décisions prises"),
    ("preferences", "Ses préférences", "goûts, ce qu'il aime ou déteste, manières de faire"),
    ("habitudes", "Ses habitudes", "horaires, routines, lieux fréquentés, trajets"),
    ("service", "Le service", "comment Monsieur veut être servi : ton, sujets à éviter, consignes données à Alfred"),
];

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Block {
    pub name: String,
    pub title: String,
    pub content: String,
    pub updated_at: i64,
}

#[derive(Clone)]
pub struct Blocks {
    db: Db,
}

fn title(name: &str) -> Option<&'static str> {
    BLOCKS.iter().find(|b| b.0 == name).map(|b| b.1)
}

fn clean(content: &str) -> Result<String> {
    let t: String = content.lines().map(str::trim).filter(|l| !l.is_empty()).collect::<Vec<_>>().join("\n");
    if t.chars().count() > MAX_BLOCK {
        return Err(Error::InvalidParams(format!("bloc trop long (au plus {MAX_BLOCK} caractères) : condense-le")));
    }
    let lower = t.to_lowercase();
    if ["mot de passe", "password", "code pin", "code secret", "iban", "numéro de carte"].iter().any(|s| lower.contains(s)) || crate::anonymizer::has_bank_number(&t) {
        return Err(Error::InvalidParams("jamais de secret dans la mémoire".into()));
    }
    Ok(t)
}

impl Blocks {
    pub async fn new(db: Db) -> Result<Self> {
        db.call(|c| {
            c.execute_batch("CREATE TABLE IF NOT EXISTS memory_blocks (name TEXT PRIMARY KEY, content TEXT NOT NULL, updated_at INTEGER NOT NULL)")?;
            Ok(())
        })
        .await?;
        Ok(Self { db })
    }

    pub async fn list(&self) -> Result<Vec<Block>> {
        let rows: Vec<(String, String, i64)> = self
            .db
            .call(|c| {
                let mut st = c.prepare("SELECT name, content, updated_at FROM memory_blocks")?;
                let v = st.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?.collect::<std::result::Result<Vec<_>, _>>()?;
                Ok(v)
            })
            .await?;
        // dans l'ordre des blocs, les vides compris (pour que le cerveau sache où ranger)
        Ok(BLOCKS
            .iter()
            .map(|(name, title, _)| {
                let r = rows.iter().find(|r| r.0 == *name);
                Block { name: name.to_string(), title: title.to_string(), content: r.map(|r| r.1.clone()).unwrap_or_default(), updated_at: r.map(|r| r.2).unwrap_or(0) }
            })
            .collect())
    }

    /// Réécrit un bloc entier (vide = effacé).
    pub async fn set(&self, name: &str, content: &str) -> Result<()> {
        if title(name).is_none() {
            return Err(Error::InvalidParams(format!("bloc inconnu : {name} (blocs : {})", BLOCKS.iter().map(|b| b.0).collect::<Vec<_>>().join(", "))));
        }
        let t = clean(content)?;
        let n = name.to_string();
        self.db
            .call(move |c| {
                if t.is_empty() {
                    c.execute("DELETE FROM memory_blocks WHERE name = ?1", params![n])?;
                } else {
                    c.execute("INSERT INTO memory_blocks (name, content, updated_at) VALUES (?1,?2,?3) ON CONFLICT(name) DO UPDATE SET content = ?2, updated_at = ?3", params![n, t, now_ms()])?;
                }
                Ok(())
            })
            .await
    }

    pub async fn clear(&self) -> Result<usize> {
        self.db.call(|c| Ok(c.execute("DELETE FROM memory_blocks", [])?)).await
    }

    /// La mémoire de travail pour le cerveau.
    pub async fn prompt(&self) -> String {
        let list = self.list().await.unwrap_or_default();
        list.iter()
            .map(|b| {
                let what = BLOCKS.iter().find(|x| x.0 == b.name).map(|x| x.2).unwrap_or_default();
                format!("[{}] {} ({what}) :\n{}", b.name, b.title, if b.content.is_empty() { "(vide)" } else { &b.content })
            })
            .collect::<Vec<_>>()
            .join("\n\n")
    }

    /// Action `memoire.bloc` : Alfred range lui-même sa mémoire de travail.
    pub fn actions(&self) -> Vec<ActionSpec> {
        let a = self.clone();
        vec![
            ActionSpec::new(
                "memoire.bloc",
                "Réécrire un bloc de ta mémoire de travail (toujours sous tes yeux) quand tu apprends quelque chose de structurant sur Monsieur : le bloc ENTIER, condensé, à jour (700 caractères au plus), en gardant ce qui reste vrai. Les faits datés ou ponctuels vont plutôt en notes (memoire__noter).",
                json!({"type": "object", "required": ["bloc", "contenu"], "properties": {
                    "bloc": {"type": "string", "enum": BLOCKS.iter().map(|b| b.0).collect::<Vec<_>>()},
                    "contenu": {"type": "string", "maxLength": MAX_BLOCK}
                }}),
                move |p: Value| {
                    let a = a.clone();
                    async move {
                        a.set(p["bloc"].as_str().unwrap_or_default(), p["contenu"].as_str().unwrap_or_default()).await?;
                        Ok(json!({"ok": true}))
                    }
                },
            )
            .autonomous()
            .summary(|p| format!("Mettre à jour « {} » dans la mémoire d'Alfred", title(p["bloc"].as_str().unwrap_or_default()).unwrap_or("?"))),
        ]
    }
}

/// Mots vides du français, ignorés dans une requête (les sigles de deux lettres, eux, comptent : IA, M5, RH).
const STOPWORDS: [&str; 27] = ["le", "la", "de", "du", "un", "en", "et", "ou", "au", "je", "tu", "il", "on", "ne", "ni", "si", "se", "me", "te", "ce", "ma", "ta", "sa", "es", "as", "ai", "va"];

/// Requête FTS5 sûre tirée des mots de Monsieur, pliés comme l'index ([`crate::fold::search_terms`] : `C++` →
/// `cpp`) : seuls les mots (lettres et chiffres, 2 caractères au moins, hors mots vides) sont gardés, chacun entre
/// guillemets, cherché en préfixe à partir de 3 caractères (`"mot"*`), tel quel en dessous (`IA` ne ramène pas
/// « iambe »), reliés par OR. La ponctuation (guillemets, apostrophes, opérateurs) ne peut donc jamais former une
/// syntaxe FTS5 invalide. `None` : aucun mot utilisable.
fn fts_query(query: &str) -> Option<String> {
    let folded = crate::fold::search_terms(query);
    let mut words: Vec<String> = Vec::new();
    for w in folded.split(|c: char| !c.is_alphanumeric()).filter(|w| w.chars().count() >= 2 && !STOPWORDS.contains(w)) {
        let term = if w.chars().count() >= 3 { format!("\"{}\"*", w.replace('"', "\"\"")) } else { format!("\"{}\"", w.replace('"', "\"\"")) };
        if !words.contains(&term) {
            words.push(term);
        }
        if words.len() == 8 {
            break;
        }
    }
    (!words.is_empty()).then(|| words.join(" OR "))
}

/// Pertinence BM25 (plus grand = mieux), légèrement relevée pour un souvenir récent : +25 % le jour même,
/// moitié moins après un mois.
fn score(bm25: f64, at: i64, now: i64) -> f64 {
    let days = (now - at).max(0) as f64 / 86_400_000.0;
    -bm25 * (1.0 + 0.25 / (1.0 + days / 30.0))
}

/// Un résultat de recherche : (pertinence, date, réponse).
type Hit = (f64, i64, Value);

/// Recherche dans les archives : notes actives et résumés des conversations, les plus pertinents d'abord.
pub async fn search(db: &Db, query: &str) -> Result<Value> {
    search_with(db, query, false).await
}

/// Comme [`search`] ; `history` : les notes closes (expirées, fusionnées, remplacées) remontent aussi, avec leur
/// statut et leur provenance.
pub async fn search_with(db: &Db, query: &str, history: bool) -> Result<Value> {
    let Some(q) = fts_query(query) else {
        return Err(Error::InvalidParams("précisez quelques mots".into()));
    };
    let day = |ms: i64| crate::store::from_ms(ms).format("%d/%m/%Y").to_string();
    let mut hits: Vec<Hit> = db
        .call(move |c| {
            let now = now_ms();
            let mut out: Vec<Hit> = Vec::new();
            let mut st = c.prepare(
                "SELECT n.id, n.text, n.created_at, n.invalidated_at, n.superseded_by, n.source, n.quote, bm25(notes_fts)
                 FROM notes_fts JOIN notes n ON n.rowid = notes_fts.rowid
                 WHERE notes_fts MATCH ?1 AND (?2 OR (n.invalidated_at IS NULL AND (n.valid_until IS NULL OR n.valid_until >= ?3)))
                 ORDER BY bm25(notes_fts) LIMIT 50",
            )?;
            let rows = st.query_map(params![q, history, now], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, i64>(2)?, r.get::<_, Option<i64>>(3)?, r.get::<_, Option<String>>(4)?, r.get::<_, String>(5)?, r.get::<_, Option<String>>(6)?, r.get::<_, f64>(7)?))
            })?;
            for row in rows {
                let (id, text, at, gone, by, source, quote, bm25) = row?;
                let mut v = json!({"type": "note", "id": id, "texte": text, "date": day(at)});
                if history {
                    v["statut"] = json!(if gone.is_some() { "close" } else { "active" });
                    v["invalidee_le"] = json!(gone.map(day));
                    v["remplacee_par"] = json!(by);
                    v["source"] = json!(source);
                    v["citation"] = json!(quote);
                }
                out.push((score(bm25, at, now), at, v));
            }
            let mut st = c.prepare(
                "SELECT e.summary, e.started_at, bm25(episodes_fts)
                 FROM episodes_fts JOIN episodes e ON e.rowid = episodes_fts.rowid
                 WHERE episodes_fts MATCH ?1 ORDER BY bm25(episodes_fts) LIMIT 50",
            )?;
            for row in st.query_map([&q], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?, r.get::<_, f64>(2)?)))? {
                let (summary, at, bm25) = row?;
                out.push((score(bm25, at, now), at, json!({"type": "conversation", "texte": summary, "date": day(at)})));
            }
            Ok(out)
        })
        .await?;
    hits.sort_by(|a, b| b.0.total_cmp(&a.0).then(b.1.cmp(&a.1)));
    Ok(json!(hits.into_iter().take(15).map(|h| h.2).collect::<Vec<_>>()))
}

/// Action `memoire.chercher` (lecture seule).
pub fn search_action(db: Db) -> ActionSpec {
    ActionSpec::new(
        "memoire.chercher",
        "Chercher dans tes archives (tes notes et les résumés des conversations passées) ce que Monsieur t'a dit sur un sujet, une personne, un lieu : quelques mots-clés. inclure_historique : aussi les notes closes (expirées, fusionnées ou remplacées), avec leur statut, pour savoir ce qui était vrai avant.",
        json!({"type": "object", "required": ["requete"], "properties": {
            "requete": {"type": "string"},
            "inclure_historique": {"type": "boolean", "default": false}
        }}),
        move |p: Value| {
            let db = db.clone();
            async move { search_with(&db, p["requete"].as_str().unwrap_or_default(), p["inclure_historique"].as_bool().unwrap_or(false)).await }
        },
    )
    .read_only()
}

/// Consigne de la réorganisation de la nuit (modèle local).
pub const REORGANIZE_SYSTEM: &str = "Tu ranges la mémoire de travail d'un majordome numérique à partir de ses notes datées. \
Pour chaque bloc, écris un texte court (700 caractères au plus), factuel, à la troisième personne (« Monsieur… »), sans doublon, en gardant ce qui reste vrai et en retirant ce qui est dépassé. \
N'invente rien : uniquement ce que disent les notes et les blocs actuels. Jamais de mot de passe, de code ni de numéro bancaire. Bloc sans information : chaîne vide.";

/// Notes envoyées au modèle local à chaque rangement : les plus récentes (les anciennes sont déjà fondues dans
/// les blocs actuels, qui accompagnent la requête), pour ne pas saturer le contexte de qwen3:8b après des mois.
const REORGANIZE_NOTES: usize = 50;

/// Réorganise les blocs à partir des notes (consolidation de la nuit) ; `true` si quelque chose a changé.
pub async fn reorganize(blocks: &Blocks, notes: &crate::notes::Notes, llm: &dyn crate::llm::Backend) -> bool {
    use crate::llm::{Message, Request};
    let mut list = notes.list().await.unwrap_or_default();
    // triées par date de création : on garde la fin
    let skip = list.len().saturating_sub(REORGANIZE_NOTES);
    list.drain(..skip);
    if list.is_empty() {
        return false;
    }
    let current = blocks.list().await.unwrap_or_default();
    let props: serde_json::Map<String, Value> = BLOCKS.iter().map(|b| (b.0.to_string(), json!({"type": "string", "description": b.2}))).collect();
    let schema = json!({"type": "object", "required": BLOCKS.iter().map(|b| b.0).collect::<Vec<_>>(), "properties": props});
    let body = format!(
        "BLOCS ACTUELS :\n{}\n\nNOTES :\n{}",
        current.iter().map(|b| format!("[{}] {}", b.name, b.content)).collect::<Vec<_>>().join("\n"),
        list.iter().map(|n| n.line()).collect::<Vec<_>>().join("\n")
    );
    let req = Request { messages: vec![Message::system(REORGANIZE_SYSTEM), Message::user(body)], json_schema: Some(schema), temperature: Some(0.1), ..Default::default() };
    let Ok(r) = llm.chat(req).await else { return false };
    let Ok(v) = serde_json::from_str::<Value>(&r.content) else { return false };
    let mut changed = false;
    for (name, _, _) in BLOCKS {
        let Some(text) = v[name].as_str() else { continue };
        let text: String = text.chars().take(MAX_BLOCK).collect();
        let old = current.iter().find(|b| b.name == name).map(|b| b.content.as_str()).unwrap_or_default();
        // un bloc tenu par Alfred n'est jamais vidé par la nuit (le modèle local peut se tromper)
        if text.trim().is_empty() || text.trim() == old.trim() {
            continue;
        }
        if blocks.set(name, &text).await.is_ok() {
            changed = true;
        }
    }
    changed
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn blocks_write_search_guard() {
        let db = Db::memory().unwrap();
        let b = Blocks::new(db.clone()).await.unwrap();
        b.set("proches", "Claire : sa sœur, anniversaire le 12 mars.").await.unwrap();
        let p = b.prompt().await;
        assert!(p.contains("[proches] Ses proches") && p.contains("Claire") && p.contains("[projets] Ses projets") && p.contains("(vide)"));
        assert!(b.set("inconnu", "x").await.is_err());
        assert!(b.set("monsieur", &"x".repeat(MAX_BLOCK + 1)).await.is_err());
        assert!(b.set("service", "Son code PIN est 1234").await.is_err());
        assert!(b.set("service", "Carte 4111 1111 1111 1111").await.is_err());
        assert!(b.set("service", "Compte FR76 3000 6000 0112 3456 7890 189").await.is_err());
        assert!(b.set("habitudes", "Réveil le 08/12/2026 vers 7 h, appel au 1733673600000").await.is_ok());
        b.set("habitudes", "").await.unwrap();
        b.set("proches", "").await.unwrap();
        assert!(b.list().await.unwrap().iter().all(|x| x.content.is_empty()));
        let notes = crate::notes::Notes::new(db.clone());
        notes.add("Monsieur part à Séville du 3 au 7 mars").await.unwrap();
        notes.add("Monsieur préfère le thé").await.unwrap();
        let r = search(&db, "seville voyage").await.unwrap();
        assert_eq!(r.as_array().unwrap().len(), 1);
        assert!(r[0]["texte"].as_str().unwrap().contains("Séville"));
        assert!(search(&db, "a").await.is_err());
    }

    /// Recherche FTS5 : accents et casse ignorés, ponctuation piégeuse sans erreur, classement BM25, historique
    /// seulement sur demande.
    #[tokio::test]
    async fn full_text_search_in_french() {
        let db = Db::memory().unwrap();
        let notes = crate::notes::Notes::new(db.clone());
        let (lyon, _) = notes.add("Monsieur habite à Lyon, quartier de la Croix-Rousse").await.unwrap();
        notes.add_note(crate::notes::NewNote { replaces: Some(lyon.clone()), quote: Some("j'ai déménagé à Paris".into()), ..crate::notes::NewNote::new("Monsieur habite à Paris depuis décembre") }).await.unwrap();
        notes.add("Monsieur apprend le C++ avec M. O'Connor").await.unwrap();
        notes.add("Réunion « budget » : élection du trésorier, puis budget du trésorier").await.unwrap();
        notes.add("Le trésorier signe le budget").await.unwrap();
        let summary = "Monsieur a parlé de l'ÉLECTION à la mairie";
        db.call(move |c| Ok(c.execute("INSERT INTO episodes (id, channel, started_at, summary, search_text) VALUES ('e1', 'maison', ?1, ?2, ?3)", params![now_ms(), summary, crate::fold::search_terms(summary)])?)).await.unwrap();
        // accents et casse
        let r = search(&db, "ELECTION").await.unwrap();
        assert_eq!(r.as_array().unwrap().len(), 2);
        assert!(search(&db, "tresorier").await.unwrap()[0]["texte"].as_str().unwrap().contains("trésorier"));
        // préfixe
        assert_eq!(search(&db, "demenag").await.unwrap().as_array().unwrap().len(), 0, "la citation n'est pas indexée");
        assert_eq!(search(&db, "Croix").await.unwrap().as_array().unwrap().len(), 0, "note close : pas par défaut");
        assert!(search(&db, "habit").await.unwrap()[0]["texte"].as_str().unwrap().contains("Paris"));
        // ponctuation piégeuse : jamais d'erreur FTS5
        for q in ["C++ O'Connor", "\"guillemets\" budget", "budget AND OR NOT (", "NEAR(budget", "budget* -trésorier ^col:x", "l'élection ; DROP TABLE notes; --"] {
            assert!(search(&db, q).await.is_ok(), "{q}");
        }
        assert!(search(&db, "O'Connor").await.unwrap()[0]["texte"].as_str().unwrap().contains("C++"));
        assert!(search(&db, "+ ; « » le la").await.is_err(), "aucun mot utilisable : demande de précision, pas d'erreur de syntaxe");
        // BM25 : le budget répété et le trésorier cités deux fois passent devant
        let r = search(&db, "budget trésorier").await.unwrap();
        assert!(r[0]["texte"].as_str().unwrap().starts_with("Réunion"), "{r}");
        // historique sur demande, avec statut et provenance
        let r = search_with(&db, "Croix-Rousse", true).await.unwrap();
        assert_eq!(r.as_array().unwrap().len(), 1);
        assert_eq!((r[0]["id"].as_str(), r[0]["statut"].as_str(), r[0]["source"].as_str()), (Some(lyon.as_str()), Some("close"), Some("voix")));
        assert!(r[0]["invalidee_le"].is_string() && r[0]["remplacee_par"].is_string());
        let r = search_with(&db, "Paris", true).await.unwrap();
        assert_eq!((r[0]["statut"].as_str(), r[0]["citation"].as_str()), (Some("active"), Some("j'ai déménagé à Paris")));
        // par l'action, défaut false
        let act = search_action(db.clone());
        assert_eq!((act.handler)(json!({"requete": "Croix-Rousse"})).await.unwrap().as_array().unwrap().len(), 0);
        assert_eq!((act.handler)(json!({"requete": "Croix-Rousse", "inclure_historique": true})).await.unwrap().as_array().unwrap().len(), 1);
    }

    /// Sigles de deux lettres et termes techniques : `IA`, `M5`, `C++`, `C#`, `.NET` se retrouvent ; un sigle court
    /// n'est pas cherché en préfixe ; les mots vides ne ramènent rien ; chaque note porte son identifiant.
    #[tokio::test]
    async fn short_acronyms_and_technical_terms() {
        let db = Db::memory().unwrap();
        let notes = crate::notes::Notes::new(db.clone());
        let (ia, _) = notes.add("Monsieur suit une formation en IA générative").await.unwrap();
        notes.add("Monsieur a commandé un MacBook Pro M5").await.unwrap();
        notes.add("Monsieur code en C++ le week-end").await.unwrap();
        notes.add("Le service RH utilise C# et .NET").await.unwrap();
        notes.add("Monsieur lit un poème en iambes").await.unwrap();
        notes.add("Le standard est au +33 4 78 00 00 00 (exemple.net)").await.unwrap();
        let first = |r: Value| r[0]["texte"].as_str().unwrap_or_default().to_string();
        let r = search(&db, "IA").await.unwrap();
        assert_eq!(r.as_array().unwrap().len(), 1, "« IA » ne ramène pas « iambes » : {r}");
        assert_eq!(r[0]["id"].as_str(), Some(ia.as_str()), "identifiant pour memoire.oublier ou remplace");
        assert!(first(search(&db, "m5").await.unwrap()).contains("MacBook"));
        assert!(first(search(&db, "c++").await.unwrap()).contains("week-end"));
        assert!(first(search(&db, "C#").await.unwrap()).contains("RH"));
        assert!(first(search(&db, ".net").await.unwrap()).contains("RH"));
        assert!(first(search(&db, "rh").await.unwrap()).contains("RH"));
        assert!(first(search(&db, "exemple.net").await.unwrap()).contains("+33"), "un domaine reste un domaine");
        assert!(first(search(&db, "+33").await.unwrap()).contains("+33"));
        assert!(search(&db, "le la de").await.is_err(), "mots vides seulement");
        // le C++ ne se confond pas avec un simple « c »
        assert_eq!(search(&db, "C++").await.unwrap().as_array().unwrap().len(), 1);
    }

    /// Rangement réel avec le modèle local (Ollama, qwen3:8b). `cargo test -- --ignored`.
    #[tokio::test]
    #[ignore]
    async fn reorganize_with_local_model() {
        let db = Db::memory().unwrap();
        let b = Blocks::new(db.clone()).await.unwrap();
        let notes = crate::notes::Notes::new(db.clone());
        for n in ["Monsieur s'appelle Quentin et vit à Lyon", "Claire est la sœur de Monsieur, anniversaire le 12 mars", "Monsieur prépare le lancement de son assistant Akastan pour janvier 2027", "Monsieur préfère le thé vert le matin", "Monsieur va courir le dimanche au parc de la Tête d'Or"] {
            notes.add(n).await.unwrap();
        }
        let _ = rustls::crypto::ring::default_provider().install_default();
        let llm = crate::llm::Ollama::new("http://localhost:11434", "qwen3:8b", false, std::time::Duration::from_secs(300)).unwrap();
        assert!(reorganize(&b, &notes, &llm).await);
        let list = b.list().await.unwrap();
        for x in &list {
            eprintln!("[{}] {}", x.name, x.content);
        }
        assert!(list.iter().any(|x| x.name == "proches" && x.content.contains("Claire")));
    }
}
