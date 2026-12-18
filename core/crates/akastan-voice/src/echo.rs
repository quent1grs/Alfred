//! Annulation de l'écho du Mac au repos : le son des vidéos et de la musique, sorti des haut-parleurs, est retiré du
//! micro **avant** tout le reste (détection de voix, mot « Alfred », empreinte, transcription).
//!
//! Au repos, le traitement de la voix de macOS (`VoiceProcessingIO`) reste coupé : il baisserait le volume du Mac.
//! La référence est donc le son du système lui-même, en stéréo 16 kHz : tap Core Audio sur macOS 14.2 et plus
//! (voir [`crate::audio::tap`], autorisation « audio du système uniquement », sans indicateur d'écran), sinon
//! ScreenCaptureKit (autorisation « Enregistrement de l'écran »). L'annuleur est AEC3 de WebRTC, en Rust pur
//! (`sonora`, BSD-3), qui estime seul le retard entre le haut-parleur et le micro.
//!
//! Contourné : au casque (aucun son ne revient au micro), pendant une conversation ou quand Alfred parle (le
//! traitement de la voix de macOS s'en charge), et quand le Mac est silencieux depuis 2 s (rien à retirer, aucun
//! calcul). Coût mesuré : voir le test `aec_cost`.
//!
//! Limite (ScreenCaptureKit seulement, avant macOS 14.2) : l'indicateur d'enregistrement de l'écran reste affiché
//! tant que la capture du son tourne.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use sonora::config::{EchoCanceller, HighPassFilter};
use sonora::{AudioProcessing, Config, StreamConfig};

const RATE: usize = 16_000;
/// Trame de l'annuleur : 10 ms.
const FRAME: usize = RATE / 100;
/// Référence en attente au-delà de laquelle elle est jugée périmée (lecteur arrêté longtemps) : 0,5 s.
const MAX_AHEAD: usize = RATE / 2;
/// Avance de la référence sur le micro tolérée au départ : 30 ms. Au-delà, le son plus ancien que le bloc du micro
/// ne correspond à rien qu'il ait capté : retiré d'un coup.
const MAX_LEAD: usize = FRAME * 3;
/// Attente maximale du micro quand la référence est en retard : 140 ms (un lot du micro et un paquet du tap ; la
/// boucle ne se bloque plus sur Parakeet). Au-delà, la référence en attente montait à 200–300 ms et l'atténuation
/// retombait à 4–10 dB (16/12, 07:55). Une référence plus en retard passe en silence de référence, et l'avance
/// qu'elle laisse en rattrapant est retirée par la correction de dérive.
const MAX_WAIT: usize = FRAME * 14;
/// Niveau sous lequel le son du système compte comme silence (≈ -66 dBFS).
const SILENT: f32 = 5e-4;
/// Silence du système avant de contourner l'annuleur.
const IDLE: Duration = Duration::from_secs(2);
/// Niveau du son du Mac (RMS d'une trame de 10 ms, ≈ -46 dBFS) au-dessus duquel une vidéo ou une musique joue.
const PLAYING_RMS: f32 = 0.005;
/// Maintien de l'état « le Mac joue » après la dernière trame audible (pauses d'une vidéo, fins de phrase).
const PLAYING_HOLD: Duration = Duration::from_secs(1);
/// Dérive des horloges du tap et du micro (1 500 à 2 700 ppm mesurés le 16/12 : le tap livre 0,15 % d'échantillons
/// de plus). AEC3 ne suit pas un écho qui glisse (1 000 ppm suffisent à le faire tomber de 47 à 1 dB) ni des sauts
/// de 25 ms toutes les 2 à 6 s : la référence est lue au pas fractionnaire `ratio` (interpolation linéaire), réglé
/// par une boucle proportionnelle-intégrale sur l'avance de la référence, qui reste ainsi à sa valeur du départ.
/// L'avance est prise à son **maximum** sur chaque seconde de son (tap rattrapé : les paquets en retard ne font que
/// la diminuer) ; constantes de temps proportionnelle et intégrale, écart maximal du pas, et nombre de secondes
/// mesurées pour l'avance de départ.
const LOCK_WINDOW: f64 = 1.0;
const LOCK_P: f64 = 15.0;
const LOCK_I: f64 = 15.0;
const LOCK_MAX: f64 = 500e-6;
const LOCK_WARMUP: usize = 3;
/// Gigue de la boucle (16/12, 11:23 : `derive_ppm` de 906 à 1 910 en 2 s, `reference_ms` de 123 à 287) : une vraie
/// dérive d'horloge ne bouge pas de 1 000 ppm en 2 s. Une seconde où la boucle a pris plus de [`LOCK_GLITCH`] de
/// retard, ou dont l'avance s'écarte de plus de [`LOCK_SPIKE`] de la médiane des [`LOCK_MEDIAN`] dernières, ne
/// règle rien. La dérive apprise varie d'au plus
/// [`LOCK_STEP`] par seconde, la correction proportionnelle d'au plus [`LOCK_P_MAX`].
const LOCK_MEDIAN: usize = 5;
///
/// 17/12, 17:18 : le micro passe par `StreamResampler`, la fausse dérive de 3 900 ppm a disparu ; les blocages de
/// 80 à 140 ms du calcul d'empreinte faisaient encore injecter +667 / -717 ppm de correction. Seuil de gigue à
/// 60 ms, dérive bornée à ±500 ppm et apprise de 25 ppm par seconde au plus, correction proportionnelle ±200 ppm :
/// l'horloge de la référence reste quasi fixe.
const LOCK_GLITCH: usize = RATE * 60 / 1000;
const LOCK_SPIKE: f64 = RATE as f64 * 0.030;
const LOCK_STEP: f64 = 25e-6;
const LOCK_P_MAX: f64 = 200e-6;
/// Secondes ignorées après une reprise (départ, réalignement) avant toute mesure de l'avance : 17/12, 20:29:25,
/// l'avance visée avait été prise sur un pic de reprise (182 ms) et la dérive était partie en butée à -500 ppm.
const LOCK_SETTLE: f64 = 2.0;
/// Avance moyenne au-delà de laquelle la référence est réalignée d'un coup (démarrage lent, tap bloqué) : 250 ms.
const MAX_LAG: f64 = RATE as f64 / 4.0;
/// Période du relevé de l'annulation dans le journal, quand le Mac joue du son.
const REPORT_EVERY: Duration = Duration::from_secs(2);

/// Médiane (non vide).
fn median(v: &VecDeque<f64>) -> f64 {
    let mut s: Vec<f64> = v.iter().copied().collect();
    s.sort_by(f64::total_cmp);
    let n = s.len();
    if n % 2 == 1 { s[n / 2] } else { (s[n / 2 - 1] + s[n / 2]) / 2.0 }
}

/// Son du système reçu (16 kHz, trames stéréo gauche/droite ; une source mono est dupliquée), partagé avec le fil de
/// ScreenCaptureKit. Deux haut-parleurs arrivent au micro avec des retards et des gains différents : leur moyenne
/// mono n'est l'écho d'aucun des deux, et AEC3 plafonne (voir le test `stereo_reference_beats_its_mono_mix`).
pub type Reference = Arc<Mutex<VecDeque<[f32; 2]>>>;

