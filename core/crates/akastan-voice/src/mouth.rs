//! Voix d'Alfred sur l'appareil : paquets Opus reçus du noyau → haut-parleur. Une coupure (`flush`) jette tout ce
//! qui reste, y compris les paquets encore en route (numéro de génération).

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

use crate::audio::{AudioOut, Speaker};

pub const RATE: u32 = 24_000;

pub struct Mouth {
    speaker: Arc<Speaker>,
    decoder: Mutex<Option<opus::Decoder>>,
    generation: AtomicU32,
}

impl Mouth {
    pub fn new(speaker: Arc<Speaker>) -> Self {
        Self { speaker, decoder: Mutex::new(opus::Decoder::new(RATE, opus::Channels::Mono).ok()), generation: AtomicU32::new(0) }
    }

    pub fn play(&self, generation: u32, packet: &[u8]) {
        if generation < self.generation.load(Ordering::Relaxed) {
            return; // coupé entre-temps
        }
        let mut pcm = [0f32; 5760];
        let mut dec = self.decoder.lock().unwrap();
        if let Some(d) = dec.as_mut()
            && let Ok(n) = d.decode_float(packet, &mut pcm, false) {
                self.speaker.push(&pcm[..n], RATE);
            }
    }

    pub fn flush(&self, generation: u32) {
        self.generation.fetch_max(generation, Ordering::Relaxed);
        self.speaker.flush();
    }

    pub fn speaker(&self) -> &Arc<Speaker> {
        &self.speaker
    }
}
