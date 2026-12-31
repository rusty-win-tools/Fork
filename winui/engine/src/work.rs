use anyhow::{Result, ensure};
use std::{
    path::Path,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

#[derive(Default, Clone)]
pub struct Progress {
    cancelled: Arc<AtomicBool>,
    message: Arc<Mutex<String>>,
    last: Option<Instant>,
}

impl Progress {
    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::Relaxed);
    }

    pub fn label(&self) -> String {
        self.message.lock().map(|s| s.clone()).unwrap_or_default()
    }

    pub fn check(&self) -> Result<()> {
        ensure!(!self.cancelled.load(Ordering::Relaxed), "Cancelled.");
        Ok(())
    }

    pub fn step(&mut self, action: &str, path: &Path) -> Result<()> {
        self.check()?;
        if self
            .last
            .is_none_or(|t| t.elapsed() >= Duration::from_millis(100))
        {
            self.last = Some(Instant::now());
            if let Ok(mut value) = self.message.lock() {
                *value = format!("{action} · {}", path.display());
            }
        }
        Ok(())
    }
}
