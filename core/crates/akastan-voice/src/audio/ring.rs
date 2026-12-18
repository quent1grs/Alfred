//! Tampon circulaire à un écrivain et un lecteur (SPSC), sans verrou ni allocation après sa création.
//!
//! Écrit depuis le rappel temps réel de Core Audio (le tap du son du système) : on n'y fait que copier des
//! échantillons, deux lectures atomiques et une écriture atomique. Plein, le tampon jette le son neuf (compté) au
//! lieu d'attendre le lecteur.

use std::cell::UnsafeCell;
use std::marker::PhantomData;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

struct Inner {
    buf: Box<[UnsafeCell<f32>]>,
    mask: usize,
    /// Prochaine case écrite (compteur sans fin, réduit par `mask`).
    head: AtomicUsize,
    /// Prochaine case lue.
    tail: AtomicUsize,
    /// Échantillons jetés faute de place.
    dropped: AtomicU64,
}

// SAFETY : une case n'est écrite que par l'écrivain entre `tail` et `tail + capacité`, et lue que par le lecteur entre
// `tail` et `head` ; la publication passe par `head` (Release/Acquire) et la libération par `tail`.
unsafe impl Sync for Inner {}
unsafe impl Send for Inner {}

/// Côté écrivain : un seul, jamais partagé entre deux fils (`!Sync`).
pub struct Producer {
    inner: Arc<Inner>,
    _not_sync: PhantomData<std::cell::Cell<()>>,
}

/// Côté lecteur.
pub struct Consumer {
    inner: Arc<Inner>,
    _not_sync: PhantomData<std::cell::Cell<()>>,
}

/// Tampon d'au moins `capacity` échantillons (arrondi à la puissance de deux suivante).
pub fn ring(capacity: usize) -> (Producer, Consumer) {
    let cap = capacity.max(2).next_power_of_two();
    let inner = Arc::new(Inner { buf: (0..cap).map(|_| UnsafeCell::new(0.0)).collect(), mask: cap - 1, head: AtomicUsize::new(0), tail: AtomicUsize::new(0), dropped: AtomicU64::new(0) });
    (Producer { inner: inner.clone(), _not_sync: PhantomData }, Consumer { inner, _not_sync: PhantomData })
}

impl Producer {
    /// Écrit `n` échantillons donnés par `sample(i)`. Sans allocation ni attente : ce qui ne tient pas est jeté.
    /// Renvoie le nombre écrit.
    #[inline]
    pub fn push_with(&self, n: usize, mut sample: impl FnMut(usize) -> f32) -> usize {
        let i = &self.inner;
        let head = i.head.load(Ordering::Relaxed);
        let tail = i.tail.load(Ordering::Acquire);
        let free = i.buf.len() - head.wrapping_sub(tail);
        let k = n.min(free);
        for j in 0..k {
            // SAFETY : case libre (entre `head` et `tail + capacité`), écrite par ce seul écrivain
            unsafe { *i.buf[(head + j) & i.mask].get() = sample(j) };
        }
        i.head.store(head.wrapping_add(k), Ordering::Release);
        if k < n {
            i.dropped.fetch_add((n - k) as u64, Ordering::Relaxed);
        }
        k
    }
}

impl Consumer {
    /// Ajoute à `out` tout ce qui est disponible ; renvoie le nombre lu.
    pub fn pop_into(&mut self, out: &mut Vec<f32>) -> usize {
        let i = &self.inner;
        let tail = i.tail.load(Ordering::Relaxed);
        let head = i.head.load(Ordering::Acquire);
        let n = head.wrapping_sub(tail);
        out.reserve(n);
        for j in 0..n {
            // SAFETY : case publiée par l'écrivain (avant `head`), pas encore rendue
            out.push(unsafe { *i.buf[(tail + j) & i.mask].get() });
        }
        i.tail.store(tail.wrapping_add(n), Ordering::Release);
        n
    }

    /// Échantillons jetés depuis la création (lecteur trop lent).
    pub fn dropped(&self) -> u64 {
        self.inner.dropped.load(Ordering::Relaxed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_order_and_drops_when_full() {
        let (p, mut c) = ring(5); // 8 cases
        assert_eq!(p.push_with(6, |i| i as f32), 6);
        let mut out = Vec::new();
        assert_eq!(c.pop_into(&mut out), 6);
        assert_eq!(out, vec![0.0, 1.0, 2.0, 3.0, 4.0, 5.0]);
        // le tour du tampon : l'ordre reste juste
        assert_eq!(p.push_with(8, |i| 10.0 + i as f32), 8);
        assert_eq!(p.push_with(3, |_| 99.0), 0, "plein : le son neuf est jeté, jamais d'attente");
        assert_eq!(c.dropped(), 3);
        out.clear();
        c.pop_into(&mut out);
        assert_eq!(out, (0..8).map(|i| 10.0 + i as f32).collect::<Vec<_>>());
    }

    #[test]
    fn two_threads_lose_nothing_when_read_in_time() {
        let (p, mut c) = ring(1 << 12);
        let writer = std::thread::spawn(move || {
            let mut next = 0u32;
            while next < 200_000 {
                let n = p.push_with(256, |i| (next + i as u32) as f32);
                next += n as u32;
                std::thread::yield_now();
            }
        });
        let mut got = Vec::new();
        while got.len() < 200_000 {
            c.pop_into(&mut got);
            std::thread::yield_now();
        }
        writer.join().unwrap();
        assert!(got.iter().enumerate().all(|(i, v)| *v == i as f32), "chaque échantillon, dans l'ordre");
    }
}
