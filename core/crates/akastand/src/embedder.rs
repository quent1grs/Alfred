//! Plongements de la mémoire (recherche par le sens, voir `akastan_core::blocks::search`) :
//! paraphrase-multilingual-MiniLM-L12-v2 (sentence-transformers, licence Apache-2.0 ; export ONNX int8 de Xenova,
//! révision figée), ≈ 113 Mo, 384 dimensions, sur le processeur par `tract` (Rust pur : même moteur que la voix,
//! sur Mac comme sur un serveur Linux sans écran). Choisi contre multilingual-e5-small sur le banc français
//! (`memory_search_bench`) : mêmes coût et taille, mais des paraphrases bien mieux reconnues (« voyage en Espagne »
//! → Séville : 0,69 contre un mauvais premier avec E5) et des scores bien séparés (requête hors sujet ≈ 0,2 à 0,4,
//! contre ≈ 0,8 partout avec E5). Le découpage en morceaux (SentencePiece Unigram de XLM-R, 250 002 morceaux) est
//! refait ici, identique à la référence. Aucun appel réseau après le téléchargement, jamais Ollama.

use std::collections::HashMap;
use std::path::Path;

use akastan_core::blocks::search::{Embedder, Kind, normalize};
use akastan_core::error::{Error, Result};
use akastan_voice::models::{Model, ensure};
use tract_onnx::prelude::*;
use unicode_normalization::UnicodeNormalization;

/// Nom enregistré avec chaque vecteur (`embed_model`) : changer de modèle ou de révision les fait recalculer.
pub const MODEL_ID: &str = "paraphrase-multilingual-minilm-l12-v2-int8@2c4055b";

/// Révision figée de l'export ONNX (Xenova/paraphrase-multilingual-MiniLM-L12-v2), fichiers vérifiés par leur
/// empreinte.
pub const ONNX: Model = Model {
    file: "paraphrase-multilingual-minilm-l12-v2/model_int8.onnx",
    url: "https://huggingface.co/Xenova/paraphrase-multilingual-MiniLM-L12-v2/resolve/2c4055b12046f11709e9df2c122e59ffbdc2f900/onnx/model_int8.onnx",
    min_bytes: 100_000_000,
    sha256: Some("d6ea442ff6a891daefed7c83b2f596fc5dc66bf697e4d006236f64f34bbcf4c8"),
};
pub const TOKENIZER: Model = Model {
    file: "paraphrase-multilingual-minilm-l12-v2/tokenizer.json",
    url: "https://huggingface.co/Xenova/paraphrase-multilingual-MiniLM-L12-v2/resolve/2c4055b12046f11709e9df2c122e59ffbdc2f900/tokenizer.json",
    min_bytes: 10_000_000,
    sha256: Some("b60b6b43406a48bf3638526314f3d232d97058bc93472ff2de930d43686fa441"),
};

/// Proximité minimale pour remonter par le sens seul, réglée sur le banc `memory_search_bench` : les bons
/// résultats y sont entre 0,46 et 0,69, une requête hors sujet reste sous 0,43.
pub const MIN_COSINE: f32 = 0.45;

/// Longueur maximale d'une entrée (morceaux, `<s>` et `</s>` compris).
const MAX_TOKENS: usize = 512;
const BOS: i64 = 0;
const EOS: i64 = 2;
/// Pénalité d'un caractère inconnu, sous le plus mauvais morceau (comme SentencePiece).
const UNK_PENALTY: f32 = 10.0;

/// SentencePiece Unigram de XLM-R : NFKC, espaces multiples réduits, « ▁ » devant chaque mot, puis découpage de
/// meilleur score (Viterbi) mot par mot.
pub struct Tokenizer {
    pieces: HashMap<String, (i64, f32)>,
    unk: i64,
    unk_score: f32,
    /// Morceau le plus long (caractères).
    longest: usize,
}

