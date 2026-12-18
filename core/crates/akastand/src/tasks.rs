//! Tâches de fond d'un profil (moteur et hub) : toutes dans un même groupe, arrêtées ensemble. À l'arrêt, le jeton
//! est annulé, chaque boucle est abandonnée à son prochain point d'attente (ses `Arc` sont relâchés avec elle) et
//! l'arrêt attend leur fin effective, avec un garde-fou : au-delà du délai, les retardataires sont avortées.

use std::future::Future;
use std::sync::Mutex;
use std::time::Duration;

use tokio::task::JoinSet;
use tokio_util::sync::CancellationToken;

#[derive(Default)]
pub struct Tasks {
    cancel: CancellationToken,
    set: Mutex<JoinSet<()>>,
}

impl Tasks {
    /// Lance `f` dans le groupe ; rien n'est lancé une fois l'arrêt demandé.
    pub fn spawn(&self, f: impl Future<Output = ()> + Send + 'static) {
        let cancel = self.cancel.clone();
        let mut set = self.set.lock().unwrap_or_else(|e| e.into_inner());
        if cancel.is_cancelled() {
            return;
        }
        // les tâches finies sont ramassées au passage : le groupe ne grossit pas sans fin
        while set.try_join_next().is_some() {}
        set.spawn(async move {
            tokio::select! {
                biased;
                _ = cancel.cancelled() => {}
                _ = f => {}
            }
        });
    }

    /// Tâches encore en vie.
    #[cfg(test)]
    pub fn len(&self) -> usize {
        let mut set = self.set.lock().unwrap_or_else(|e| e.into_inner());
        while set.try_join_next().is_some() {}
        set.len()
    }

    /// Annule tout et attend la fin des tâches, `timeout` au plus ; `true` si toutes se sont arrêtées d'elles-mêmes.
    pub async fn stop(&self, timeout: Duration) -> bool {
        self.cancel.cancel();
        let mut set = std::mem::take(&mut *self.set.lock().unwrap_or_else(|e| e.into_inner()));
        let clean = tokio::time::timeout(timeout, async {
            while set.join_next().await.is_some() {}
        })
        .await
        .is_ok();
        if !clean {
            tracing::warn!(restantes = set.len(), "arrêt : tâches avortées après le délai");
            set.abort_all();
            while set.join_next().await.is_some() {}
        }
        clean
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    /// Boucles infinies tenant un `Arc` : après l'arrêt, toutes sont finies et l'objet libéré ; plus rien ne se lance.
    #[tokio::test]
    async fn stop_ends_every_loop_and_releases_what_they_hold() {
        let tasks = Tasks::default();
        let held = Arc::new(());
        let weak = Arc::downgrade(&held);
        for _ in 0..5 {
            let h = held.clone();
            tasks.spawn(async move {
                loop {
                    let _keep = &h;
                    tokio::time::sleep(Duration::from_secs(3600)).await;
                }
            });
        }
        drop(held);
        assert_eq!(tasks.len(), 5);
        assert!(weak.upgrade().is_some());
        assert!(tasks.stop(Duration::from_secs(2)).await);
        assert_eq!(tasks.len(), 0);
        assert!(weak.upgrade().is_none());
        tasks.spawn(async {});
        assert_eq!(tasks.len(), 0, "plus rien ne se lance après l'arrêt");
    }

    /// Une tâche qui bloque son fil sans jamais céder la main est avortée après le délai, sans bloquer l'arrêt.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn stubborn_tasks_are_aborted_after_the_timeout() {
        let tasks = Tasks::default();
        let started = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let s = started.clone();
        tasks.spawn(async move {
            s.store(true, std::sync::atomic::Ordering::SeqCst);
            std::thread::sleep(Duration::from_millis(300));
        });
        while !started.load(std::sync::atomic::Ordering::SeqCst) {
            tokio::task::yield_now().await;
        }
        let t = std::time::Instant::now();
        let clean = tasks.stop(Duration::from_millis(50)).await;
        assert!(!clean);
        assert!(t.elapsed() < Duration::from_secs(2));
    }
}
