//! Short-lived background operations. Drop the receiver to cancel all site
//! requests and outstanding helper processes owned by the operation.
use eframe::egui;
use std::future::Future;
use std::sync::{
    atomic::{AtomicUsize, Ordering},
    mpsc, Arc,
};

pub(crate) struct Job<T> {
    _cancel: tokio::sync::oneshot::Sender<()>,
    progress: Arc<AtomicUsize>,
    result: mpsc::Receiver<Result<T, String>>,
}

impl<T: Send + 'static> Job<T> {
    pub fn start<F, Fut>(ctx: &egui::Context, name: &str, work: F) -> Self
    where
        F: FnOnce(Arc<AtomicUsize>) -> Fut + Send + 'static,
        Fut: Future<Output = Result<T, String>> + 'static,
    {
        let (tx, result) = mpsc::channel();
        let (cancel, stop) = tokio::sync::oneshot::channel();
        let progress = Arc::new(AtomicUsize::new(0));
        let count = progress.clone();
        let ctx = ctx.clone();
        let _ = std::thread::Builder::new().name(format!("klippo-{name}")).spawn(move || {
            let outcome = tokio::runtime::Builder::new_current_thread().enable_all().build().map_err(|e| e.to_string()).and_then(|rt| {
                rt.block_on(async move {
                    tokio::select! {
                        biased;
                        _=stop=>Err("Cancelled.".into()),
                        done=work(count)=>done,
                    }
                })
            });
            if tx.send(outcome).is_ok() {
                ctx.request_repaint_of(egui::ViewportId::ROOT);
            }
        });
        Self { _cancel: cancel, progress, result }
    }

    pub fn done(&self) -> usize {
        self.progress.load(Ordering::Relaxed)
    }
    pub fn poll(&self) -> Option<Result<T, String>> {
        match self.result.try_recv() {
            Ok(result) => Some(result),
            Err(mpsc::TryRecvError::Empty) => None,
            Err(_) => Some(Err("The background task stopped. Try again.".into())),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn closing_picker_cancels_outstanding_work() {
        use std::time::Duration;
        struct Guard(mpsc::Sender<()>);
        impl Drop for Guard {
            fn drop(&mut self) {
                let _ = self.0.send(());
            }
        }
        let (started, rx) = mpsc::channel();
        let (tx, dropped) = mpsc::channel();
        let job = Job::<()>::start(&egui::Context::default(), "test", move |_| async move {
            let _guard = Guard(tx);
            started.send(()).unwrap();
            std::future::pending().await
        });
        rx.recv_timeout(Duration::from_secs(3)).unwrap();
        drop(job);
        dropped.recv_timeout(Duration::from_secs(3)).unwrap();
    }
}
