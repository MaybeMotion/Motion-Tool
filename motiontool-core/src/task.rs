//! Long jobs off the UI thread: progress events, a log, cancel, and a result.
//!
//! ```ignore
//! let task = task::spawn("Create restore point", wake, |r| {
//!     r.progress(None, "Asking Windows…");
//!     restore::create("Before tweaks", false)
//! });
//! // each frame: for ev in task.poll() { … }
//! ```

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::Arc;

use crate::{Error, Result};

#[derive(Debug)]
pub enum Event<T> {
    /// fraction is None for "working, no idea how long".
    Progress {
        fraction: Option<f32>,
        label: String,
    },
    Log(String),
    Done(Result<T>),
}

/// Handed to the job: reports progress and checks for cancel.
pub struct Reporter<T> {
    tx: Sender<Event<T>>,
    cancel: Arc<AtomicBool>,
    wake: Arc<dyn Fn() + Send + Sync>,
}

impl<T> Reporter<T> {
    pub fn progress(&self, fraction: Option<f32>, label: impl Into<String>) {
        let _ = self.tx.send(Event::Progress {
            fraction,
            label: label.into(),
        });
        (self.wake)();
    }
    pub fn log(&self, line: impl Into<String>) {
        let _ = self.tx.send(Event::Log(line.into()));
        (self.wake)();
    }
    pub fn cancelled(&self) -> bool {
        self.cancel.load(Ordering::Relaxed)
    }
    /// Err(Cancelled) once cancel was pressed, for `?` in loops.
    pub fn check(&self) -> Result<()> {
        if self.cancelled() {
            Err(Error::Cancelled)
        } else {
            Ok(())
        }
    }
    pub fn cancel_flag(&self) -> Arc<AtomicBool> {
        self.cancel.clone()
    }
}

pub struct Task<T> {
    pub name: String,
    rx: Receiver<Event<T>>,
    cancel: Arc<AtomicBool>,
    pub fraction: Option<f32>,
    pub label: String,
    pub log: Vec<String>,
    finished: bool,
}

impl<T: Send + 'static> Task<T> {
    pub fn cancel(&self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
    pub fn is_cancelling(&self) -> bool {
        self.cancel.load(Ordering::Relaxed)
    }
    pub fn is_finished(&self) -> bool {
        self.finished
    }
    /// Takes in new events; returns the result once, when the job ends.
    pub fn poll(&mut self) -> Option<Result<T>> {
        while let Ok(ev) = self.rx.try_recv() {
            match ev {
                Event::Progress { fraction, label } => {
                    self.fraction = fraction;
                    self.label = label;
                }
                Event::Log(l) => self.log.push(l),
                Event::Done(r) => {
                    self.finished = true;
                    return Some(r);
                }
            }
        }
        None
    }
}

/// Runs `job` on its own thread. `wake` is called whenever there's news (the UI requests a repaint).
pub fn spawn<T, F>(name: &str, wake: impl Fn() + Send + Sync + 'static, job: F) -> Task<T>
where
    T: Send + 'static,
    F: FnOnce(&Reporter<T>) -> Result<T> + Send + 'static,
{
    let (tx, rx) = channel();
    let cancel = Arc::new(AtomicBool::new(false));
    let reporter = Reporter {
        tx: tx.clone(),
        cancel: cancel.clone(),
        wake: Arc::new(wake),
    };
    let thread_name = name.to_string();
    std::thread::Builder::new()
        .name(thread_name.clone())
        .spawn(move || {
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| job(&reporter)))
                .unwrap_or_else(|_| {
                    Err(Error::Other(format!("{thread_name} stopped unexpectedly")))
                });
            let _ = reporter.tx.send(Event::Done(result));
            (reporter.wake)();
        })
        .expect("start worker thread");
    Task {
        name: name.to_string(),
        rx,
        cancel,
        fraction: None,
        label: String::new(),
        log: Vec::new(),
        finished: false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn wait<T: Send + 'static>(t: &mut Task<T>) -> Result<T> {
        for _ in 0..500 {
            if let Some(r) = t.poll() {
                return r;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        panic!("task didn't finish");
    }

    #[test]
    fn reports_progress_and_result() {
        let mut t = spawn(
            "t",
            || {},
            |r| {
                r.progress(Some(0.5), "half");
                r.log("hello");
                Ok(42)
            },
        );
        assert_eq!(wait(&mut t).unwrap(), 42);
        assert_eq!(t.label, "half");
        assert_eq!(t.log, vec!["hello"]);
        assert!(t.is_finished());
    }

    #[test]
    fn cancel_stops_the_job() {
        let mut t: Task<u32> = spawn(
            "t",
            || {},
            |r| {
                for _ in 0..1000 {
                    r.check()?;
                    std::thread::sleep(Duration::from_millis(2));
                }
                Ok(1)
            },
        );
        t.cancel();
        assert!(matches!(wait(&mut t), Err(Error::Cancelled)));
    }
}
