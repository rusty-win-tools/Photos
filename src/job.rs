use anyhow::{Result, anyhow};
use pulse_ui::{Latest, egui::Context};
use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread,
};

#[derive(Default)]
pub struct Log {
    pub summary: String,
    pub failed: usize,
    pub issues: Vec<String>,
}

impl Log {
    pub fn issue(&mut self, message: impl Into<String>) {
        self.failed += 1;
        if self.issues.len() < 200 {
            self.issues.push(message.into());
        }
    }
}

pub struct Progress {
    stop: AtomicBool,
    message: Arc<Latest<String>>,
}

impl Progress {
    pub fn new(ctx: &Context) -> Self {
        Self {
            stop: AtomicBool::new(false),
            message: Latest::new(ctx),
        }
    }
    pub fn cancelled(&self) -> bool {
        self.stop.load(Ordering::Relaxed)
    }
    pub fn post(&self, message: impl Into<String>) {
        self.message.post(message.into());
    }
}

pub struct Job<T> {
    progress: Arc<Progress>,
    rx: mpsc::Receiver<Result<T>>,
    pub status: String,
}

impl<T: Send + 'static> Job<T> {
    pub fn start(
        ctx: &Context,
        work: impl FnOnce(&Progress) -> Result<T> + Send + 'static,
    ) -> Result<Self> {
        let progress = Arc::new(Progress::new(ctx));
        let reporter = progress.clone();
        let (tx, rx) = mpsc::sync_channel(1);
        let ctx = ctx.clone();
        thread::Builder::new()
            .name("Photos worker".into())
            .spawn(move || {
                let result =
                    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| work(&reporter)))
                        .unwrap_or_else(|_| {
                            Err(anyhow!(
                                "Could not process this input. Try a smaller batch."
                            ))
                        });
                let _ = tx.send(result);
                ctx.request_repaint();
            })?;
        Ok(Job {
            progress,
            rx,
            status: "Preparing…".into(),
        })
    }
    pub fn poll(&mut self) -> Option<Result<T>> {
        if let Some(status) = self.progress.message.take() {
            self.status = status;
        }
        match self.rx.try_recv() {
            Ok(result) => Some(result),
            Err(mpsc::TryRecvError::Disconnected) => Some(Err(anyhow!("Worker interrupted"))),
            Err(mpsc::TryRecvError::Empty) => None,
        }
    }
    pub fn cancel(&self) {
        self.progress.stop.store(true, Ordering::Relaxed);
    }
    pub fn cancelled(&self) -> bool {
        self.progress.cancelled()
    }
}

impl<T> Drop for Job<T> {
    fn drop(&mut self) {
        self.progress.stop.store(true, Ordering::Relaxed);
    }
}