impl Tokenizer {
    pub fn load(path: &Path) -> Result<Self> {
        #[derive(serde::Deserialize)]
        struct File {
            model: Unigram,
        }
        #[derive(serde::Deserialize)]
        struct Unigram {
            vocab: Vec<(String, f64)>,
            unk_id: i64,
        }
        let raw = std::fs::read(path)?;
        let f: File = serde_json::from_slice(&raw).map_err(|e| Error::Other(format!("découpeur de la mémoire illisible : {e}")))?;
        let longest = f.model.vocab.iter().map(|(p, _)| p.chars().count()).max().unwrap_or(1);
        let min = f.model.vocab.iter().map(|(_, s)| *s as f32).fold(0f32, f32::min);
        // les morceaux spéciaux (<s>, </s>, <pad>, <unk>, <mask>) ne viennent jamais du texte
        let pieces = f.model.vocab.into_iter().enumerate().filter(|(_, (p, _))| !(p.starts_with('<') && p.ends_with('>'))).map(|(i, (p, s))| (p, (i as i64, s as f32))).collect();
        Ok(Self { pieces, unk: f.model.unk_id, unk_score: min - UNK_PENALTY, longest })
    }

    /// Identifiants de `text`, entourés de `<s>` et `</s>`, tronqués à [`MAX_TOKENS`].
    pub fn encode(&self, text: &str) -> Vec<i64> {
        let norm: String = text.nfkc().collect();
        let mut spaced = String::with_capacity(norm.len());
        for c in norm.chars().map(|c| if c.is_whitespace() { ' ' } else { c }) {
            // « {2,} » → « » (normaliseur du modèle)
            if c == ' ' && spaced.ends_with(' ') {
                continue;
            }
            spaced.push(c);
        }
        let mut ids = vec![BOS];
        for word in spaced.split(' ').filter(|w| !w.is_empty()) {
            self.viterbi(&format!("▁{word}"), &mut ids);
            if ids.len() >= MAX_TOKENS - 1 {
                break;
            }
        }
        ids.truncate(MAX_TOKENS - 1);
        ids.push(EOS);
        ids
    }

    fn viterbi(&self, word: &str, out: &mut Vec<i64>) {
        let offsets: Vec<usize> = word.char_indices().map(|(i, _)| i).chain(std::iter::once(word.len())).collect();
        let n = offsets.len() - 1;
        // meilleur score jusqu'à la position i, avec le morceau qui y mène (début, identifiant)
        let mut best: Vec<(f32, usize, i64)> = vec![(f32::NEG_INFINITY, 0, 0); n + 1];
        best[0].0 = 0.0;
        for i in 0..n {
            if best[i].0 == f32::NEG_INFINITY {
                continue;
            }
            let mut single = false;
            for len in 1..=self.longest.min(n - i) {
                if let Some(&(id, score)) = self.pieces.get(&word[offsets[i]..offsets[i + len]]) {
                    single |= len == 1;
                    let s = best[i].0 + score;
                    if s > best[i + len].0 {
                        best[i + len] = (s, i, id);
                    }
                }
            }
            if !single {
                let s = best[i].0 + self.unk_score;
                if s > best[i + 1].0 {
                    best[i + 1] = (s, i, self.unk);
                }
            }
        }
        let mut path = Vec::new();
        let mut i = n;
        while i > 0 {
            let (_, from, id) = best[i];
            // inconnus consécutifs fondus en un seul
            if !(id == self.unk && path.last() == Some(&self.unk)) {
                path.push(id);
            }
            i = from;
        }
        out.extend(path.into_iter().rev());
    }
}

/// Modèle de phrases : moyenne des états de sortie sur les morceaux, normalisée (L2), 384 dimensions.
pub struct Encoder {
    tokenizer: Tokenizer,
    plan: Arc<TypedRunnableModel>,
    /// Ordre des entrées du graphe : `input_ids`, `attention_mask`, `token_type_ids`.
    inputs: Vec<String>,
    /// Préfixes `query: ` / `passage: ` (modèles E5 ; pas celui-ci).
    prefixed: bool,
}

impl Encoder {
    pub fn load(onnx: &Path, tokenizer: &Path, prefixed: bool) -> Result<Self> {
        let err = |e: TractError| Error::Other(format!("modèle de la mémoire : {e}"));
        let mut model = tract_onnx::onnx().with_ignore_output_shapes(true).with_ignore_value_info(true).model_for_path(onnx).map_err(err)?;
        let seq = model.symbols.sym("S");
        let inputs: Vec<String> = model.input_outlets().map_err(err)?.iter().map(|o| model.node(o.node).name.clone()).collect();
        for i in 0..inputs.len() {
            model.set_input_fact(i, InferenceFact::dt_shape(i64::datum_type(), tvec![1.to_dim(), seq.to_dim()])).map_err(err)?;
        }
        let plan = model.into_optimized().map_err(err)?.into_runnable().map_err(err)?;
        Ok(Self { tokenizer: Tokenizer::load(tokenizer)?, plan, inputs, prefixed })
    }
}

