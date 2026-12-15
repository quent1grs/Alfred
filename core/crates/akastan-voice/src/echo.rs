//! Annulation de l'écho du Mac au repos : le son des vidéos et de la musique, sorti des haut-parleurs, est retiré du
//! micro **avant** tout le reste (détection de voix, mot « Alfred », empreinte, transcription).
//!
//! Au repos, le traitement de la voix de macOS (`VoiceProcessingIO`) reste coupé : il baisserait le volume du Mac.
//! La référence est donc le son du système lui-même, lu par ScreenCaptureKit (autorisation « Enregistrement de
//! l'écran », déjà accordée à Alfred pour la lecture d'écran), mono 16 kHz, sans image utile. L'annuleur est AEC3
//! de WebRTC, en Rust pur (`sonora`, BSD-3), qui estime seul le retard entre le haut-parleur et le micro.
//!
//! Contourné : au casque (aucun son ne revient au micro), pendant une conversation ou quand Alfred parle (le
//! traitement de la voix de macOS s'en charge), et quand le Mac est silencieux depuis 2 s (rien à retirer, aucun
//! calcul). Coût mesuré : voir le test `aec_cost`.
//!
//! Limite : macOS affiche l'indicateur d'enregistrement de l'écran tant que la capture du son tourne.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use sonora::config::EchoCanceller;
use sonora::{AudioProcessing, Config, StreamConfig};

const RATE: usize = 16_000;
/// Trame de l'annuleur : 10 ms.
const FRAME: usize = RATE / 100;
/// Référence gardée d'avance au plus (le reste est jeté) : 0,5 s.
const MAX_AHEAD: usize = RATE / 2;
/// Niveau sous lequel le son du système compte comme silence (≈ -66 dBFS).
const SILENT: f32 = 5e-4;
/// Silence du système avant de contourner l'annuleur.
const IDLE: Duration = Duration::from_secs(2);

/// Son du système reçu (16 kHz mono), partagé avec le fil de ScreenCaptureKit.
pub type Reference = Arc<Mutex<VecDeque<f32>>>;

/// État affiché dans Alfred Medic.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    /// Son du système indisponible (autorisation refusée, autre système que macOS).
    Unavailable,
    /// Casque : aucun écho possible.
    Headset,
    /// Conversation ou Alfred qui parle : macOS annule l'écho.
    Voice,
    /// Mac silencieux : rien à retirer.
    Idle,
    /// Écho du Mac retiré.
    Active,
}

impl State {
    pub fn label(self) -> &'static str {
        match self {
            State::Unavailable => "indisponible",
            State::Headset => "contourné (casque)",
            State::Voice => "contourné (traitement de la voix du Mac)",
            State::Idle => "en veille (Mac silencieux)",
            State::Active => "actif",
        }
    }
}

/// L'annuleur et sa référence.
pub struct SystemEcho {
    apm: AudioProcessing,
    reference: Reference,
    /// Micro en attente d'une trame complète.
    pending: Vec<f32>,
    /// Dernier instant où le système a fait du bruit.
    last_sound: Option<Instant>,
    pub state: State,
    /// Énergie du micro et de la sortie quand l'annuleur travaille (moyennes glissantes) : atténuation mesurée.
    energy_in: f32,
    energy_out: f32,
}

fn apm() -> AudioProcessing {
    let config = Config { echo_canceller: Some(EchoCanceller::default()), ..Default::default() };
    let mut apm = AudioProcessing::builder().config(config).capture_config(StreamConfig::new(RATE as u32, 1)).render_config(StreamConfig::new(RATE as u32, 1)).build();
    // retard du système vers le micro : AEC3 l'affine seul ; point de départ ≈ tampon de sortie + entrée du Mac
    let _ = apm.set_stream_delay_ms(40);
    apm
}

fn rms(a: &[f32]) -> f32 {
    (a.iter().map(|x| x * x).sum::<f32>() / a.len().max(1) as f32).sqrt()
}

impl SystemEcho {
    pub fn new(reference: Reference) -> Self {
        Self { apm: apm(), reference, pending: Vec::new(), last_sound: None, state: State::Idle, energy_in: 0.0, energy_out: 0.0 }
    }

    /// Atténuation de l'écho (ERLE, dB) : énergie du micro sur celle de la sortie quand le Mac joue du son (filtre
    /// linéaire et suppression d'AEC3 ensemble ; la voix de Monsieur, rare face à la musique, compte à peine).
    pub fn erle(&self) -> Option<f32> {
        (self.energy_out > 0.0 && self.energy_in > 0.0).then(|| 10.0 * (self.energy_in / self.energy_out.max(1e-12)).log10())
    }

