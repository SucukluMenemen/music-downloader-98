//! A fixed set of worker threads taking jobs in order.
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Mutex};

type Task = Box<dyn FnOnce() + Send>;

pub struct Pool {
    tx: Mutex<Option<Sender<Task>>>,
}

impl Pool {
    pub fn new(workers: usize, name: &str) -> Self {
        let (tx, rx) = channel::<Task>();
        let rx: Arc<Mutex<Receiver<Task>>> = Arc::new(Mutex::new(rx));
        for i in 0..workers.max(1) {
            let rx = rx.clone();
            let _ = std::thread::Builder::new().name(format!("{name}-{i}")).spawn(move || loop {
                let task = rx.lock().unwrap_or_else(|e| e.into_inner()).recv();
                match task {
                    // A panic in one song must never take a worker away.
                    Ok(task) => {
                        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(task));
                    }
                    Err(_) => return,
                }
            });
        }
        Pool { tx: Mutex::new(Some(tx)) }
    }

    pub fn submit(&self, f: impl FnOnce() + Send + 'static) {
        if let Some(tx) = self.tx.lock().unwrap().as_ref() {
            let _ = tx.send(Box::new(f));
        }
    }

    /// No new work; workers end once the queue is drained.
    pub fn shutdown(&self) {
        self.tx.lock().unwrap().take();
    }
}
