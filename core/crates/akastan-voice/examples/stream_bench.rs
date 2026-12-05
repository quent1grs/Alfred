//! Transcription anticipée, mesurée sans micro : la phrase est jouée en temps réel dans le découpeur (Silero + Smart
//! Turn), puis on mesure l'attente entre la fin de phrase et le texte, avec et sans anticipation.
//! `cargo run --release -p akastan-voice --example stream_bench -- <whisper> <silero> <fichier.wav>…`

use std::sync::Arc;

fn read_wav(path: &str) -> Vec<f32> {
    let b = std::fs::read(path).expect("lecture");
    let i = b.windows(4).position(|w| w == b"data").expect("bloc data") + 8;
    b[i..].chunks_exact(4).map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect()
}

#[tokio::main]
async fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let w = Arc::new(akastan_voice::stt::Whisper::load(std::path::Path::new(&args[0])).expect("whisper"));
    let turn = akastan_voice::models::turn().await;
    let prompt = akastan_voice::home::STT_PROMPT;
    let _ = w.transcribe(&read_wav(&args[2]), prompt);
    for early_on in [false, true] {
        for f in &args[2..] {
            let mut audio = read_wav(f);
            audio.extend(std::iter::repeat_n(0.0, 16000 * 3));
            let mut seg = akastan_voice::home::Segmenter::new(akastan_voice::stt::Vad::load(std::path::Path::new(&args[1])).expect("vad")).with_turn(turn.clone());
            seg.pauses = true;
            seg.set_patience(akastan_voice::home::PATIENCE);
            let mut early: Option<(usize, tokio::task::JoinHandle<String>)> = None;
            let mut pauses = 0;
            for block in audio.chunks(512) {
                tokio::time::sleep(std::time::Duration::from_millis(32)).await;
                match seg.push(block) {
                    akastan_voice::home::Seg::Started => early = None,
                    akastan_voice::home::Seg::Pause(so_far) => {
                        pauses += 1;
                        if early_on && early.as_ref().is_none_or(|e| e.1.is_finished()) {
                            let (w, len) = (w.clone(), so_far.len());
                            early = Some((len, tokio::task::spawn_blocking(move || w.transcribe(&so_far, prompt).unwrap_or_default())));
                        }
                    }
                    akastan_voice::home::Seg::Done(rec) => {
                        let t0 = std::time::Instant::now();
                        let (how, text) = match early.take().filter(|e| e.0 >= seg.voice_len()) {
                            Some(e) => ("anticipée", e.1.await.unwrap_or_default()),
                            None => {
                                let w = w.clone();
                                ("complète", tokio::task::spawn_blocking(move || w.transcribe(&rec, prompt).unwrap_or_default()).await.unwrap_or_default())
                            }
                        };
                        let name = std::path::Path::new(f).file_name().unwrap().to_string_lossy();
                        println!("{name} [{how}, {pauses} pauses] attente {} ms — {text}", t0.elapsed().as_millis());
                        break;
                    }
                    _ => {}
                }
            }
        }
    }
}
