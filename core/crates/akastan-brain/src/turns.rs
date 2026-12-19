//! Boucle d'outils commune aux sessions par API (Anthropic, OpenAI et compatibles) : un tour du modèle, ses
//! outils, et ainsi de suite, avec deux garanties :
//!
//! - **jamais muet** : à la limite de tours, un dernier tour demande au modèle de conclure avec ce qu'il a, sans
//!   nouvel outil ; s'il ne dit toujours rien, une phrase de repli part ;
//! - **interruptible** : un « Stop » de Monsieur coupe l'outil en cours au lieu d'attendre sa fin.

use akastan_core::llm::{Message, ToolCall};
use async_trait::async_trait;
use serde_json::json;
use tokio::sync::mpsc::UnboundedSender;
use tokio_util::sync::CancellationToken;

use crate::Result;
use crate::tools::ToolBox;

/// Tours d'outils avant le tour de conclusion.
pub const MAX_TOOL_ROUNDS: usize = 6;

/// Consigne du tour de conclusion.
pub const WRAP_UP: &str = "[Note interne d'Akastan, pas une phrase de Monsieur] Limite d'outils atteinte : n'appelle plus aucun outil. Conclus maintenant pour Monsieur, en une ou deux phrases, avec ce que tu sais déjà ; dis simplement ce qui reste à faire.";

/// Dit à Monsieur si le modèle n'a rien dit au tour de conclusion.
pub const FALLBACK: &str = "Je n'ai pas pu aller au bout, Monsieur : c'était plus long que prévu. Voulez-vous que je reprenne autrement ?";

/// Une session par API, vue par la boucle d'outils.
#[async_trait]
pub(crate) trait Rounds: Send {
    /// Un tour du modèle : texte transmis au fil de l'eau, appels d'outils rendus à la fin.
    async fn round(&self, out: &UnboundedSender<String>, cancel: &CancellationToken) -> Result<(String, Vec<ToolCall>)>;
    fn history(&mut self) -> &mut Vec<Message>;
    fn tools(&self) -> &ToolBox;
}

/// Un tour de conversation complet : la phrase de Monsieur, puis les tours du modèle et de ses outils.
pub(crate) async fn say<S: Rounds>(s: &mut S, user: &str, out: &UnboundedSender<String>, cancel: &CancellationToken) -> Result<()> {
    s.history().push(Message::user(user));
    for round in 0..=MAX_TOOL_ROUNDS {
        let last = round == MAX_TOOL_ROUNDS;
        if last {
            tracing::info!(tours = MAX_TOOL_ROUNDS, "limite d'outils atteinte : tour de conclusion");
            s.history().push(Message::user(WRAP_UP));
        }
        let (text, calls) = s.round(out, cancel).await?;
        if last || calls.is_empty() || cancel.is_cancelled() {
            // appels non exécutés : jamais gardés dans l'historique (un appel sans résultat casse le tour suivant)
            let silent = text.trim().is_empty();
            s.history().push(Message::new("assistant", text));
            if last && silent && !cancel.is_cancelled() {
                let _ = out.send(FALLBACK.to_string());
                s.history().push(Message::new("assistant", FALLBACK));
            }
            return Ok(());
        }
        s.history().push(Message { tool_calls: calls.clone(), ..Message::new("assistant", text) });
        let results = run_calls(s.tools(), &calls, cancel).await;
        for (c, result) in calls.iter().zip(results) {
            s.history().push(Message::tool(&c.id, result.to_string()));
        }
        if cancel.is_cancelled() || s.tools().ended() {
            return Ok(());
        }
    }
    Ok(())
}