/// Niveau d'une trame stéréo (plus forte des deux voies).
fn peak2(x: &[f32; 2]) -> f32 {
    x[0].abs().max(x[1].abs())
}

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
    /// Second annuleur, au suppresseur quasi neutre (voir [`gentle_config`]) : mêmes trames, sortie dans `gentle`.
    gentle_apm: AudioProcessing,
    /// Sortie douce, alignée échantillon pour échantillon sur celle de [`SystemEcho::process`] (à vider par
    /// l'appelant) : pour l'empreinte et Parakeet, jamais pour la détection de voix.
    pub gentle: Vec<f32>,
    reference: Reference,
    /// Micro en attente d'une trame complète.
    pending: Vec<f32>,
    /// Dernier instant où le système a fait du bruit.
    last_sound: Option<Instant>,
    /// Dernière trame de référence audible (vidéo, musique) : voir [`SystemEcho::cancelling`].
    last_playing: Option<Instant>,
    /// Lecture fractionnaire de la référence : position entre ses deux premiers échantillons, et pas appris (dérive
    /// des horloges, gardée d'une lecture à l'autre).
    phase: f64,
    drift: f64,
    /// Avance maximale de la référence sur la seconde en cours (échantillons) et son mesuré, dernière avance
    /// retenue, secondes mesurées depuis le départ, et avance visée (celle du départ).
    lead_max: f64,
    window: f64,
    lead_avg: Option<f64>,
    warm: usize,
    target: Option<f64>,
    /// Écart à l'avance visée (secondes) à la dernière fin de fenêtre.
    error: f64,
    /// Avances maximales des dernières secondes retenues (médiane), et plus grand retard de la boucle (micro en
    /// attente) sur la seconde en cours.
    leads: VecDeque<f64>,
    win_depth: usize,
    /// Son encore à ignorer depuis la reprise (secondes, voir [`LOCK_SETTLE`]).
    settle: f64,
    /// Référence jetée depuis le début (périmée ou dérive).
    stale_total: usize,
    pub state: State,
    /// Énergie du micro et de la sortie quand l'annuleur travaille (moyennes glissantes) : atténuation mesurée.
    energy_in: f32,
    energy_out: f32,
    /// Relevé périodique (journal) : niveaux du tap, du micro avant et après, profondeur de la référence.
    report: Report,
    /// Tampon du tap (lu par [`crate::home`]) : échantillons trouvés à la dernière lecture et jetés depuis le début.
    pub ring_depth: usize,
    pub ring_dropped: u64,
    /// Son du micro déjà capté mais pas encore remis (blocs en attente dans le canal quand la boucle a pris du
    /// retard) : compté dans l'avance de la référence, sinon un retard de calcul passerait pour un retard du tap.
    pub mic_backlog: usize,
    /// Capture de diagnostic (`ALFRED_DEBUG_AUDIO=1`) : micro avant annulation et référence lue, alignés sur chaque
    /// échantillon rendu par [`SystemEcho::process`] ; vidés par l'appelant.
    pub trace: Option<(Vec<f32>, Vec<f32>)>,
}

/// Cumuls sur [`REPORT_EVERY`].
#[derive(Default)]
struct Report {
    since: Option<Instant>,
    frames: usize,
    tap: f64,
    mic: f64,
    out: f64,
    depth_max: usize,
    stale: usize,
    /// Avance moyenne de la référence à la fin du relevé (ms) et pas de lecture.
    lead_ms: f64,
    ratio: f64,
    /// Échantillons du micro traités sans référence (tap en retard au-delà de [`MAX_WAIT`]).
    missing: usize,
    /// Dérive apprise (intégrale) et secondes écartées pour gigue.
    drift: f64,
    glitches: usize,
}

/// Réglage du second annuleur : suppresseur non linéaire quasi neutre (seuils de masquage très hauts), soit à peu
/// près la sortie du filtre linéaire seul (`sonora` ne l'expose pas). Banc d'essai sur les captures du 17/12
/// (`capture_bench`) : le réglage habituel hache « Alfred » en double parole (« Are you fred? », voix 5,25 ;
/// « Alfred. » mais voix 1,40), celui-ci rend « Alfred » sur les trois prises de Monsieur (voix 7,33 à 9,64), mais
/// ne retire que 7 à 13 dB de vidéo seule (16 à 24 avec le réglage habituel) : il ne sert qu'à juger le mot.
pub(crate) fn gentle_config() -> sonora::config::EchoCanceller3Config {
    let mut c = sonora::config::EchoCanceller3Config::default();
    for t in [&mut c.suppressor.normal_tuning, &mut c.suppressor.nearend_tuning] {
        t.mask_lf.enr_transparent = 100.0;
        t.mask_lf.enr_suppress = 200.0;
        t.mask_hf.enr_transparent = 100.0;
        t.mask_hf.enr_suppress = 200.0;
    }
    c
}

fn apm() -> AudioProcessing {
    apm_with(None)
}

/// L'annuleur avec un réglage d'AEC3 donné (`None` : celui par défaut).
fn apm_with(aec3: Option<sonora::config::EchoCanceller3Config>) -> AudioProcessing {
    // passe-haut explicite (AEC3 l'impose déjà par `enforce_high_pass_filtering`) : coupe les vibrations graves du
    // châssis avant l'annulation
    let config = Config { high_pass_filter: Some(HighPassFilter::default()), echo_canceller: Some(EchoCanceller::default()), ..Default::default() };
    let mut builder = AudioProcessing::builder().config(config).capture_config(StreamConfig::new(RATE as u32, 1)).render_config(StreamConfig::new(RATE as u32, 2));
    if let Some(c) = aec3 {
        builder = builder.echo_canceller3_config(c);
    }
    let mut apm = builder.build();
    // retard du système vers le micro : AEC3 l'affine seul ; point de départ ≈ tampon de sortie + entrée du Mac
    let _ = apm.set_stream_delay_ms(40);
    apm
}

impl SystemEcho {
    pub fn new(reference: Reference) -> Self {
        Self { apm: apm(), gentle_apm: apm_with(Some(gentle_config())), gentle: Vec::new(), reference, pending: Vec::new(), last_sound: None, last_playing: None, phase: 0.0, drift: 0.0, lead_max: f64::MIN, window: 0.0, lead_avg: None, warm: 0, target: None, error: 0.0, leads: VecDeque::new(), win_depth: 0, settle: LOCK_SETTLE, stale_total: 0, state: State::Idle, energy_in: 0.0, energy_out: 0.0, report: Report::default(), ring_depth: 0, ring_dropped: 0, mic_backlog: 0, trace: None }
    }

    /// Atténuation de l'écho (ERLE, dB) : énergie du micro sur celle de la sortie quand le Mac joue du son (filtre
    /// linéaire et suppression d'AEC3 ensemble ; la voix de Monsieur, rare face à la musique, compte à peine).
    pub fn erle(&self) -> Option<f32> {
        (self.energy_out > 0.0 && self.energy_in > 0.0).then(|| 10.0 * (self.energy_in / self.energy_out.max(1e-12)).log10())
    }