impl Embedder for Encoder {
    fn model(&self) -> &str {
        MODEL_ID
    }

    fn min_cosine(&self) -> f32 {
        MIN_COSINE
    }

    fn embed(&self, text: &str, kind: Kind) -> Result<Vec<f32>> {
        let err = |e: TractError| Error::Other(format!("plongement : {e}"));
        let prefix = match kind {
            _ if !self.prefixed => "",
            Kind::Query => "query: ",
            Kind::Passage => "passage: ",
        };
        let ids = self.tokenizer.encode(&format!("{prefix}{}", text.trim()));
        let n = ids.len();
        let tensor = |v: Vec<i64>| -> Result<TValue> { Ok(tract_ndarray::Array2::from_shape_vec((1, n), v).map_err(|e| Error::Other(e.to_string()))?.into_tvalue()) };
        let inputs: TVec<TValue> = self
            .inputs
            .iter()
            .map(|name| match name.as_str() {
                "input_ids" => tensor(ids.clone()),
                "attention_mask" => tensor(vec![1; n]),
                _ => tensor(vec![0; n]),
            })
            .collect::<Result<_>>()?;
        let out = self.plan.run(inputs).map_err(err)?;
        let hidden = out[0].to_plain_array_view::<f32>().map_err(err)?;
        // [1, n, 384] : moyenne sur les morceaux (tous utiles, une seule phrase)
        let dims = hidden.shape().to_vec();
        let (len, dim) = (dims[1], dims[2]);
        let mut v = vec![0f32; dim];
        for t in 0..len {
            for (d, x) in v.iter_mut().enumerate() {
                *x += hidden[[0, t, d]];
            }
        }
        normalize(&mut v);
        Ok(v)
    }
}

/// Libéré après ce temps sans plongement : le modèle chargé coûte ≈ 300 Mo de mémoire vive (table des
/// 250 002 morceaux dépliée par `tract`), pour quelques recherches par jour.
pub const IDLE_RELEASE: std::time::Duration = std::time::Duration::from_secs(600);

/// Le modèle, chargé à la première demande (≈ 0,4 s) et libéré après [`IDLE_RELEASE`] sans usage.
pub struct OnDemand {
    onnx: std::path::PathBuf,
    tokenizer: std::path::PathBuf,
    slot: std::sync::Mutex<Option<std::sync::Arc<Encoder>>>,
    last: std::sync::Mutex<std::time::Instant>,
}

impl OnDemand {
    pub fn new(onnx: std::path::PathBuf, tokenizer: std::path::PathBuf) -> Self {
        Self { onnx, tokenizer, slot: Default::default(), last: std::sync::Mutex::new(std::time::Instant::now()) }
    }

    fn get(&self) -> Result<std::sync::Arc<Encoder>> {
        *self.last.lock().unwrap_or_else(|p| p.into_inner()) = std::time::Instant::now();
        let mut slot = self.slot.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(e) = slot.as_ref() {
            return Ok(e.clone());
        }
        let t = std::time::Instant::now();
        let e = std::sync::Arc::new(Encoder::load(&self.onnx, &self.tokenizer, false)?);
        tracing::info!(ms = t.elapsed().as_millis() as u64, "mémoire : modèle de recherche par le sens chargé");
        *slot = Some(e.clone());
        Ok(e)
    }

    /// Libère le modèle s'il n'a pas servi depuis `idle` ; `true` s'il était chargé.
    pub fn release_if_idle(&self, idle: std::time::Duration) -> bool {
        if self.last.lock().unwrap_or_else(|p| p.into_inner()).elapsed() < idle {
            return false;
        }
        let released = self.slot.lock().unwrap_or_else(|p| p.into_inner()).take().is_some();
        if released {
            tracing::info!("mémoire : modèle de recherche par le sens libéré (repos)");
        }
        released
    }
}

impl Embedder for OnDemand {
    fn model(&self) -> &str {
        MODEL_ID
    }

    fn min_cosine(&self) -> f32 {
        MIN_COSINE
    }

    fn embed(&self, text: &str, kind: Kind) -> Result<Vec<f32>> {
        self.get()?.embed(text, kind)
    }
}