/// Les appels d'un tour, résultats dans l'ordre des appels. Les lectures qui se suivent partent ensemble (agenda +
/// météo : le temps de la plus lente, pas la somme) ; une écriture attend la fin de tout ce qui la précède et passe
/// seule, dans son ordre. « Stop » : les outils en cours sont abandonnés, chaque appel reçoit quand même un résultat.
pub(crate) async fn run_calls(tools: &ToolBox, calls: &[ToolCall], cancel: &CancellationToken) -> Vec<serde_json::Value> {
    let one = |c: &ToolCall| {
        let args = serde_json::from_str(&c.arguments).unwrap_or(json!({}));
        let name = c.name.clone();
        async move {
            tokio::select! {
                biased;
                _ = cancel.cancelled() => json!({"erreur": "interrompu par Monsieur"}),
                r = tools.call(&name, args) => r,
            }
        }
    };
    let mut out = Vec::with_capacity(calls.len());
    let mut i = 0;
    while i < calls.len() {
        // par la passerelle, c'est l'outil appelé qui décide
        let reads = calls[i..].iter().take_while(|c| tools.is_read_only_call(&c.name, &serde_json::from_str(&c.arguments).unwrap_or(json!({})))).count();
        if reads > 1 {
            out.extend(futures_util::future::join_all(calls[i..i + reads].iter().map(one)).await);
            i += reads;
        } else {
            out.push(one(&calls[i]).await);
            i += 1;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;
    use std::time::Duration;

    use super::*;
    use crate::tools::Tool;

    /// Modèle qui appelle toujours un outil (et ne dit rien) : il ne s'arrête jamais de lui-même.
    struct Greedy {
        history: Vec<Message>,
        tools: ToolBox,
        rounds: Mutex<usize>,
        speaks_at_the_end: bool,
    }

    #[async_trait]
    impl Rounds for Greedy {
        async fn round(&self, _: &UnboundedSender<String>, _: &CancellationToken) -> Result<(String, Vec<ToolCall>)> {
            let n = {
                let mut r = self.rounds.lock().unwrap();
                *r += 1;
                *r
            };
            let wrapping = self.history.last().is_some_and(|m| m.content == WRAP_UP);
            let text = if wrapping && self.speaks_at_the_end { "Voici ce que j'ai trouvé." } else { "" };
            Ok((text.into(), vec![ToolCall { id: format!("c{n}"), name: "lent".into(), arguments: "{}".into() }]))
        }
        fn history(&mut self) -> &mut Vec<Message> {
            &mut self.history
        }
        fn tools(&self) -> &ToolBox {
            &self.tools
        }
    }

    fn greedy(tool_ms: u64, speaks_at_the_end: bool) -> Greedy {
        let tool = Tool::new("lent", "outil", json!({"type": "object"}), move |_, _| async move {
            tokio::time::sleep(Duration::from_millis(tool_ms)).await;
            json!({"ok": true})
        });
        Greedy { history: vec![], tools: ToolBox::new(vec![tool]), rounds: Mutex::new(0), speaks_at_the_end }
    }

    /// Limite atteinte : un tour de conclusion, ses appels ignorés, et Alfred dit quelque chose.
    #[tokio::test]
    async fn never_silent_after_the_last_tool_round() {
        for speaks in [true, false] {
            let mut s = greedy(0, speaks);
            let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
            say(&mut s, "cherche partout", &tx, &CancellationToken::new()).await.unwrap();
            assert_eq!(*s.rounds.lock().unwrap(), MAX_TOOL_ROUNDS + 1, "6 tours d'outils puis 1 de conclusion");
            let said: String = std::iter::from_fn(|| rx.try_recv().ok()).collect();
            if speaks {
                assert!(said.is_empty(), "le modèle a conclu lui-même (son texte part par son propre flux)");
                assert_eq!(s.history.last().unwrap().content, "Voici ce que j'ai trouvé.");
            } else {
                assert_eq!(said, FALLBACK);
            }
            // historique valide : chaque appel gardé a son résultat, aucun appel du tour de conclusion
            let calls: usize = s.history.iter().map(|m| m.tool_calls.len()).sum();
            let results = s.history.iter().filter(|m| m.role == "tool").count();
            assert_eq!((calls, results), (MAX_TOOL_ROUNDS, MAX_TOOL_ROUNDS));
        }
    }

    /// Deux lectures de 150 ms : ~150 ms ensemble ; une écriture entre deux lectures garde sa place.
    #[tokio::test]
    async fn reads_run_together_writes_keep_their_order() {
        let log = std::sync::Arc::new(Mutex::new(Vec::<String>::new()));
        let tool = |name: &'static str, ro: bool| {
            let log = log.clone();
            let t = Tool::new(name, "", json!({"type": "object"}), move |_, _| {
                let log = log.clone();
                async move {
                    log.lock().unwrap().push(format!("{name}+"));
                    tokio::time::sleep(Duration::from_millis(150)).await;
                    log.lock().unwrap().push(format!("{name}-"));
                    json!({"de": name})
                }
            });
            if ro { t.read_only() } else { t }
        };
        let tb = ToolBox::new(vec![tool("agenda", true), tool("meteo", true), tool("ecrire", false), tool("noter", false)]);
        let call = |n: &str| ToolCall { id: n.into(), name: n.into(), arguments: "{}".into() };
        let cancel = CancellationToken::new();

        let t = std::time::Instant::now();
        let r = run_calls(&tb, &[call("agenda"), call("meteo")], &cancel).await;
        let took = t.elapsed();
        assert!(took < Duration::from_millis(260), "lectures en parallèle : {took:?}");
        assert_eq!((r[0]["de"].as_str(), r[1]["de"].as_str()), (Some("agenda"), Some("meteo")), "résultats dans l'ordre des appels");

        log.lock().unwrap().clear();
        let t = std::time::Instant::now();
        let r = run_calls(&tb, &[call("agenda"), call("ecrire"), call("noter"), call("meteo")], &cancel).await;
        assert!(t.elapsed() >= Duration::from_millis(590), "rien en parallèle autour des écritures : {:?}", t.elapsed());
        assert_eq!(log.lock().unwrap().join(" "), "agenda+ agenda- ecrire+ ecrire- noter+ noter- meteo+ meteo-");
        assert_eq!(r.iter().map(|v| v["de"].as_str().unwrap()).collect::<Vec<_>>(), ["agenda", "ecrire", "noter", "meteo"]);
    }

    /// « Stop » pendant un outil de 10 s : la boucle s'arrête tout de suite, l'appel a un résultat.
    #[tokio::test]
    async fn stop_cuts_a_running_tool() {
        let mut s = greedy(10_000, true);
        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        let cancel = CancellationToken::new();
        let c = cancel.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(100)).await;
            c.cancel();
        });
        let t = std::time::Instant::now();
        say(&mut s, "cherche", &tx, &cancel).await.unwrap();
        assert!(t.elapsed() < Duration::from_secs(2), "coupé en {:?}", t.elapsed());
        assert_eq!(*s.rounds.lock().unwrap(), 1);
        assert!(s.history.last().unwrap().content.contains("interrompu"));
    }
}
