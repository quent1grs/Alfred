//! Recherche dans les archives (`memoire.chercher`) : plein texte FTS5 (BM25) et, quand le modèle local est prêt,
//! proximité de sens (plongements calculés sur l'appareil, voir [`Embedder`]), fusionnées par RRF (Reciprocal Rank
//! Fusion : `score = Σ 1 / (60 + rang)`).
//!
//! Les vecteurs (f32 little-endian, normalisés L2) sont gardés dans la base chiffrée (`embedding`, avec le nom du
//! modèle dans `embed_model`) et dans un cache en mémoire ([`Vectors`], tenu par [`Db`]) : la recherche fait ses
//! produits scalaires hors du verrou de la base. Le cache est purgé dans la même opération que la base quand une
//! note est oubliée, close ou un résumé effacé : rien d'oublié ne reste en mémoire vive.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};

use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};

use crate::actions::ActionSpec;
use crate::error::{Error, Result};
use crate::store::{Db, now_ms};

/// Ce que l'on plonge : la requête de Monsieur, ou un texte des archives (E5 les préfixe différemment).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Query,
    Passage,
}

/// Modèle de plongements local (aucun appel réseau, jamais Ollama).
pub trait Embedder: Send + Sync {
    /// Nom et version du modèle (colonne `embed_model`) : un vecteur d'un autre modèle est recalculé.
    fn model(&self) -> &str;
    /// Vecteur normalisé (L2) du texte. Calcul lourd : jamais sur la boucle asynchrone.
    fn embed(&self, text: &str, kind: Kind) -> Result<Vec<f32>>;
    /// Proximité de sens minimale (cosinus) pour qu'un texte remonte par le sens seul : en dessous, c'est du bruit.
    /// Propre au modèle (multilingual-e5-small donne déjà ≈ 0,75 entre deux phrases sans rapport).
    fn min_cosine(&self) -> f32;
}

/// Constante de la fusion RRF.
pub const RRF_K: f32 = 60.0;
/// Attente maximale du vecteur de la requête : au-delà, la recherche se fait en plein texte seul.
pub const QUERY_TIMEOUT: Duration = Duration::from_millis(800);
const VECTOR_HITS: usize = 50;
const RESULTS: usize = 15;

/// Texte indexé : note ou résumé de conversation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Doc {
    Note,
    Episode,
}

struct Entry {
    vec: Box<[f32]>,
    /// Note close (expirée, fusionnée, remplacée) : seulement avec l'historique.
    closed: bool,
    valid_until: Option<i64>,
}

/// Vecteurs en mémoire et modèle courant, propres à une base.
#[derive(Default)]
pub struct Vectors {
    embedder: RwLock<Option<Arc<dyn Embedder>>>,
    cache: RwLock<HashMap<(Doc, String), Entry>>,
    wanted: tokio::sync::Notify,
}

impl Vectors {
    /// Le modèle est prêt : les vecteurs d'un modèle précédent sont oubliés.
    pub fn set_embedder(&self, e: Arc<dyn Embedder>) {
        *self.embedder.write().unwrap_or_else(|p| p.into_inner()) = Some(e);
        self.cache.write().unwrap_or_else(|p| p.into_inner()).clear();
    }

    pub fn embedder(&self) -> Option<Arc<dyn Embedder>> {
        self.embedder.read().unwrap_or_else(|p| p.into_inner()).clone()
    }

    /// Un texte a été ajouté : l'indexation en fond est réveillée.
    pub fn wake(&self) {
        self.wanted.notify_one();
    }

    /// Attend un texte à indexer.
    pub async fn wanted(&self) {
        self.wanted.notified().await;
    }