    /// Vide la référence sans traiter (contournement) : elle ne doit pas prendre de retard.
    fn drain_reference(&mut self) {
        let mut q = self.reference.lock().unwrap();
        if let Some(last) = q.iter().rev().take(RATE / 10).map(peak2).reduce(f32::max)
            && last > SILENT
        {
            self.last_sound = Some(Instant::now());
        }
        q.clear();
    }

    /// Un bloc du micro : le bloc sans l'écho du Mac (peut-être plus court, le reste attend la trame suivante).
    /// `bypass` : casque ou traitement de la voix de macOS actif.
    ///
    /// Le tap et le micro arrivent par lots (≈ 107 ms chacun). Chaque trame du micro est appariée à la trame de
    /// référence **du même instant**, en alternance stricte (une de référence, une du micro) : AEC3 n'accepte que
    /// quelques millisecondes de référence d'avance, et une référence en retard sur l'écho ne s'annule jamais.
    /// L'appariement suit l'ordre des échantillons : l'avance instantanée de la référence varie d'un lot entier
    /// selon la phase du tap et du micro, et ne dit rien du décalage. La dérive des horloges est suivie en continu
    /// (voir [`LOCK_WINDOW`]) : l'écho garde le même retard sur sa référence. Le micro attend au plus [`MAX_WAIT`] une
    /// référence en retard (au-delà, tap bloqué : silence de référence).
    pub fn process(&mut self, mic: Vec<f32>, bypass: Option<State>) -> Vec<f32> {
        if let Some(why) = bypass {
            self.state = why;
            // contourné (conversation, casque) : la dérive repart de zéro (le micro passe par `StreamResampler`,
            // il n'y a plus de vraie dérive à garder ; une valeur apprise sur une reprise ratée resterait en butée)
            self.drift = 0.0;
            self.drain_reference();
            self.energy_in = 0.0;
            self.energy_out = 0.0;
            let mut out = std::mem::take(&mut self.pending);
            out.extend(mic);
            if let Some((m, r)) = self.trace.as_mut() {
                m.extend_from_slice(&out);
                r.resize(r.len() + out.len(), 0.0);
            }
            self.gentle.extend_from_slice(&out);
            return out;
        }
        let heard = mic.len() as f64 / RATE as f64;
        self.pending.extend(mic);
        let reference = self.reference.clone();
        let mut q = reference.lock().unwrap();
        let depth = q.len();
        // référence attendue par le micro : le bloc en cours et les blocs encore dans le canal (boucle en retard,
        // par exemple pendant un avis de Parakeet) ; jeter la leur la mettrait en retard sur l'écho pour de bon
        let owed = self.pending.len() + self.mic_backlog;
        if depth > owed + MAX_AHEAD {
            // lecture arrêtée longtemps : seul le son récent compte
            let drop = depth - owed;
            q.drain(..drop);
            self.report.stale += drop;
            self.stale_total += drop;
            self.relock();
        }
        if q.iter().rev().take(RATE / 10).any(|x| peak2(x) > SILENT) {
            self.last_sound = Some(Instant::now());
        }
        let frames = self.pending.len() / FRAME;
        let mut out = Vec::with_capacity(frames * FRAME);
        if self.last_sound.is_none_or(|t| t.elapsed() > IDLE) {
            self.state = State::Idle;
            self.drift = 0.0;
            self.report = Report::default();
            self.energy_in = 0.0;
            self.energy_out = 0.0;
            q.clear();
            self.relock();
            out.extend_from_slice(&self.pending[..frames * FRAME]);
            self.pending.drain(..frames * FRAME);
            if let Some((m, r)) = self.trace.as_mut() {
                m.extend_from_slice(&out);
                r.resize(r.len() + out.len(), 0.0);
            }
            self.gentle.extend_from_slice(&out);
            return out;
        }
        let starting = self.state != State::Active;
        self.state = State::Active;
        // départ (après un silence ou un contournement) : référence alignée une fois sur le micro, le son plus
        // ancien que le bloc du micro ne correspond à rien qu'il ait capté
        let owed = (self.pending.len() + self.mic_backlog) as f64;
        let lead = q.len() as f64 - self.phase - owed;
        if starting {
            if lead > MAX_LEAD as f64 {
                self.skip(&mut q, (lead as usize).saturating_sub(FRAME));
            }
            self.relock();
        }
        // avance maximale sur la seconde (les lots du tap la font varier d'un lot vers le bas) et boucle de dérive
        let lead = q.len() as f64 - self.phase - owed;
        self.lead_max = self.lead_max.max(lead);
        // retard de la boucle sur la seconde (blocs du micro en attente) : au-delà de 160 ms, la mesure est faussée
        self.win_depth = self.win_depth.max(self.mic_backlog);
        self.window += heard;
        if self.window >= LOCK_WINDOW {
            let raw = self.lead_max;
            let span = self.window;
            let glitch = self.win_depth > LOCK_GLITCH;
            (self.lead_max, self.window, self.win_depth) = (f64::MIN, 0.0, 0);
            if raw > MAX_LAG {
                // retard installé (démarrage lent, tap bloqué) : retiré d'un coup, en gardant une trame
                self.skip(&mut q, (lead.max(0.0) as usize).saturating_sub(FRAME));
                self.relock();
            } else if self.settle > 0.0 {
                // reprise : l'avance n'est pas encore celle du régime établi
                self.settle -= span;
            } else if glitch || self.leads.len() >= LOCK_MEDIAN && (raw - median(&self.leads)).abs() > LOCK_SPIKE {
                // gigue de la boucle ou du tap : cette seconde ne dit rien de la dérive
                self.report.glitches += 1;
            } else {
                self.leads.push_back(raw);
                if self.leads.len() > LOCK_MEDIAN {
                    self.leads.pop_front();
                }
                // la médiane ne sert qu'à écarter la gigue : la boucle suit la mesure elle-même (une médiane la
                // retarderait de 2 à 3 s, et la boucle oscille)
                let m = raw;
                self.lead_avg = Some(m);
                self.warm += 1;
                // cible prise sur un pic (les dernières secondes s'en écartent toutes de plus de 30 ms) : reprise
                if let Some(t) = self.target
                    && self.leads.len() >= LOCK_WARMUP
                    && (median(&self.leads) - t).abs() > LOCK_SPIKE
                {
                    self.target = Some(median(&self.leads));
                }
                if let Some(t) = self.target {
                    self.error = (m - t) / RATE as f64;
                    let step = (self.error * span / (LOCK_P * LOCK_I)).clamp(-LOCK_STEP * span, LOCK_STEP * span);
                    self.drift = (self.drift + step).clamp(-LOCK_MAX, LOCK_MAX);
                } else if self.warm >= LOCK_WARMUP {
                    // médiane des secondes de départ : un pic isolé ne fixe jamais la cible
                    self.target = Some(median(&self.leads));
                }
            }
        }
        let ratio = (1.0 + self.drift + (self.error / LOCK_P).clamp(-LOCK_P_MAX, LOCK_P_MAX)).clamp(1.0 - LOCK_MAX, 1.0 + LOCK_MAX);
        (self.report.lead_ms, self.report.ratio, self.report.drift) = (self.lead_avg.unwrap_or(0.0) * 1000.0 / RATE as f64, ratio, self.drift);
        self.report.depth_max = self.report.depth_max.max(depth);
        // micro en avance sur la référence : il attend (au plus MAX_WAIT), sinon il passe avec une référence muette
        let available = ((q.len() as f64 - 1.0 - self.phase) / (FRAME as f64 * ratio)).max(0.0) as usize;
        let ready = available.max(frames.saturating_sub(MAX_WAIT / FRAME)).min(frames);
        let e = |a: &[f32]| a.iter().map(|x| x * x).sum::<f32>();
        let (mut tap, mut mic_e, mut out_e) = (0f64, 0f64, 0f64);
        for i in 0..ready {
            let (mut rl, mut rr) = ([0f32; FRAME], [0f32; FRAME]);
            for k in 0..FRAME {
                // lecture au pas fractionnaire : interpolation entre les deux premières trames, voie par voie
                let p = self.phase as f32;
                [rl[k], rr[k]] = match (q.front(), q.get(1)) {
                    (Some(a), Some(b)) => [a[0] + (b[0] - a[0]) * p, a[1] + (b[1] - a[1]) * p],
                    (Some(a), None) => *a,
                    _ => {
                        self.report.missing += 1;
                        [0.0; 2]
                    }
                };
                self.phase += ratio;
                while self.phase >= 1.0 {
                    self.phase -= 1.0;
                    if q.pop_front().is_none() {
                        self.phase = 0.0;
                        break;
                    }
                }
            }
            // niveau du son du Mac : moyenne des deux voies
            let r_e = (e(&rl) + e(&rr)) / 2.0;
            tap += r_e as f64;
            if r_e > PLAYING_RMS * PLAYING_RMS * FRAME as f32 {
                self.last_playing = Some(Instant::now());
            }
            let (mut ol, mut or) = ([0f32; FRAME], [0f32; FRAME]);
            let _ = self.apm.process_render_f32(&[&rl, &rr], &mut [&mut ol, &mut or]);
            let _ = self.gentle_apm.process_render_f32(&[&rl, &rr], &mut [&mut ol, &mut or]);
            let mic = &self.pending[i * FRAME..(i + 1) * FRAME];
            let mut g_out = [0f32; FRAME];
            match self.gentle_apm.process_capture_f32(&[mic], &mut [&mut g_out]) {
                Ok(()) => self.gentle.extend_from_slice(&g_out),
                Err(_) => self.gentle.extend_from_slice(mic),
            }
            if let Some((m, t)) = self.trace.as_mut() {
                m.extend_from_slice(mic);
                t.extend(rl.iter().zip(&rr).map(|(a, b)| (a + b) / 2.0));
            }
            let mut c_out = [0f32; FRAME];
            mic_e += e(mic) as f64;
            if self.apm.process_capture_f32(&[mic], &mut [&mut c_out]).is_ok() {
                self.energy_in = self.energy_in * 0.995 + e(mic);
                self.energy_out = self.energy_out * 0.995 + e(&c_out);
                out_e += e(&c_out) as f64;
                out.extend_from_slice(&c_out);
            } else {
                out_e += e(mic) as f64;
                out.extend_from_slice(mic);
            }
        }
        drop(q);
        self.pending.drain(..ready * FRAME);
        self.note(tap, mic_e, out_e, ready);
        out
    }

