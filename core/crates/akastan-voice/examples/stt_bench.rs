//! Mesure de la transcription locale : `cargo run --release -p akastan-voice --example stt_bench -- <modèle> <fichier.wav>…`
//! (WAV 16 kHz mono en flottants 32 bits, ex. `afconvert -f WAVE -d LEF32@16000 -c 1 in.aiff out.wav`).

fn read_wav(path: &str) -> Vec<f32> {
    let b = std::fs::read(path).expect("lecture");
    let i = b.windows(4).position(|w| w == b"data").expect("bloc data") + 8;
    b[i..].chunks_exact(4).map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect()
}

fn main() {
    tracing_subscriber::fmt().with_env_filter("warn").init();
    let args: Vec<String> = std::env::args().skip(1).collect();
    let w = akastan_voice::stt::Whisper::load(std::path::Path::new(&args[0])).expect("modèle");
    let _ = w.transcribe(&read_wav(&args[1]), ""); // chauffe (Metal)
    for f in &args[1..] {
        let a = read_wav(f);
        let mut best = u128::MAX;
        let mut text = String::new();
        for _ in 0..3 {
            let t = std::time::Instant::now();
            text = w.transcribe(&a, if std::env::var("BENCH_NOPROMPT").is_ok() { "" } else { akastan_voice::home::STT_PROMPT }).unwrap_or_default();
            best = best.min(t.elapsed().as_millis());
        }
        println!("{f} ({:.1} s) : {best} ms — {text}", a.len() as f32 / 16000.0);
    }
}