    pub fn len(&self) -> usize {
        self.cache.read().unwrap_or_else(|p| p.into_inner()).len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Mémoire vive des vecteurs (octets).
    pub fn bytes(&self) -> usize {
        self.cache.read().unwrap_or_else(|p| p.into_inner()).values().map(|e| e.vec.len() * 4).sum()
    }

    fn insert(&self, doc: Doc, id: String, vec: Vec<f32>, closed: bool, valid_until: Option<i64>) {
        self.cache.write().unwrap_or_else(|p| p.into_inner()).insert((doc, id), Entry { vec: vec.into_boxed_slice(), closed, valid_until });
    }

    /// Le cache suit la base : vecteurs des notes et résumés effacés retirés, notes closes marquées. À appeler
    /// dans la même opération que la suppression ou la clôture (connexion tenue), avant de rendre la main.
    pub fn prune(&self, c: &Connection) -> Result<()> {
        if self.is_empty() {
            return Ok(());
        }
        let notes: HashMap<String, (bool, Option<i64>)> = {
            let mut st = c.prepare("SELECT id, invalidated_at IS NOT NULL, valid_until FROM notes")?;
            st.query_map([], |r| Ok((r.get(0)?, (r.get(1)?, r.get(2)?))))?.collect::<std::result::Result<_, _>>()?
        };
        let episodes: HashSet<String> = {
            let mut st = c.prepare("SELECT id FROM episodes")?;
            st.query_map([], |r| r.get(0))?.collect::<std::result::Result<_, _>>()?
        };
        self.cache.write().unwrap_or_else(|p| p.into_inner()).retain(|(doc, id), e| match doc {
            Doc::Note => notes.get(id).map(|&(closed, until)| (e.closed, e.valid_until) = (closed, until)).is_some(),
            Doc::Episode => episodes.contains(id),
        });
        Ok(())
    }

    /// Tout oublier (base effacée).
    pub fn clear(&self) {
        self.cache.write().unwrap_or_else(|p| p.into_inner()).clear();
    }

    /// Les `k` textes les plus proches de `q` (normalisé), au-dessus de `min` ; sans `history`, ni note close ni
    /// fait dépassé. Produits scalaires sous un verrou en lecture du cache seulement (jamais celui de la base).
    pub fn nearest(&self, q: &[f32], history: bool, min: f32, k: usize) -> Vec<(Doc, String, f32)> {
        let now = now_ms();
        let cache = self.cache.read().unwrap_or_else(|p| p.into_inner());
        let mut hits: Vec<(Doc, String, f32)> = cache
            .iter()
            .filter(|(_, e)| history || (!e.closed && e.valid_until.is_none_or(|u| u >= now)))
            .filter(|(_, e)| e.vec.len() == q.len())
            .map(|((doc, id), e)| (*doc, id, dot(&e.vec, q)))
            .filter(|(_, _, s)| *s >= min)
            .map(|(doc, id, s)| (doc, id.clone(), s))
            .collect();
        hits.sort_by(|a, b| b.2.total_cmp(&a.2));
        hits.truncate(k);
        hits
    }
}

fn dot(a: &[f32], b: &[f32]) -> f32 {
    a.iter().zip(b).map(|(x, y)| x * y).sum()
}

/// Normalise un vecteur (L2) sur place.
pub fn normalize(v: &mut [f32]) {
    let n = v.iter().map(|x| x * x).sum::<f32>().sqrt();
    if n > 0.0 {
        v.iter_mut().for_each(|x| *x /= n);
    }
}

/// Vecteur → BLOB (f32 little-endian).
pub fn to_blob(v: &[f32]) -> Vec<u8> {
    v.iter().flat_map(|x| x.to_le_bytes()).collect()
}

/// BLOB → vecteur ; `None` si la taille n'est pas un multiple de 4.
pub fn from_blob(b: &[u8]) -> Option<Vec<f32>> {
    let (chunks, rest) = b.as_chunks::<4>();
    (rest.is_empty() && !chunks.is_empty()).then(|| chunks.iter().map(|c| f32::from_le_bytes(*c)).collect())
}

/// Recharge en mémoire les vecteurs du modèle courant enregistrés dans la base ; rend leur nombre.
pub async fn load_cache(db: &Db) -> Result<usize> {
    let Some(e) = db.vectors().embedder() else { return Ok(0) };
    let (v, model) = (db.vectors(), e.model().to_string());
    db.call(move |c| {
        let mut n = 0;
        let mut st = c.prepare("SELECT id, embedding, invalidated_at IS NOT NULL, valid_until FROM notes WHERE embed_model = ?1 AND embedding IS NOT NULL")?;
        for row in st.query_map([&model], |r| Ok((r.get::<_, String>(0)?, r.get::<_, Vec<u8>>(1)?, r.get::<_, bool>(2)?, r.get::<_, Option<i64>>(3)?)))? {
            let (id, blob, closed, until) = row?;
            if let Some(vec) = from_blob(&blob) {
                v.insert(Doc::Note, id, vec, closed, until);
                n += 1;
            }
        }
        let mut st = c.prepare("SELECT id, embedding FROM episodes WHERE embed_model = ?1 AND embedding IS NOT NULL")?;
        for row in st.query_map([&model], |r| Ok((r.get::<_, String>(0)?, r.get::<_, Vec<u8>>(1)?)))? {
            let (id, blob) = row?;
            if let Some(vec) = from_blob(&blob) {
                v.insert(Doc::Episode, id, vec, false, None);
                n += 1;
            }
        }
        Ok(n)
    })
    .await
}

/// Textes sans vecteur du modèle courant : (texte, identifiant, contenu).
async fn pending(db: &Db, model: String) -> Result<Vec<(Doc, String, String)>> {
    db.call(move |c| {
        let mut out = Vec::new();
        let mut st = c.prepare("SELECT id, text FROM notes WHERE embedding IS NULL OR embed_model IS NOT ?1 ORDER BY invalidated_at IS NOT NULL, created_at DESC")?;
        for row in st.query_map([&model], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))? {
            let (id, text) = row?;
            out.push((Doc::Note, id, text));
        }
        let mut st = c.prepare("SELECT id, summary FROM episodes WHERE embedding IS NULL OR embed_model IS NOT ?1 ORDER BY started_at DESC")?;
        for row in st.query_map([&model], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))? {
            let (id, text) = row?;
            out.push((Doc::Episode, id, text));
        }
        Ok(out)
    })
    .await
}