    /// Jette `n` échantillons de référence (périmés) et les compte.
    fn skip(&mut self, q: &mut VecDeque<[f32; 2]>, n: usize) {
        let n = n.min(q.len());
        q.drain(..n);
        self.phase = 0.0;
        self.report.stale += n;
        self.stale_total += n;
    }

    /// Nouvelle mesure de l'avance visée (départ, réalignement) ; la dérive apprise est gardée.
    fn relock(&mut self) {
        (self.lead_max, self.window, self.lead_avg, self.warm, self.target, self.error, self.win_depth, self.settle) = (f64::MIN, 0.0, None, 0, None, 0.0, 0, LOCK_SETTLE);
        self.leads.clear();
    }

    /// Cumule le relevé et l'écrit au journal toutes les 2 s tant que le Mac joue du son.
    fn note(&mut self, tap: f64, mic: f64, out: f64, frames: usize) {
        let r = &mut self.report;
        let since = *r.since.get_or_insert_with(Instant::now);
        r.frames += frames;
        r.tap += tap;
        r.mic += mic;
        r.out += out;
        if since.elapsed() < REPORT_EVERY || r.frames == 0 {
            return;
        }
        let n = (r.frames * FRAME) as f64;
        let db = |x: f64| if x > 0.0 { 10.0 * x.log10() } else { -120.0 };
        let (tap_rms, mic_rms, out_rms) = ((r.tap / n).sqrt(), (r.mic / n).sqrt(), (r.out / n).sqrt());
        tracing::info!(
            tap_rms = format!("{tap_rms:.4}"),
            micro_avant = format!("{mic_rms:.4}"),
            micro_apres = format!("{out_rms:.4}"),
            attenuation_db = format!("{:.1}", db(r.mic / n) - db(r.out / n)),
            reference_ms = r.depth_max * 1000 / RATE,
            reference_perimee = r.stale,
            reference_manquante_ms = r.missing * 1000 / RATE,
            avance_ms = format!("{:.0}", r.lead_ms),
            derive_ppm = format!("{:.0}", r.drift * 1e6),
            correction_ppm = format!("{:.0}", (r.ratio - 1.0 - r.drift) * 1e6),
            secondes_ecartees = r.glitches,
            tap_en_attente = self.ring_depth,
            tap_perdus = self.ring_dropped,
            "annulation d'écho du Mac"
        );
        *r = Report::default();
    }

