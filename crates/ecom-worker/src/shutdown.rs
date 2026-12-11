//! Cooperative shutdown token for background workers.
//!
//! Brand binaries create one [`Shutdown`] per process, hand clones to
//! every spawned worker via its `run_until` method, and call
//! [`Shutdown::shutdown`] on `SIGTERM`/`SIGINT`. Workers finish their
//! in-flight cycle, then exit — deploys stop killing workers
//! mid-`mark_paid`.
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

/// Process-wide "please drain and exit" signal.
#[derive(Clone, Debug, Default)]
pub struct Shutdown {
    flag: Arc<AtomicBool>,
    notify: Arc<tokio::sync::Notify>,
}

impl Shutdown {
    /// Create a fresh, un-signalled token.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Signal shutdown. Idempotent; wakes all [`Shutdown::cancelled`]
    /// waiters immediately.
    pub fn shutdown(&self) {
        self.flag.store(true, Ordering::SeqCst);
        self.notify.notify_waiters();
    }

    /// Returns `true` once [`Shutdown::shutdown`] has been called.
    #[must_use]
    pub fn is_shutdown(&self) -> bool {
        self.flag.load(Ordering::SeqCst)
    }

    /// Resolves when shutdown is signalled. Workers `select!` this
    /// against their tick to drain between cycles, never mid-cycle.
    pub async fn cancelled(&self) {
        loop {
            if self.is_shutdown() {
                return;
            }
            self.notify.notified().await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn shutdown_wakes_waiters() {
        let s = Shutdown::new();
        assert!(!s.is_shutdown());
        let s2 = s.clone();
        let waiter = tokio::spawn(async move { s2.cancelled().await });
        tokio::task::yield_now().await;
        s.shutdown();
        tokio::time::timeout(std::time::Duration::from_secs(1), waiter)
            .await
            .expect("waiter must wake on shutdown")
            .unwrap();
        assert!(s.is_shutdown());
        // Second call is a no-op, still shut down.
        s.shutdown();
        assert!(s.is_shutdown());
    }

    #[tokio::test]
    async fn already_signalled_resolves_immediately() {
        let s = Shutdown::new();
        s.shutdown();
        tokio::time::timeout(std::time::Duration::from_millis(100), s.cancelled())
            .await
            .expect("pre-signalled token must resolve without waiting");
    }
}