/// Calcule et enregistre les vecteurs manquants (ou d'un autre modèle), un texte à la fois sur un fil bloquant :
/// ni la boucle asynchrone ni le verrou de la base n'attendent le modèle. Le vecteur n'est enregistré (et mis en
/// cache) que si le texte existe toujours, inchangé. Rend le nombre de vecteurs enregistrés.
pub async fn index_pending(db: &Db) -> Result<usize> {
    let Some(e) = db.vectors().embedder() else { return Ok(0) };
    let model = e.model().to_string();
    let mut n = 0;
    for (doc, id, text) in pending(db, model.clone()).await? {
        let (e2, t2) = (e.clone(), text.clone());
        let vec = match tokio::task::spawn_blocking(move || e2.embed(&t2, Kind::Passage)).await {
            Ok(Ok(v)) => v,
            Ok(Err(err)) => {
                tracing::warn!(erreur = %err, "plongement d'un texte de la mémoire");
                continue;
            }
            Err(_) => continue,
        };
        let (v, model) = (db.vectors(), model.clone());
        n += db
            .call(move |c| {
                let blob = to_blob(&vec);
                let (table, key, column) = match doc {
                    Doc::Note => ("notes", "id", "text"),
                    Doc::Episode => ("episodes", "id", "summary"),
                };
                let changed = c.execute(&format!("UPDATE {table} SET embedding = ?1, embed_model = ?2 WHERE {key} = ?3 AND {column} = ?4"), params![blob, model, id, text])?;
                if changed == 0 {
                    return Ok(0); // oublié ou modifié entre-temps : rien en cache
                }
                let (closed, until) = match doc {
                    Doc::Note => c.query_row("SELECT invalidated_at IS NOT NULL, valid_until FROM notes WHERE id = ?1", [&id], |r| Ok((r.get(0)?, r.get(1)?)))?,
                    Doc::Episode => (false, None),
                };
                v.insert(doc, id, vec, closed, until);
                Ok(1)
            })
            .await?;
    }
    Ok(n)
}