    /// L'annuleur retire-t-il en ce moment le son du Mac (une vidéo ou une musique joue, maintien 1 s) ? Jugé
    /// sur le son du Mac lui-même, pas sur l'atténuation : elle chute dès que Monsieur parle par-dessus (sa voix
    /// reste dans le micro, c'est voulu), et le seuil du mot se refermerait au pire moment.
    pub fn cancelling(&self) -> bool {
        self.state == State::Active && self.last_playing.is_some_and(|t| t.elapsed() < PLAYING_HOLD)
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
                    // mono : la même voie à gauche et à droite
                    let pcm = buf.data().as_chunks::<4>().0.iter().map(|b| f32::from_ne_bytes(*b)).map(|x| [x, x]);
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

    /// Source mono : la même voie à gauche et à droite.
    pub(super) fn stereo(it: impl IntoIterator<Item = f32>) -> impl Iterator<Item = [f32; 2]> {
        it.into_iter().map(|x| [x, x])
    }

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
        let (mut before, mut after, mut soft) = (0f32, 0f32, 0f32);
        for (k, chunk) in music.chunks(512).enumerate() {
            reference.lock().unwrap().extend(stereo(chunk.iter().copied()));
            let start = k * 512;
            let mic: Vec<f32> = (start..start + chunk.len()).map(|i| if i >= delay { music[i - delay] * 0.5 } else { 0.0 }).collect();
            let out = aec.process(mic.clone(), None);
            // sortie douce : toujours alignée sur la sortie habituelle
            let gentle = std::mem::take(&mut aec.gentle);
            assert_eq!(gentle.len(), out.len());
            if start > RATE * 4 {
                before += mic.iter().map(|x| x * x).sum::<f32>();
                after += out.iter().map(|x| x * x).sum::<f32>();
                soft += gentle.iter().map(|x| x * x).sum::<f32>();
            }
        }
        let db = 10.0 * (before / after.max(1e-12)).log10();
        let gentle_db = 10.0 * (before / soft.max(1e-12)).log10();
        assert!(gentle_db > 6.0, "sortie douce : écho retiré de {gentle_db:.1} dB seulement");
        assert_eq!(aec.state, State::Active);
        assert!(aec.erle().is_some_and(|e| e > 10.0), "atténuation affichée : {:?}", aec.erle());
        assert!(db > 10.0, "écho retiré de {db:.1} dB seulement");
    }

    /// 17/12, 20:29:25 : à la reprise après une conversation, le tap livre d'un coup 180 ms d'avance pendant 1,5 s
    /// puis revient à la normale. La cible ne se fixe jamais sur ce pic (2 s ignorées, médiane), la dérive reste près
    /// de zéro au lieu de partir en butée, et une conversation (contournement) la remet à zéro.
    #[test]
    fn resume_spike_never_drives_the_drift_to_its_limit() {
        let reference: Reference = Arc::default();
        let mut aec = SystemEcho::new(reference.clone());
        let music = noise(RATE * 30, 5);
        let block = 1707;
        let spike = RATE * 180 / 1000;
        let delay = RATE * 30 / 1000;
        let mut fed = 0usize;
        for start in (0..music.len() - block - spike).step_by(block) {
            let end = start + block;
            // 1,2 à 2,9 s : le tap a 180 ms d'avance ; ensuite il s'arrête le temps de revenir au temps réel
            let target = if (RATE * 6 / 5..RATE * 29 / 10).contains(&start) { end + spike } else { end };
            if target > fed {
                reference.lock().unwrap().extend(stereo(music[fed..target].iter().copied()));
                fed = target;
            }
            let mic: Vec<f32> = (start..end).map(|i| if i >= delay { music[i - delay] * 0.5 } else { 0.0 }).collect();
            aec.process(mic, None);
        }
        assert!(aec.drift.abs() < 100e-6, "dérive partie à {:.0} ppm", aec.drift * 1e6);
        aec.drift = 300e-6;
        aec.process(vec![0.0; block], Some(State::Voice));
        assert_eq!(aec.drift, 0.0, "contournement : dérive remise à zéro");
    }

    /// Deux haut-parleurs jouent deux sons différents, arrivés au micro avec des retards et des gains différents
    /// (gauche : 20 ms, × 0,5 ; droite : 45 ms, × 0,3). Avec les deux voies en référence, AEC3 retire nettement plus
    /// d'écho qu'avec leur moyenne mono (ce que faisait `copy_to_ring` avant le 17/12).
    #[test]
    fn stereo_reference_beats_its_mono_mix() {
        let left = noise(RATE * 8, 7);
        let right = noise(RATE * 8, 21);
        let (dl, dr) = (RATE * 20 / 1000, RATE * 45 / 1000);
        let mic: Vec<f32> = (0..left.len()).map(|i| if i >= dl { left[i - dl] * 0.5 } else { 0.0 } + if i >= dr { right[i - dr] * 0.3 } else { 0.0 }).collect();
        let run = |mono: bool| {
            let reference: Reference = Arc::default();
            let mut aec = SystemEcho::new(reference.clone());
            let (mut before, mut after) = (0f32, 0f32);
            for start in (0..left.len()).step_by(512) {
                let end = (start + 512).min(left.len());
                reference.lock().unwrap().extend((start..end).map(|i| if mono { [(left[i] + right[i]) / 2.0; 2] } else { [left[i], right[i]] }));
                let block = mic[start..end].to_vec();
                let out = aec.process(block.clone(), None);
                if start > RATE * 5 {
                    before += block.iter().map(|x| x * x).sum::<f32>();
                    after += out.iter().map(|x| x * x).sum::<f32>();
                }
            }
            10.0 * (before / after.max(1e-12)).log10()
        };
        let (stereo_db, mono_db) = (run(false), run(true));
        eprintln!("référence stéréo : {stereo_db:.1} dB, moyenne mono : {mono_db:.1} dB");
        assert!(stereo_db > 15.0, "stéréo : {stereo_db:.1} dB");
        assert!(stereo_db > mono_db + 6.0, "stéréo {stereo_db:.1} dB contre mono {mono_db:.1} dB");
    }

    /// Le tap livre par à-coups (rappels de 10,7 ms, parfois en retard de deux), le micro par petits blocs ou par
    /// lots de 107 ms comme sur le Mac, et la référence part avec 300 ms d'avance périmée : l'annuleur converge
    /// quand même (jamais de référence appariée en retard sur l'écho, jamais un lot entier d'avance pour AEC3).
    #[test]
    fn converges_with_bursty_tap_and_stale_backlog() {
        for mic_block in [256usize, 1707] {
            let reference: Reference = Arc::default();
            let mut aec = SystemEcho::new(reference.clone());
            reference.lock().unwrap().extend(stereo(noise(RATE * 3 / 10, 11)));
            let music = noise(RATE * 8, 7);
            let delay = RATE * 40 / 1000;
            let tap_block = 171; // 512 trames à 48 kHz
            let (mut fed, mut before, mut after) = (0usize, 0f32, 0f32);
            let (mut k, mut start) = (0usize, 0usize);
            while start + mic_block <= music.len() {
                // le tap rattrape le temps réel par paquets irréguliers (jamais en avance sur le son joué)
                let lag = [0usize, 1, 2, 0, 0, 1, 0][k % 7] * tap_block;
                let target = (start + mic_block).saturating_sub(lag).max(fed);
                reference.lock().unwrap().extend(stereo(music[fed..target].iter().copied()));
                fed = target;
                let mic: Vec<f32> = (start..start + mic_block).map(|i| if i >= delay { music[i - delay] * 0.5 } else { 0.0 }).collect();
                let out = aec.process(mic.clone(), None);
                if start > RATE * 5 {
                    before += mic.iter().map(|x| x * x).sum::<f32>();
                    after += out.iter().map(|x| x * x).sum::<f32>();
                }
                start += mic_block;
                k += 1;
            }
            let db = 10.0 * (before / after.max(1e-12)).log10();
            assert!(db > 10.0, "blocs de {mic_block} : écho retiré de {db:.1} dB seulement");
            assert!(aec.cancelling(), "blocs de {mic_block}");
        }
    }

