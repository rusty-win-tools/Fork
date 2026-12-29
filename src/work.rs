use anyhow::{Result, ensure};
use pulse_ui::egui;
use std::{
    path::Path,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver},
    },
    time::{Duration, Instant},
};

#[derive(Default, Clone)]
pub struct Progress {
    stopped: Arc<AtomicBool>,
    label: Arc<Mutex<String>>,
    last: Option<Instant>,
}

impl Progress {
    pub fn check(&self) -> Result<()> {
        ensure!(
            !self.stopped.load(Ordering::Relaxed),
            "Operation cancelled."
        );
        Ok(())
    }

    pub fn step(&mut self, action: &str, path: &Path) -> Result<()> {
        self.check()?;
        if self
            .last
            .is_none_or(|t| t.elapsed() > Duration::from_millis(100))
        {
            *self.label.lock().unwrap() = format!("{action}  ·  {}", path.display());
            self.last = Some(Instant::now());
        }
        Ok(())
    }
}

pub struct Job<T> {
    result: Receiver<Result<T>>,
    progress: Progress,
    cancellable: bool,
}

impl<T: Send + 'static> Job<T> {
    pub fn start(
        ctx: &egui::Context,
        title: &str,
        cancellable: bool,
        task: impl FnOnce(&mut Progress) -> Result<T> + Send + 'static,
    ) -> Self {
        let (tx, result) = mpsc::sync_channel(1);
        let progress = Progress::default();
        *progress.label.lock().unwrap() = title.to_owned();
        let mut worker = progress.clone();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let output = task(&mut worker);
            let _ = tx.send(worker.check().and(output));
            ctx.request_repaint();
        });
        Self {
            result,
            progress,
            cancellable,
        }
    }

    pub fn poll(&self) -> Option<Result<T>> {
        match self.result.try_recv() {
            Ok(output) => Some(output),
            Err(mpsc::TryRecvError::Empty) => None,
            Err(mpsc::TryRecvError::Disconnected) => {
                Some(Err(anyhow::anyhow!("Worker stopped unexpectedly.")))
            }
        }
    }

    pub fn show(&self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.spinner();
            if self.cancellable && ui.button("Cancel").clicked() {
                self.progress.stopped.store(true, Ordering::Relaxed);
            }
            let message = self.progress.label.lock().unwrap().clone();
            ui.add(egui::Label::new(&message).truncate())
                .on_hover_text(message);
        });
    }
}