/// Indexation en fond, pour la vie du noyau : modèle installé, vecteurs enregistrés rechargés, textes manquants
/// calculés (rattrapage au démarrage), puis à chaque ajout, fusion ou résumé.
pub async fn run_indexer(db: Db, e: Arc<dyn Embedder>) {
    db.vectors().set_embedder(e);
    match load_cache(&db).await {
        Ok(n) => tracing::info!(vecteurs = n, "mémoire : vecteurs rechargés"),
        Err(err) => tracing::warn!(erreur = %err, "mémoire : vecteurs illisibles"),
    }
    loop {
        let t = Instant::now();
        match index_pending(&db).await {
            Ok(0) => {}
            Ok(n) => tracing::info!(textes = n, ms = t.elapsed().as_millis() as u64, "mémoire : vecteurs calculés"),
            Err(err) => tracing::warn!(erreur = %err, "mémoire : indexation"),
        }
        db.vectors().wanted().await;
    }
}

/// Mots vides du français, ignorés dans une requête (les sigles de deux lettres, eux, comptent : IA, M5, RH) ;
/// avec « monsieur » et « alfred », présents dans presque chaque note et chaque résumé (ils ramèneraient tout).
const STOPWORDS: [&str; 29] = ["le", "la", "de", "du", "un", "en", "et", "ou", "au", "je", "tu", "il", "on", "ne", "ni", "si", "se", "me", "te", "ce", "ma", "ta", "sa", "es", "as", "ai", "va", "monsieur", "alfred"];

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

/// Un résultat : le texte (type, identifiant), sa date, et la réponse rendue au cerveau.
struct Hit {
    key: (Doc, String),
    at: i64,
    json: Value,
}

fn day(ms: i64) -> String {
    crate::store::from_ms(ms).format("%d/%m/%Y").to_string()
}

const NOTE_COLUMNS: &str = "n.id, n.text, n.created_at, n.invalidated_at, n.superseded_by, n.source, n.quote";
/// Note active pour la recherche (`?2` : historique demandé, `?3` : maintenant).
const NOTE_VISIBLE: &str = "(?2 OR (n.invalidated_at IS NULL AND (n.valid_until IS NULL OR n.valid_until >= ?3)))";

type NoteRow = (String, String, i64, Option<i64>, Option<String>, String, Option<String>);

fn note_row(r: &rusqlite::Row) -> rusqlite::Result<NoteRow> {
    Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?))
}

fn note_hit((id, text, at, gone, by, source, quote): NoteRow, history: bool) -> Hit {
    let mut v = json!({"type": "note", "id": id, "texte": text, "date": day(at)});
    if history {
        v["statut"] = json!(if gone.is_some() { "close" } else { "active" });
        v["invalidee_le"] = json!(gone.map(day));
        v["remplacee_par"] = json!(by);
        v["source"] = json!(source);
        v["citation"] = json!(quote);
    }
    Hit { key: (Doc::Note, id), at, json: v }
}

fn episode_hit(id: String, summary: String, at: i64) -> Hit {
    Hit { key: (Doc::Episode, id), at, json: json!({"type": "conversation", "texte": summary, "date": day(at)}) }
}