    /// Monsieur parle par-dessus la vidéo : l'atténuation mesurée chute, l'annuleur reste « actif » (le son du
    /// Mac joue toujours) ; la vidéo s'arrête : l'état tombe après 1 s de maintien.
    #[test]
    fn double_talk_keeps_the_cancelling_state() {
        let reference: Reference = Arc::default();
        let mut aec = SystemEcho::new(reference.clone());
        let music = noise(RATE * 3, 7);
        let voice = noise(RATE * 3, 99);
        for (k, chunk) in music.chunks(1600).enumerate() {
            reference.lock().unwrap().extend(stereo(chunk.iter().copied()));
            let start = k * 1600;
            let mic: Vec<f32> = (start..start + chunk.len()).map(|i| music[i] * 0.3 + if i > RATE * 2 { voice[i] } else { 0.0 }).collect();
            aec.process(mic, None);
        }
        assert!(aec.cancelling(), "voix par-dessus la vidéo : toujours actif");
        reference.lock().unwrap().extend(stereo(std::iter::repeat_n(0.0, 1600)));
        aec.process(vec![0.0; 1600], None);
        assert!(aec.cancelling(), "maintien 1 s");
        aec.last_playing = aec.last_playing.and_then(|t| t.checked_sub(PLAYING_HOLD));
        assert!(!aec.cancelling());
    }

    /// Démarrage lent (modèles qui se chargent) : 400 ms de référence s'accumulent pendant que l'annuleur
    /// travaille déjà ; le retard est retiré en une fois après 2 s, puis plus rien n'est jeté.
    #[test]
    fn installed_lag_is_removed_at_once() {
        let reference: Reference = Arc::default();
        let mut aec = SystemEcho::new(reference.clone());
        let music = noise(RATE * 2, 5);
        reference.lock().unwrap().extend(stereo(music[..1707].iter().copied()));
        aec.process(music[..1707].to_vec(), None);
        reference.lock().unwrap().extend(stereo(noise(RATE * 2 / 5, 8)));
        for _ in 0..120 {
            reference.lock().unwrap().extend(stereo(music[..1707].iter().copied()));
            aec.process(music[..1707].to_vec(), None);
        }
        let lag = reference.lock().unwrap().len();
        assert!(lag <= MAX_LEAD, "reste {lag} échantillons d'avance");
        let before = aec.stale_total;
        reference.lock().unwrap().extend(stereo(music[..1707].iter().copied()));
        aec.process(music[..1707].to_vec(), None);
        assert_eq!(aec.stale_total, before);
    }

    /// La boucle prend 300 ms de retard (fin de phrase, empreinte) : les blocs du micro attendent dans le canal
    /// pendant que le tap est à jour. Ce retard de calcul n'est pas un retard du tap : rien n'est jeté.
    #[test]
    fn a_slow_loop_is_not_a_late_tap() {
        let reference: Reference = Arc::default();
        let mut aec = SystemEcho::new(reference.clone());
        let music = noise(RATE * 4, 2);
        for k in 0..150usize {
            let i = (k * 1707) % (music.len() - 1707);
            reference.lock().unwrap().extend(stereo(music[i..i + 1707].iter().copied()));
            // un appel sur trois : trois blocs du micro encore dans le canal, et le tap déjà lu pour eux
            aec.mic_backlog = if k.is_multiple_of(3) {
                reference.lock().unwrap().extend(stereo(music[..3 * 1707].iter().copied()));
                3 * 1707
            } else {
                0
            };
            aec.process(music[i..i + 1707].to_vec(), None);
            if k.is_multiple_of(3) {
                for left in (0..3).rev() {
                    aec.mic_backlog = left * 1707;
                    aec.process(music[i..i + 1707].to_vec(), None);
                }
            }
        }
        assert_eq!(aec.stale_total, 0);
    }

    /// Cas réel du 16/12 (06:57:33) : la boucle se bloque 1,5 s (avis de Parakeet), le tap accumule 1,5 s de
    /// référence et le micro 1,5 s de blocs dans le canal. Rien n'est jeté et l'écho reste annulé après le blocage
    /// (avant : 1,36 s de référence jetée, référence en retard sur l'écho, 1,5 dB d'atténuation jusqu'au silence).
    #[test]
    fn a_long_stall_keeps_the_alignment() {
        let reference: Reference = Arc::default();
        let mut aec = SystemEcho::new(reference.clone());
        let music = noise(RATE * 10, 4);
        let delay = RATE * 40 / 1000;
        let block = 1707usize;
        let mic_of = |s: usize| -> Vec<f32> { (s..s + block).map(|i| if i >= delay { music[i - delay] * 0.5 } else { 0.0 }).collect() };
        let (mut start, mut before, mut after) = (0usize, 0f32, 0f32);
        let stall_at = RATE * 4;
        let stall = RATE * 3 / 2 / block;
        while start + block * (stall + 1) <= music.len() {
            if start >= stall_at && start < stall_at + block {
                // blocage : tout le tap arrive d'un coup, les blocs du micro attendent dans le canal
                reference.lock().unwrap().extend(stereo(music[start..start + block * stall].iter().copied()));
                for left in (0..stall).rev() {
                    aec.mic_backlog = left * block;
                    aec.process(mic_of(start), None);
                    start += block;
                }
                aec.mic_backlog = 0;
                continue;
            }
            reference.lock().unwrap().extend(stereo(music[start..start + block].iter().copied()));
            let mic = mic_of(start);
            let out = aec.process(mic.clone(), None);
            if start > stall_at + RATE * 3 {
                before += mic.iter().map(|x| x * x).sum::<f32>();
                after += out.iter().map(|x| x * x).sum::<f32>();
            }
            start += block;
        }
        assert_eq!(aec.stale_total, 0, "référence jetée pendant le blocage");
        let db = 10.0 * (before / after.max(1e-12)).log10();
        assert!(db > 10.0, "après le blocage : écho retiré de {db:.1} dB seulement");
    }

    /// Lots du tap et du micro en phase variable (avance instantanée jusqu'à un lot entier) : aucune référence
    /// jetée en régime établi.
    #[test]
    fn batch_phase_never_drops_reference() {
        let reference: Reference = Arc::default();
        let mut aec = SystemEcho::new(reference.clone());
        let music = noise(RATE * 6, 3);
        let mut fed = 0usize;
        let mut start = 0usize;
        let mut k = 0usize;
        while start + 1707 <= music.len() {
            // le tap arrive tantôt avant, tantôt après le lot du micro (9 rappels de 512 trames ou un seul)
            let ahead = [1536usize, 171, 1536, 171, 1365][k % 5];
            let target = (start + ahead).min(music.len()).max(fed);
            reference.lock().unwrap().extend(stereo(music[fed..target].iter().copied()));
            fed = target;
            aec.process(music[start..start + 1707].iter().map(|x| x * 0.3).collect(), None);
            start += 1707;
            k += 1;
        }
        assert_eq!(aec.stale_total, 0, "rien jeté");
    }

