//! Reuse the desktop catalog and export logic without the classic UI's job runner.
#[path = r"..\..\..\src\catalog.rs"]
pub mod catalog;
#[path = r"..\..\..\src\export.rs"]
pub mod export;

pub mod job {
    use std::sync::{
        Mutex,
        atomic::{AtomicBool, Ordering},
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

    #[derive(Default)]
    pub struct Progress {
        stop: AtomicBool,
        message: Mutex<String>,
    }

    impl Progress {
        pub fn cancel(&self) {
            self.stop.store(true, Ordering::Relaxed);
        }

        pub fn cancelled(&self) -> bool {
            self.stop.load(Ordering::Relaxed)
        }

        pub fn post(&self, status: impl Into<String>) {
            if let Ok(mut message) = self.message.lock() {
                *message = status.into();
            }
        }

        pub fn status(&self) -> String {
            self.message
                .lock()
                .map(|message| message.clone())
                .unwrap_or_default()
        }
    }
}