/// Classement plein texte (BM25 et récence), le meilleur d'abord. Le cache des vecteurs est remis en accord avec
/// la base au passage.
async fn fts_hits(db: &Db, q: String, history: bool) -> Result<Vec<Hit>> {
    let v = db.vectors();
    db.call(move |c| {
        v.prune(c)?;
        let now = now_ms();
        let mut scored: Vec<(f64, Hit)> = Vec::new();
        let mut st = c.prepare(&format!(
            "SELECT {NOTE_COLUMNS}, bm25(notes_fts) FROM notes_fts JOIN notes n ON n.rowid = notes_fts.rowid
             WHERE notes_fts MATCH ?1 AND {NOTE_VISIBLE} ORDER BY bm25(notes_fts) LIMIT 50"
        ))?;
        for row in st.query_map(params![q, history, now], |r| Ok((note_row(r)?, r.get::<_, f64>(7)?)))? {
            let (n, bm25) = row?;
            let at = n.2;
            scored.push((score(bm25, at, now), note_hit(n, history)));
        }
        let mut st = c.prepare(
            "SELECT e.id, e.summary, e.started_at, bm25(episodes_fts) FROM episodes_fts JOIN episodes e ON e.rowid = episodes_fts.rowid
             WHERE episodes_fts MATCH ?1 ORDER BY bm25(episodes_fts) LIMIT 50",
        )?;
        for row in st.query_map([&q], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, i64>(2)?, r.get::<_, f64>(3)?)))? {
            let (id, summary, at, bm25) = row?;
            scored.push((score(bm25, at, now), episode_hit(id, summary, at)));
        }
        scored.sort_by(|a, b| b.0.total_cmp(&a.0).then(b.1.at.cmp(&a.1.at)).then_with(|| a.1.key.1.cmp(&b.1.key.1)));
        Ok(scored.into_iter().map(|(_, h)| h).collect())
    })
    .await
}

/// Les textes trouvés par le sens seul, relus dans la base (une note oubliée ou close entre-temps n'y est plus).
async fn fetch(db: &Db, keys: Vec<(Doc, String)>, history: bool) -> Result<Vec<Hit>> {
    db.call(move |c| {
        let now = now_ms();
        let mut out = Vec::new();
        for (doc, id) in keys {
            match doc {
                Doc::Note => {
                    let n = c.query_row(&format!("SELECT {NOTE_COLUMNS} FROM notes n WHERE n.id = ?1 AND {NOTE_VISIBLE}"), params![id, history, now], note_row).optional()?;
                    out.extend(n.map(|n| note_hit(n, history)));
                }
                Doc::Episode => {
                    let e = c.query_row("SELECT summary, started_at FROM episodes WHERE id = ?1", [&id], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?))).optional()?;
                    out.extend(e.map(|(s, at)| episode_hit(id, s, at)));
                }
            }
        }
        Ok(out)
    })
    .await
}

/// Recherche dans les archives : notes actives et résumés des conversations, les plus pertinents d'abord.
pub async fn search(db: &Db, query: &str) -> Result<Value> {
    search_with(db, query, false).await
}