    /// Mac silencieux, casque ou conversation : le son du micro passe tel quel, sans calcul.
    #[test]
    fn bypass_keeps_the_mic_untouched() {
        let reference: Reference = Arc::default();
        let mut aec = SystemEcho::new(reference.clone());
        let voice = noise(1600, 3);
        assert_eq!(aec.process(voice.clone(), None), voice, "Mac silencieux");
        assert_eq!(aec.state, State::Idle);
        reference.lock().unwrap().extend(stereo(noise(1600, 9)));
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
            reference.lock().unwrap().extend(stereo(chunk.iter().copied()));
            aec.process(chunk.iter().map(|x| x * 0.5).collect(), None);
        }
        eprintln!("10 s de son en {:?} ({:.1} % d'un cœur), ERLE {:?}", t.elapsed(), t.elapsed().as_secs_f32() * 10.0, aec.erle());
    }
}
#[cfg(test)]
mod drift_tests {
    use super::*;
    use super::tests::stereo;

    /// Le tap livre 0,15 % (puis 0,47 %) d'échantillons de plus que le micro, par paquets irréguliers, et le micro
    /// par lots de 107 ms : après le verrouillage de la dérive, l'écho reste annulé, sans référence jetée.
    fn run(ppm: f32, secs: usize) -> (Vec<f32>, usize, f64) {
        let (db, stale, drift, _) = run_with(ppm, secs, false);
        (db, stale, drift)
    }

    /// `stalls` : toutes les 3 s, la boucle se bloque 3 blocs (≈ 320 ms, un avis de Parakeet ou un calcul
    /// d'empreinte) puis les rattrape d'un coup. Rend aussi la dérive apprise à chaque seconde.
    fn run_with(ppm: f32, secs: usize, stalls: bool) -> (Vec<f32>, usize, f64, Vec<f64>) {
        let reference: Reference = Arc::default();
        let mut aec = SystemEcho::new(reference.clone());
        let mut x = 7u32;
        let n = RATE * (secs + 1);
        // bruit filtré (deux pôles vers 1,5 kHz) : l'énergie d'une voix ou d'une musique, que l'interpolation linéaire
        // suit (un bruit blanc jusqu'à 8 kHz ne se lit pas entre deux échantillons)
        let (mut y1, mut y2) = (0f32, 0f32);
        let music: Vec<f32> = (0..n)
            .map(|_| {
                x ^= x << 13;
                x ^= x >> 17;
                x ^= x << 5;
                y1 += 0.45 * ((x as f32 / u32::MAX as f32 - 0.5) * 1.2 - y1);
                y2 += 0.45 * (y1 - y2);
                y2
            })
            .collect();
        // horloge du haut-parleur (et du tap) plus rapide que celle du micro : par échantillon du micro, la musique
        // avance de `c` ; le micro l'entend 100 ms après qu'elle est jouée, le tap la livre au fil de la lecture
        let c = 1.0 + ppm as f64 / 1e6;
        let delay = 0.1 * RATE as f64;
        let block = 1707usize;
        let mut per_sec = vec![(0f32, 0f32); secs];
        let mut drifts = vec![0f64; secs];
        let mut held: Vec<(usize, Vec<f32>)> = Vec::new();
        let (mut fed, mut k) = (0usize, 0usize);
        while (k + 1) * block < RATE * secs {
            let start = k * block;
            // position du tap : le son joué jusqu'au bout du bloc du micro, par paquets de 171 ou 1 536
            let played = ((start + block) as f64 * c) as usize;
            let lag = [0usize, 171, 1536, 0, 342][k % 5];
            let target = played.saturating_sub(lag).max(fed).min(n);
            reference.lock().unwrap().extend(stereo(music[fed..target].iter().copied()));
            fed = target;
            let mic: Vec<f32> = (start..start + block)
                .map(|i| {
                    let t = (i as f64 - delay) * c;
                    if t < 0.0 {
                        return 0.0;
                    }
                    let j = t as usize;
                    let f = (t - j as f64) as f32;
                    (music[j] * (1.0 - f) + music[(j + 1).min(n - 1)] * f) * 0.5
                })
                .collect();
            k += 1;
            held.push((start, mic));
            if stalls && k % 28 < 3 {
                continue; // boucle bloquée : le micro attend dans le canal, le tap continue
            }
            let blocks = std::mem::take(&mut held);
            let mut queued: usize = blocks.iter().map(|(_, m)| m.len()).sum();
            for (start, mic) in blocks {
                queued -= mic.len();
                aec.mic_backlog = queued;
                let out = aec.process(mic.clone(), None);
                let sec = start / RATE;
                per_sec[sec].0 += mic.iter().map(|x| x * x).sum::<f32>();
                per_sec[sec].1 += out.iter().map(|x| x * x).sum::<f32>();
                drifts[sec] = aec.drift;
            }
        }
        let db = per_sec.iter().map(|(b, a)| 10.0 * (b / a.max(1e-12)).log10()).collect();
        (db, aec.stale_total, aec.drift, drifts)
    }

    #[test]
    fn clock_drift_keeps_the_echo_cancelled() {
        for ppm in [0f32, 120.0, 300.0] {
            let (db, stale, drift) = run(ppm, 120);
            let last: f32 = db[90..119].iter().sum::<f32>() / 29.0;
            eprintln!("dérive {ppm} ppm : appris {:.0} ppm, jeté {stale}, dB/5 s {:?}", drift * 1e6, db.chunks(5).map(|c| c[0] as i32).collect::<Vec<_>>());
            assert!(last > 20.0, "dérive {ppm} ppm : {last:.1} dB en régime établi");
            assert!((drift * 1e6 - ppm as f64).abs() < 80.0, "dérive {ppm} ppm apprise à {:.0}", drift * 1e6);
        }
    }

    /// Le 16/12 à 11:23, la dérive affichée sautait de 906 à 1 910 ppm en 2 s pendant que la boucle prenait du
    /// retard : avec des blocages de 320 ms toutes les 3 s, la dérive apprise reste stable et l'écho annulé.
    #[test]
    fn loop_stalls_do_not_move_the_drift() {
        let (db, stale, drift, drifts) = run_with(200.0, 120, true);
        let last: f32 = db[90..119].iter().sum::<f32>() / 29.0;
        let swing = drifts[60..119].windows(2).map(|w| (w[1] - w[0]).abs() * 1e6).fold(0.0, f64::max);
        eprintln!("blocages : appris {:.0} ppm, saut max {swing:.0} ppm/s, jeté {stale}, dB/5 s {:?}", drift * 1e6, db.chunks(5).map(|c| c[0] as i32).collect::<Vec<_>>());
        assert!(last > 20.0, "{last:.1} dB en régime établi");
        assert!((drift * 1e6 - 200.0).abs() < 80.0, "dérive apprise à {:.0}", drift * 1e6);
        assert!(swing < 30.0, "la dérive saute de {swing:.0} ppm en 1 s");
    }
}