    /// Prend 10 ms de référence (silence si elle manque), en jetant l'avance excessive.
    fn take_reference(&mut self) -> [f32; FRAME] {
        let mut q = self.reference.lock().unwrap();
        if q.len() > MAX_AHEAD {
            let drop = q.len() - MAX_AHEAD / 4;
            q.drain(..drop);
        }
        let mut out = [0f32; FRAME];
        for v in out.iter_mut() {
            match q.pop_front() {
                Some(s) => *v = s,
                None => break,
            }
        }
        out
    }

    /// Vide la référence sans traiter (contournement) : elle ne doit pas prendre de retard.
    fn drain_reference(&mut self) {
        let mut q = self.reference.lock().unwrap();
        if let Some(last) = q.iter().rev().take(RATE / 10).map(|x| x.abs()).reduce(f32::max)
            && last > SILENT
        {
            self.last_sound = Some(Instant::now());
        }
        q.clear();
    }

    /// Un bloc du micro : le bloc sans l'écho du Mac (peut-être plus court, le reste attend la trame suivante).
    /// `bypass` : casque ou traitement de la voix de macOS actif.
    pub fn process(&mut self, mic: Vec<f32>, bypass: Option<State>) -> Vec<f32> {
        if let Some(why) = bypass {
            self.state = why;
            self.drain_reference();
            let mut out = std::mem::take(&mut self.pending);
            out.extend(mic);
            return out;
        }
        self.pending.extend(mic);
        let frames = self.pending.len() / FRAME;
        let mut out = Vec::with_capacity(frames * FRAME);
        for i in 0..frames {
            let reference = self.take_reference();
            if rms(&reference) > SILENT {
                self.last_sound = Some(Instant::now());
            }
            let mic = &self.pending[i * FRAME..(i + 1) * FRAME];
            if self.last_sound.is_none_or(|t| t.elapsed() > IDLE) {
                self.state = State::Idle;
                out.extend_from_slice(mic);
                continue;
            }
            self.state = State::Active;
            let mut r_out = [0f32; FRAME];
            let _ = self.apm.process_render_f32(&[&reference], &mut [&mut r_out]);
            let mut c_out = [0f32; FRAME];
            if self.apm.process_capture_f32(&[mic], &mut [&mut c_out]).is_ok() {
                let e = |a: &[f32]| a.iter().map(|x| x * x).sum::<f32>();
                self.energy_in = self.energy_in * 0.995 + e(mic);
                self.energy_out = self.energy_out * 0.995 + e(&c_out);
                out.extend_from_slice(&c_out);
            } else {
                out.extend_from_slice(mic);
            }
        }
        self.pending.drain(..frames * FRAME);
        out
    }

    /// Le son du système passe-t-il en ce moment (vidéo, musique) ? Sert à assouplir le mot « Alfred ».
    pub fn playing(&self) -> bool {
        self.state == State::Active
    }
}

/// Capture du son du système par ScreenCaptureKit, mono 16 kHz : un flux vidéo minuscule (2 × 2, une image par
/// seconde au plus) que personne ne lit, et le son, versé dans la référence.
#[cfg(target_os = "macos")]
pub struct SystemAudio {
    stream: screencapturekit::prelude::SCStream,
}

#[cfg(target_os = "macos")]
impl SystemAudio {
    pub fn start(reference: Reference) -> crate::Result<Self> {
        use screencapturekit::prelude::*;
        let err = |e: SCError| crate::Error::Audio(format!("son du système : {e}"));
        let content = SCShareableContent::get().map_err(err)?;
        let display = content.displays().into_iter().next().ok_or_else(|| crate::Error::Audio("son du système : aucun écran".into()))?;
        let filter = SCContentFilter::create().with_display(&display).with_excluding_windows(&[]).build().map_err(err)?;
        let config = SCStreamConfiguration::new()
            .with_width(2)
            .with_height(2)
            .with_minimum_frame_interval(&CMTime::new(1, 1))
            .with_queue_depth(3)
            .with_shows_cursor(false)
            .with_captures_audio(true)
            .with_sample_rate(RATE as i32)
            .with_channel_count(1)
            // la voix d'Alfred aussi : retirée si macOS ne traite pas la voix
            .with_excludes_current_process_audio(false);
        let mut stream = SCStream::new(&filter, &config).map_err(err)?;
        stream
            .add_output_handler(
                move |sample: CMSampleBuffer, kind: SCStreamOutputType| {
                    if kind != SCStreamOutputType::Audio {
                        return;
                    }
                    let Ok(list) = sample.audio_buffer_list() else { return };
                    let Some(buf) = list.buffer(0) else { return };
                    let pcm = buf.data().as_chunks::<4>().0.iter().map(|b| f32::from_ne_bytes(*b));
                    let mut q = reference.lock().unwrap();
                    q.extend(pcm);
                    if q.len() > RATE * 2 {
                        let drop = q.len() - RATE;
                        q.drain(..drop);
                    }
                },
                SCStreamOutputType::Audio,
            )
            .map_err(err)?;
        stream.start_capture().map_err(err)?;
        Ok(Self { stream })
    }
}