/// Recherche hybride : classement plein texte et classement par le sens (si le modèle est prêt, au plus
/// [`QUERY_TIMEOUT`] d'attente), fusionnés par RRF. `history` : les notes closes (expirées, fusionnées,
/// remplacées) remontent aussi, avec leur statut et leur provenance. Journal : durée et mode, jamais la requête.
pub async fn search_with(db: &Db, query: &str, history: bool) -> Result<Value> {
    let t0 = Instant::now();
    let Some(q) = fts_query(query) else {
        return Err(Error::InvalidParams("précisez quelques mots".into()));
    };
    // vecteur de la requête en parallèle du plein texte
    let embedder = db.vectors().embedder();
    let min = embedder.as_ref().map_or(1.0, |e| e.min_cosine());
    let embedding = embedder.map(|e| {
        let text = query.to_string();
        tokio::task::spawn_blocking(move || e.embed(&text, Kind::Query))
    });
    let fts = fts_hits(db, q, history).await?;
    let (mode, by_meaning) = match embedding {
        None => ("plein texte (modèle pas prêt)", Vec::new()),
        Some(h) => match tokio::time::timeout(QUERY_TIMEOUT.saturating_sub(t0.elapsed()), h).await {
            Ok(Ok(Ok(v))) => ("hybride", db.vectors().nearest(&v, history, min, VECTOR_HITS)),
            _ => ("plein texte (repli)", Vec::new()),
        },
    };
    // RRF : chaque classement apporte 1 / (60 + rang)
    let mut fused: HashMap<(Doc, String), (f32, i64, Option<Value>)> = HashMap::new();
    for (rank, h) in fts.into_iter().enumerate() {
        let e = fused.entry(h.key).or_insert((0.0, h.at, None));
        e.0 += 1.0 / (RRF_K + rank as f32 + 1.0);
        e.2 = Some(h.json);
    }
    for (rank, (doc, id, _)) in by_meaning.into_iter().enumerate() {
        fused.entry((doc, id)).or_insert((0.0, 0, None)).0 += 1.0 / (RRF_K + rank as f32 + 1.0);
    }
    let missing: Vec<(Doc, String)> = fused.iter().filter(|(_, v)| v.2.is_none()).map(|(k, _)| k.clone()).collect();
    for h in fetch(db, missing, history).await? {
        if let Some(e) = fused.get_mut(&h.key) {
            (e.1, e.2) = (h.at, Some(h.json));
        }
    }
    let mut ranked: Vec<(f32, i64, String, Value)> = fused.into_iter().filter_map(|((_, id), (s, at, j))| j.map(|j| (s, at, id, j))).collect();
    // égalité : le plus récent, puis l'identifiant (ordre stable d'une recherche à l'autre)
    ranked.sort_by(|a, b| b.0.total_cmp(&a.0).then(b.1.cmp(&a.1)).then_with(|| a.2.cmp(&b.2)));
    ranked.truncate(RESULTS);
    tracing::info!(ms = t0.elapsed().as_millis() as u64, mode, resultats = ranked.len(), historique = history, "memoire.chercher");
    Ok(json!(ranked.into_iter().map(|r| r.3).collect::<Vec<_>>()))
}