/// Banc d'essai sur les vraies captures du réveil (`ALFRED_DEBUG_AUDIO=1`, dossier `/tmp/alfred-debug`) : chaque
/// réglage d'AEC3 rejoue le micro et la référence du Mac, puis la sortie passe à Parakeet et à l'empreinte.
/// `cargo test -p akastan-voice --release capture_bench -- --ignored --nocapture`
#[cfg(test)]
mod capture_bench {
    use super::*;
    use sonora::config::EchoCanceller3Config;
    use std::path::{Path, PathBuf};

    /// Captures pendant la vidéo (le mot à juger) et la prise au calme qui sert de référence de voix.
    const PLAYING: [&str; 4] = ["2026-12-17T17-44-26.946", "2026-12-17T17-44-40.654", "2026-12-17T17-47-55.063", "2026-12-17T17-55-53.578"];
    const CALM: &str = "2026-12-17T17-47-32.842";

    fn load(dir: &Path, stamp: &str, what: &str) -> Vec<f32> {
        crate::wakeclip::read_wav(&dir.join(format!("{stamp}_{what}.wav"))).unwrap()
    }

    /// Les réglages comparés.
    pub(super) fn variants() -> Vec<(&'static str, Option<EchoCanceller3Config>)> {
        let mut soft = EchoCanceller3Config::default();
        {
            let s = &mut soft.suppressor;
            // parole proche : suppression bien plus tardive en double parole, détection plus sensible
            s.nearend_tuning.mask_lf.enr_transparent = 3.0;
            s.nearend_tuning.mask_lf.enr_suppress = 4.0;
            s.nearend_tuning.mask_hf.enr_transparent = 1.0;
            s.nearend_tuning.mask_hf.enr_suppress = 2.0;
            let d = &mut s.dominant_nearend_detection;
            d.enr_threshold = 1.0;
            d.snr_threshold = 10.0;
            d.trigger_threshold = 6;
            d.hold_duration = 100;
        }
        let mut softer = soft.clone();
        {
            let s = &mut softer.suppressor;
            s.nearend_tuning.mask_lf.enr_transparent = 10.0;
            s.nearend_tuning.mask_lf.enr_suppress = 12.0;
            s.nearend_tuning.mask_hf.enr_transparent = 5.0;
            s.nearend_tuning.mask_hf.enr_suppress = 6.0;
            s.dominant_nearend_detection.enr_threshold = 4.0;
            s.dominant_nearend_detection.snr_threshold = 5.0;
        }
        // suppresseur quasi neutre : à peu près la sortie du filtre linéaire seul (elle n'est pas exposée par sonora)
        vec![("a) actuel", None), ("c) parole proche douce", Some(soft)), ("c2) parole proche très douce", Some(softer)), ("b) quasi linéaire", Some(gentle_config()))]
    }

    /// Rejoue (micro, référence) trame par trame dans l'annuleur ; rend la sortie.
    fn run(apm: &mut AudioProcessing, mic: &[f32], tap: &[f32]) -> Vec<f32> {
        let mut out = Vec::with_capacity(mic.len());
        for (m, r) in mic.as_chunks::<FRAME>().0.iter().zip(tap.as_chunks::<FRAME>().0) {
            // capture mono de la référence : la même voie des deux côtés
            let (mut ol, mut or) = ([0f32; FRAME], [0f32; FRAME]);
            let _ = apm.process_render_f32(&[r.as_slice(), r.as_slice()], &mut [&mut ol, &mut or]);
            let mut c = [0f32; FRAME];
            apm.process_capture_f32(&[m.as_slice()], &mut [&mut c]).unwrap();
            out.extend_from_slice(&c);
        }
        out
    }

    fn db(a: &[f32], b: &[f32]) -> f32 {
        let e = |x: &[f32]| x.iter().map(|v| v * v).sum::<f32>().max(1e-12);
        10.0 * (e(a) / e(b)).log10()
    }

    #[test]
    #[ignore = "captures réelles et modèles locaux"]
    fn double_talk_settings_on_real_captures() {
        let dir = PathBuf::from(crate::wakeclip::DIR);
        let home = PathBuf::from(std::env::var("HOME").unwrap());
        let models = home.join("Library/Application Support/fr.Akastan.Akastan/models");
        if !dir.join(format!("{CALM}_micro_avant.wav")).exists() {
            eprintln!("captures absentes : banc sauté");
            return;
        }
        use crate::asr::StreamingAsrEngine;
        let asr = crate::asr::Parakeet::load(&models.join("parakeet-tdt-0.6b-v3")).unwrap();
        let spk = crate::speaker::Speaker::load(&models.join("redimnet2-plus-b6.onnx")).unwrap();
        let me = crate::speaker::VoiceId::single(&spk.embed(&load(&dir, CALM, "micro_avant")).unwrap());
        let hear = |pcm: &[f32]| asr.transcribe_part(&crate::wakeclip::level_for_asr(pcm).0).unwrap_or_default();
        let voice = |pcm: &[f32]| spk.embed(pcm).map(|e| me.score(&e)).unwrap_or(f32::NAN);
        for stamp in PLAYING {
            let (mic, tap) = (load(&dir, stamp, "micro_avant"), load(&dir, stamp, "tap_ref"));
            let live = load(&dir, stamp, "parakeet_in");
            eprintln!("\n=== {stamp} ({:.2} s) ; en direct : « {} », voix {:.2}", mic.len() as f32 / RATE as f32, hear(&live), voice(&live));
            eprintln!("    micro brut : « {} », voix {:.2}", hear(&mic), voice(&mic));
            // amorce : les autres prises de la vidéo puis celle-ci deux fois (le filtre converge sur ≈ 10 s)
            let others: Vec<&str> = PLAYING.iter().copied().filter(|s| *s != stamp).collect();
            for (name, cfg) in variants() {
                let mut apm = apm_with(cfg);
                for s in &others {
                    run(&mut apm, &load(&dir, s, "micro_avant"), &load(&dir, s, "tap_ref"));
                }
                run(&mut apm, &mic, &tap);
                run(&mut apm, &mic, &tap);
                let out = run(&mut apm, &mic, &tap);
                // atténuation par tranche de 100 ms ; « vidéo seule » : tranches où la sortie est sous 0,002 RMS
                // dans le réglage actuel (mesurées à part pour chaque réglage, sur les mêmes tranches)
                let n = mic.len() / FRAME * FRAME;
                let slices: Vec<(f32, f32)> = (0..n / 1600).map(|k| (db(&mic[k * 1600..(k + 1) * 1600], &out[k * 1600..(k + 1) * 1600]), (out[k * 1600..(k + 1) * 1600].iter().map(|v| v * v).sum::<f32>() / 1600.0).sqrt())).collect();
                let line: Vec<String> = slices.iter().map(|(d, _)| format!("{d:.0}")).collect();
                eprintln!("  {name:<30} total {:>5.1} dB | 100 ms : [{}] | voix {:>5.2} | « {} »", db(&mic[..n], &out[..n]), line.join(" "), voice(&out), hear(&out));
            }
        }
    }
}