#[cfg(target_os = "macos")]
impl Drop for SystemAudio {
    fn drop(&mut self) {
        let _ = self.stream.stop_capture();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Bruit déterministe (la « musique » du Mac).
    fn noise(n: usize, seed: u32) -> Vec<f32> {
        let mut x = seed;
        (0..n)
            .map(|_| {
                x ^= x << 13;
                x ^= x >> 17;
                x ^= x << 5;
                (x as f32 / u32::MAX as f32 - 0.5) * 0.4
            })
            .collect()
    }

    /// La référence retardée et atténuée entre dans le micro : l'annuleur la retire nettement après convergence.
    #[test]
    fn removes_the_mac_sound_from_the_mic() {
        let reference: Reference = Arc::default();
        let mut aec = SystemEcho::new(reference.clone());
        let music = noise(RATE * 6, 7);
        let delay = RATE * 30 / 1000; // 30 ms entre le haut-parleur et le micro
        let (mut before, mut after) = (0f32, 0f32);
        for (k, chunk) in music.chunks(512).enumerate() {
            reference.lock().unwrap().extend(chunk.iter().copied());
            let start = k * 512;
            let mic: Vec<f32> = (start..start + chunk.len()).map(|i| if i >= delay { music[i - delay] * 0.5 } else { 0.0 }).collect();
            let out = aec.process(mic.clone(), None);
            if start > RATE * 4 {
                before += mic.iter().map(|x| x * x).sum::<f32>();
                after += out.iter().map(|x| x * x).sum::<f32>();
            }
        }
        let db = 10.0 * (before / after.max(1e-12)).log10();
        assert_eq!(aec.state, State::Active);
        assert!(aec.erle().is_some_and(|e| e > 10.0), "atténuation affichée : {:?}", aec.erle());
        assert!(db > 10.0, "écho retiré de {db:.1} dB seulement");
    }

    /// Mac silencieux, casque ou conversation : le son du micro passe tel quel, sans calcul.
    #[test]
    fn bypass_keeps_the_mic_untouched() {
        let reference: Reference = Arc::default();
        let mut aec = SystemEcho::new(reference.clone());
        let voice = noise(1600, 3);
        assert_eq!(aec.process(voice.clone(), None), voice, "Mac silencieux");
        assert_eq!(aec.state, State::Idle);
        reference.lock().unwrap().extend(noise(1600, 9));
        assert_eq!(aec.process(voice.clone(), Some(State::Headset)), voice);
        assert_eq!(aec.state, State::Headset);
        assert!(reference.lock().unwrap().is_empty(), "référence vidée : pas de retard accumulé");
        // le bloc incomplet n'est jamais perdu
        let mut aec = SystemEcho::new(Arc::default());
        let a = aec.process(vec![0.1; 250], None);
        let b = aec.process(vec![0.2; 70], None);
        assert_eq!(a.len() + b.len(), 320);
    }

    /// Coût de l'annuleur : temps de calcul pour 10 s de son (doit rester très en dessous du temps réel).
    #[test]
    #[ignore]
    fn aec_cost() {
        let reference: Reference = Arc::default();
        let mut aec = SystemEcho::new(reference.clone());
        let music = noise(RATE * 10, 5);
        let t = Instant::now();
        for chunk in music.chunks(512) {
            reference.lock().unwrap().extend(chunk.iter().copied());
            aec.process(chunk.iter().map(|x| x * 0.5).collect(), None);
        }
        eprintln!("10 s de son en {:?} ({:.1} % d'un cœur), ERLE {:?}", t.elapsed(), t.elapsed().as_secs_f32() * 10.0, aec.erle());
    }
}