static SHARED: tokio::sync::OnceCell<std::sync::Arc<OnDemand>> = tokio::sync::OnceCell::const_new();

/// Fichiers du modèle téléchargés si besoin (empreintes vérifiées) ; un seul modèle pour tous les profils, chargé
/// seulement quand il sert.
pub async fn shared() -> Result<std::sync::Arc<OnDemand>> {
    SHARED
        .get_or_try_init(|| async {
            let onnx = ensure(ONNX).await.map_err(|e| Error::Other(e.to_string()))?;
            let tok = ensure(TOKENIZER).await.map_err(|e| Error::Other(e.to_string()))?;
            let e = std::sync::Arc::new(OnDemand::new(onnx, tok));
            let idle = std::sync::Arc::downgrade(&e);
            tokio::spawn(async move {
                loop {
                    tokio::time::sleep(std::time::Duration::from_secs(60)).await;
                    let Some(e) = idle.upgrade() else { break };
                    e.release_if_idle(IDLE_RELEASE);
                }
            });
            Ok(e)
        })
        .await
        .cloned()
}

/// Indexation de la mémoire de cette base, pour la vie du noyau. Tant que le modèle manque (premier
/// téléchargement, hors ligne), la recherche reste en plein texte ; nouvel essai toutes les dix minutes.
pub fn spawn_indexer(db: akastan_core::store::Db) {
    tokio::spawn(async move {
        let e = loop {
            match shared().await {
                Ok(e) => break e,
                Err(err) => {
                    tracing::warn!(erreur = %err, "mémoire : modèle de recherche par le sens indisponible, plein texte seul");
                    tokio::time::sleep(std::time::Duration::from_secs(600)).await;
                }
            }
        };
        akastan_core::blocks::search::run_indexer(db, e).await;
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Dossier des fichiers du modèle pour les essais réels : `ALFRED_E5_DIR` (`model_int8.onnx`, `tokenizer.json`).
    /// `ALFRED_E5_PREFIX=1` : préfixes E5, pour comparer avec multilingual-e5-small.
    fn files() -> Option<(std::path::PathBuf, std::path::PathBuf)> {
        let dir = std::env::var("ALFRED_E5_DIR").ok().map(std::path::PathBuf::from)?;
        Some((dir.join("model_int8.onnx"), dir.join("tokenizer.json")))
    }

    /// Identifiants et vecteurs de référence (HF tokenizers + onnxruntime) : `ALFRED_E5_DIR=… cargo test -p akastand
    /// encoder_probe -- --ignored --nocapture`. `ALFRED_E5_DUMP=fichier.json` : identifiants et vecteurs à comparer.
    #[test]
    #[ignore]
    fn encoder_probe() {
        let (onnx, tok) = files().expect("ALFRED_E5_DIR");
        let t = std::time::Instant::now();
        let e = Encoder::load(&onnx, &tok, std::env::var("ALFRED_E5_PREFIX").is_ok_and(|v| v == "1")).unwrap();
        eprintln!("chargement {} ms, entrées {:?}", t.elapsed().as_millis(), e.inputs);
        for s in ["query: Bonjour le monde", "passage: Monsieur préfère le thé vert le matin.", "passage: J'apprends le C++ avec M. O'Connor — ½ café"] {
            eprintln!("{s} -> {:?}", e.tokenizer.encode(s));
        }
        let v = e.embed("Monsieur préfère le thé vert le matin.", Kind::Passage).unwrap();
        eprintln!("dim {} : {:?}", v.len(), &v[..6]);
        // pour la comparaison avec la référence : identifiants et vecteurs de quelques phrases
        if let Ok(out) = std::env::var("ALFRED_E5_DUMP") {
            let texts = ["Bonjour le monde", "Monsieur préfère le thé vert le matin.", "J'apprends le C++ avec M. O'Connor — ½ café", "Où est passé l'agenda de Léa ? 3,5 €, 12h30, ÉLECTION", "Ｆｕｌｌｗｉｄｔｈ ﬁ ligature, emoji 🎉, 日本語のテキスト", "boisson chaude"];
            let rows: Vec<serde_json::Value> = texts
                .iter()
                .map(|t| serde_json::json!({"text": t, "ids": e.tokenizer.encode(t), "vec": e.embed(t, Kind::Passage).unwrap()}))
                .collect();
            std::fs::write(out, serde_json::to_string(&rows).unwrap()).unwrap();
        }
    }

    /// Mémoire vive du processus (Ko), par `ps` : pour estimer le coût du modèle.
    fn rss_kb() -> u64 {
        let out = std::process::Command::new("ps").args(["-o", "rss=", "-p", &std::process::id().to_string()]).output().unwrap();
        String::from_utf8_lossy(&out.stdout).trim().parse().unwrap_or(0)
    }

    /// Banc français de la recherche hybride, sur le vrai modèle : `ALFRED_E5_DIR=… cargo test -p akastand --release
    /// memory_search_bench -- --ignored --nocapture`. Rappel, cosinus, mémoire, latence.
    #[tokio::test(flavor = "multi_thread")]
    #[ignore]
    async fn memory_search_bench() {
        use akastan_core::blocks::search::{index_pending, search, search_with};
        use akastan_core::notes::{NewNote, Notes};
        use akastan_core::store::Db;
        let (onnx, tok) = files().expect("ALFRED_E5_DIR");
        let before = rss_kb();
        let prefixed = std::env::var("ALFRED_E5_PREFIX").is_ok_and(|v| v == "1");
        let e = std::sync::Arc::new(Encoder::load(&onnx, &tok, prefixed).unwrap());
        e.embed("échauffement", Kind::Query).unwrap();
        let model_kb = rss_kb().saturating_sub(before);
        let db = Db::memory().unwrap();
        db.vectors().set_embedder(e.clone());
        let n = Notes::new(db.clone());
        let facts = [
            "Monsieur préfère le thé vert Kusmi le matin, jamais de café",
            "Claire, la sœur de Monsieur, est née le 12 mars",
            "Monsieur a commandé un MacBook Pro M5 livré en janvier",
            "Monsieur suit une formation en IA générative le jeudi soir",
            "Monsieur code en C++ et en Rust pour Akastan",
            "Monsieur joue au tennis le samedi matin au club de Caluire",
            "Le dentiste de Monsieur est le docteur O'Connor, rue Garibaldi",
            "Monsieur est allergique aux arachides",
            "Monsieur part à Séville du 3 au 7 mars avec Claire",
            "Le garage Renault de Villeurbanne révise la Clio de Monsieur",
            "Monsieur vote à l'école Jean Macé",
            "Monsieur écoute du jazz le soir, surtout Coltrane",
        ];
        for f in facts {
            n.add(f).await.unwrap();
        }
        let (lyon, _) = n.add("Monsieur habite à Lyon, quartier de la Croix-Rousse").await.unwrap();
        n.add_note(NewNote { replaces: Some(lyon.clone()), ..NewNote::new("Monsieur habite désormais à Paris, dans le 11e arrondissement") }).await.unwrap();
        let (forgotten, _) = n.add("Monsieur consulte un psychologue le mardi").await.unwrap();
        let t = std::time::Instant::now();
        let indexed = index_pending(&db).await.unwrap();
        let per_text = t.elapsed().as_millis() as f64 / indexed as f64;
        // requête, attendu (ou rien), historique
        let cases: [(&str, Option<&str>, bool); 17] = [
            ("Kusmi", Some("Kusmi"), false),
            ("O'Connor", Some("dentiste"), false),
            ("M5", Some("MacBook"), false),
            ("IA", Some("formation"), false),
            ("C++", Some("Rust"), false),
            ("boisson chaude", Some("thé vert"), false),
            ("déménager", Some("Paris"), false),
            ("où vit Monsieur", Some("Paris"), false),
            ("anniversaire de sa sœur", Some("12 mars"), false),
            ("sport du week-end", Some("tennis"), false),
            ("voiture entretien", Some("Clio"), false),
            ("musique préférée", Some("jazz"), false),
            ("voyage en Espagne", Some("Séville"), false),
            ("Croix-Rousse", Some("!Croix-Rousse"), false),
            ("Croix-Rousse", Some("Croix-Rousse"), true),
            ("recette de la pâte à crêpes", None, false),
            ("cours de la bourse de Tokyo", None, false),
        ];
        let mut ok = 0;
        for (q, want, history) in cases {
            let qv = e.embed(q, Kind::Query).unwrap();
            let near = db.vectors().nearest(&qv, history, -1.0, 100);
            let all: Vec<f32> = near.iter().map(|h| h.2).collect();
            let mean = all.iter().sum::<f32>() / all.len() as f32;
            let sd = (all.iter().map(|x| (x - mean).powi(2)).sum::<f32>() / all.len() as f32).sqrt();
            let notes_all = n.list_history().await.unwrap();
            let name = |id: &str| notes_all.iter().find(|x| x.id == id).map(|x| x.text.chars().take(28).collect::<String>()).unwrap_or_default();
            let scores: Vec<String> = near.iter().take(3).map(|(_, id, s)| format!("{s:.3} z{:.1} {}", (s - mean) / sd, name(id))).collect();
            eprintln!("    μ {mean:.3} σ {sd:.3}");
            let r = search_with(&db, q, history).await.unwrap();
            let top = r[0]["texte"].as_str().unwrap_or("(rien)").to_string();
            let good = match want {
                // fait remplacé : jamais par défaut (un autre résultat peut remonter)
                Some(w) if w.starts_with('!') => !r.as_array().unwrap().iter().any(|x| x["texte"].as_str().unwrap_or_default().contains(&w[1..])),
                Some(w) => top.contains(w),
                None => r.as_array().unwrap().is_empty(),
            };
            ok += good as usize;
            eprintln!("{} {q:30} cos {:?} → {top}", if good { "✓" } else { "✗" }, scores);
        }
        // oubli : ni plein texte, ni cache
        let qv = e.embed("psychologue", Kind::Query).unwrap();
        assert!(db.vectors().nearest(&qv, true, -1.0, 20).iter().any(|h| h.1 == forgotten));
        n.forget(&forgotten).await.unwrap();
        assert!(!db.vectors().nearest(&qv, true, -1.0, 20).iter().any(|h| h.1 == forgotten));
        assert!(search_with(&db, "psychologue", true).await.unwrap().as_array().unwrap().iter().all(|x| x["id"] != serde_json::json!(forgotten)));
        // latence : requête plongée puis 2 000 vecteurs (synthétiques autour des vrais)
        let mut seed = 11u64;
        let mut rnd = move || {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            (seed >> 33) as f32 / u32::MAX as f32 - 0.25
        };
        for i in 0..2000 {
            let mut x: Vec<f32> = (0..384).map(|_| rnd()).collect();
            normalize(&mut x);
            db.call(move |c| Ok(c.execute("INSERT INTO notes (id, text, created_at, valid_from, search_text, embedding, embed_model) VALUES (?1, ?2, 0, 0, ?2, ?3, ?4)", rusqlite::params![format!("s{i}"), format!("fait synthétique {i}"), akastan_core::blocks::search::to_blob(&x), MODEL_ID])?)).await.unwrap();
        }
        akastan_core::blocks::search::load_cache(&db).await.unwrap();
        let mut times: Vec<f64> = Vec::new();
        for q in ["boisson chaude", "où vit Monsieur", "sport du week-end", "voiture entretien", "Kusmi"].iter().cycle().take(60) {
            let t = std::time::Instant::now();
            search(&db, q).await.unwrap();
            times.push(t.elapsed().as_secs_f64() * 1000.0);
        }
        times.sort_by(f64::total_cmp);
        // chargé à la demande puis libéré au repos
        let lazy = OnDemand::new(onnx.clone(), tok.clone());
        let t = std::time::Instant::now();
        lazy.embed("première recherche du jour", Kind::Query).unwrap();
        let cold = t.elapsed().as_millis();
        assert!(!lazy.release_if_idle(std::time::Duration::from_secs(60)), "encore utile");
        assert!(lazy.release_if_idle(std::time::Duration::ZERO));
        eprintln!("premier plongement à froid (chargement compris) : {cold} ms");
        eprintln!(
            "\nrappel {ok}/{} · seuil {MIN_COSINE} · indexation {per_text:.0} ms/texte · {} vecteurs ({} Ko) · modèle ≈ {} Mo · recherche p50 {:.1} ms, p95 {:.1} ms",
            cases.len(),
            db.vectors().len(),
            db.vectors().bytes() / 1024,
            model_kb / 1024,
            times[times.len() / 2],
            times[times.len() * 95 / 100]
        );
        // « déménager » seul ne rapproche pas « habite désormais à Paris » : limite connue du modèle
        assert!(ok >= cases.len() - 1, "rappel {ok}/{}", cases.len());
    }
}