/// Action `memoire.chercher` (lecture seule).
pub fn search_action(db: Db) -> ActionSpec {
    ActionSpec::new(
        "memoire.chercher",
        "Chercher dans tes archives (tes notes et les résumés des conversations passées) ce que Monsieur t'a dit sur un sujet, une personne, un lieu : quelques mots-clés ou une question courte (la recherche comprend aussi le sens). inclure_historique : aussi les notes closes (expirées, fusionnées ou remplacées), avec leur statut, pour savoir ce qui était vrai avant.",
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::notes::{NewNote, Notes};

    /// Faux modèle, déterministe : un mot plié = une dimension (sac de mots), quelques synonymes rapprochés pour
    /// éprouver le chemin « par le sens seul » (la qualité réelle est mesurée sur le vrai modèle, dans `akastand`).
    struct Fake {
        delay: Duration,
    }

    const DIM: usize = 256;
    const SYNONYMS: [(&str, &str); 4] = [("boisson", "the"), ("chaude", "the"), ("demenage", "paris"), ("demenager", "paris")];

    impl Embedder for Fake {
        fn model(&self) -> &str {
            "faux-1"
        }
        fn embed(&self, text: &str, _: Kind) -> Result<Vec<f32>> {
            std::thread::sleep(self.delay);
            let mut v = vec![0f32; DIM];
            for w in crate::fold::fold(text).split(|c: char| !c.is_alphanumeric()).filter(|w| w.len() > 2) {
                let w = SYNONYMS.iter().find(|s| s.0 == w).map_or(w, |s| s.1);
                let h = w.bytes().fold(2166136261u32, |h, b| (h ^ b as u32).wrapping_mul(16777619));
                v[h as usize % DIM] += 1.0;
            }
            normalize(&mut v);
            Ok(v)
        }
        fn min_cosine(&self) -> f32 {
            0.3
        }
    }

    async fn setup(delay: Duration) -> (Db, Notes) {
        let db = Db::memory().unwrap();
        db.vectors().set_embedder(Arc::new(Fake { delay }));
        (db.clone(), Notes::new(db))
    }

    fn texts(r: &Value) -> Vec<String> {
        r.as_array().unwrap().iter().map(|x| x["texte"].as_str().unwrap().to_string()).collect()
    }

    #[test]
    fn blobs_roundtrip() {
        let mut v = vec![3.0, -4.0, 0.5];
        normalize(&mut v);
        assert!((dot(&v, &v) - 1.0).abs() < 1e-6);
        assert_eq!(from_blob(&to_blob(&v)).unwrap(), v);
        assert!(from_blob(&[1, 2, 3]).is_none() && from_blob(&[]).is_none());
    }

    /// Le sens retrouve ce que les mots ratent ; un texte trouvé par les deux passe devant ; une requête sans
    /// rapport ne ramène rien ; chaque vecteur est enregistré avec son modèle et rechargé tel quel.
    #[tokio::test]
    async fn hybrid_search_fuses_both_rankings() {
        let (db, n) = setup(Duration::ZERO).await;
        n.add("Monsieur préfère le thé vert le matin").await.unwrap();
        n.add("Monsieur a déménagé à Paris en décembre").await.unwrap();
        n.add("Le thé de Monsieur vient de Kyoto").await.unwrap();
        n.add("Monsieur joue au tennis le samedi").await.unwrap();
        assert_eq!(index_pending(&db).await.unwrap(), 4);
        assert_eq!(index_pending(&db).await.unwrap(), 0, "rien à refaire");
        assert!(texts(&search(&db, "boisson chaude").await.unwrap()).iter().any(|t| t.contains("thé vert")), "par le sens seul");
        assert!(texts(&search(&db, "déménager").await.unwrap())[0].contains("Paris"));
        // trouvé par les mots et par le sens : en tête
        assert!(texts(&search(&db, "thé Kyoto").await.unwrap())[0].contains("Kyoto"));
        assert!(search(&db, "volcan islandais").await.unwrap().as_array().unwrap().is_empty(), "hors sujet : aucun bruit");
        // rechargement depuis la base (redémarrage) ; un autre modèle fait tout recalculer
        let v = db.vectors();
        v.clear();
        assert_eq!(load_cache(&db).await.unwrap(), 4);
        db.call(|c| Ok(c.execute("UPDATE notes SET embed_model = 'ancien' WHERE text LIKE '%tennis%'", [])?)).await.unwrap();
        assert_eq!(index_pending(&db).await.unwrap(), 1);
    }

    /// Historique par le sens : une note remplacée n'en remonte pas par défaut, mais avec `inclure_historique`.
    #[tokio::test]
    async fn replaced_facts_only_with_history() {
        let (db, n) = setup(Duration::ZERO).await;
        let (lyon, _) = n.add("Monsieur habite à Lyon près du thé Kusmi").await.unwrap();
        index_pending(&db).await.unwrap();
        n.add_note(NewNote { replaces: Some(lyon.clone()), ..NewNote::new("Monsieur habite à Paris") }).await.unwrap();
        index_pending(&db).await.unwrap();
        assert!(!texts(&search(&db, "boisson chaude").await.unwrap()).iter().any(|t| t.contains("Lyon")));
        let r = search_with(&db, "boisson chaude", true).await.unwrap();
        let old = r.as_array().unwrap().iter().find(|x| x["id"] == json!(lyon)).expect("présente avec l'historique");
        assert_eq!(old["statut"], "close");
    }

    /// Droit à l'oubli : une note ou un résumé oubliés quittent la base, l'index plein texte et le cache des
    /// vecteurs dans la même opération ; un vecteur calculé pendant l'oubli n'est jamais remis en cache.
    #[tokio::test]
    async fn forgotten_facts_leave_the_vector_cache() {
        let (db, n) = setup(Duration::ZERO).await;
        let (a, _) = n.add("Claire boit du thé au jasmin").await.unwrap();
        n.add("Monsieur aime le café").await.unwrap();
        let j = crate::journal::Journal::new(db.clone());
        db.call(|c| Ok(c.execute("INSERT INTO episodes (id, channel, started_at, summary, search_text) VALUES ('e1', 'maison', ?1, 'Claire a parlé de thé', 'claire a parle de the')", [now_ms()])?)).await.unwrap();
        index_pending(&db).await.unwrap();
        assert_eq!(db.vectors().len(), 3);
        assert!(n.forget(&a).await.unwrap());
        assert_eq!(db.vectors().len(), 2, "retiré aussitôt, avant toute recherche");
        assert!(j.forget_episode_now("e1").unwrap());
        assert_eq!(db.vectors().len(), 1);
        let r = search(&db, "boisson chaude jasmin Claire").await.unwrap();
        assert!(texts(&r).iter().all(|t| !t.contains("Claire")), "{r}");
        // « oublie tout sur » et l'effacement complet
        n.add("Claire part au Japon").await.unwrap();
        index_pending(&db).await.unwrap();
        assert_eq!(n.forget_about("CLAIRE").await.unwrap(), 1);
        assert_eq!(db.vectors().len(), 1);
        n.clear_now().unwrap();
        assert!(db.vectors().is_empty());
        // fait clos : hors des recherches actives, mais gardé pour l'historique
        let (t, _) = n.add_until("Monsieur boit du thé à Rome", Some(now_ms() - 1)).await.unwrap();
        index_pending(&db).await.unwrap();
        n.drop_expired().await.unwrap();
        assert!(db.vectors().nearest(&Fake { delay: Duration::ZERO }.embed("thé", Kind::Query).unwrap(), false, 0.1, 10).is_empty());
        assert_eq!(db.vectors().nearest(&Fake { delay: Duration::ZERO }.embed("thé", Kind::Query).unwrap(), true, 0.1, 10)[0].1, t);
    }

    /// Modèle pas prêt ou trop lent : plein texte seul, sans attendre plus que le délai prévu.
    #[tokio::test]
    async fn falls_back_to_full_text() {
        let db = Db::memory().unwrap();
        let n = Notes::new(db.clone());
        n.add("Monsieur préfère le thé vert").await.unwrap();
        assert!(search(&db, "boisson chaude").await.unwrap().as_array().unwrap().is_empty(), "modèle pas prêt");
        assert_eq!(texts(&search(&db, "thé").await.unwrap()).len(), 1);
        db.vectors().set_embedder(Arc::new(Fake { delay: Duration::from_millis(1500) }));
        let t = Instant::now();
        assert_eq!(texts(&search(&db, "thé").await.unwrap()).len(), 1);
        assert!(t.elapsed() < QUERY_TIMEOUT + Duration::from_millis(400), "{:?}", t.elapsed());
    }

    /// 2 000 vecteurs de 384 dimensions : la recherche par le sens reste de l'ordre de la milliseconde (mesure
    /// imprimée ; borne large pour une compilation de test non optimisée).
    #[test]
    fn nearest_scales_to_two_thousand_vectors() {
        let v = Vectors::default();
        let mut seed = 7u64;
        let mut rnd = || {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            (seed >> 33) as f32 / u32::MAX as f32 - 0.25
        };
        for i in 0..2000 {
            let mut x: Vec<f32> = (0..384).map(|_| rnd()).collect();
            normalize(&mut x);
            v.insert(Doc::Note, format!("n{i}"), x, i % 10 == 0, None);
        }
        let mut q: Vec<f32> = (0..384).map(|_| rnd()).collect();
        normalize(&mut q);
        let mut times: Vec<f64> = (0..50)
            .map(|_| {
                let t = Instant::now();
                let r = v.nearest(&q, false, -1.0, 50);
                assert_eq!(r.len(), 50);
                t.elapsed().as_secs_f64() * 1000.0
            })
            .collect();
        times.sort_by(f64::total_cmp);
        eprintln!("2 000 vecteurs : p50 {:.2} ms, p95 {:.2} ms, {} Ko", times[25], times[47], v.bytes() / 1024);
        assert!(times[25] < 100.0);
        assert_eq!(v.bytes(), 2000 * 384 * 4);
    }
}
