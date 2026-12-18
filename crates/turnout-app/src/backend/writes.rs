//! Ordered UI writes. Queue at the call site, before the returned future is
//! polled: closing a window can drop the reply but must not cancel its save.

use std::sync::{Arc, Mutex, PoisonError, mpsc};

use futures::channel::oneshot;
use turnout_app::ui::settings::BoxFuture;

type Job = Box<dyn FnOnce() + Send>;

#[derive(Clone)]
pub(super) struct Writes {
    tx: mpsc::Sender<Job>,
    camera: Arc<Mutex<Option<Job>>>,
    camera_error: Arc<Mutex<Option<String>>>,
}

impl Writes {
    pub fn start() -> std::io::Result<Self> {
        let (tx, rx) = mpsc::channel::<Job>();
        std::thread::Builder::new()
            .name("turnout-settings".into())
            .spawn(move || {
                for job in rx {
                    job();
                }
            })?;
        Ok(Self {
            tx,
            camera: Arc::default(),
            camera_error: Arc::default(),
        })
    }

    pub fn enqueue<T: Send + 'static>(
        &self,
        write: impl FnOnce() -> Result<T, String> + Send + 'static,
    ) -> BoxFuture<Result<T, String>> {
        let (tx, rx) = oneshot::channel();
        // On a disconnected queue, dropping the job closes the reply channel.
        let _ = self.tx.send(Box::new(move || {
            let result = write();
            if let Err(error) = &result {
                tracing::warn!("couldn't save settings: {error}");
            }
            let _ = tx.send(result);
        }));
        Box::pin(async move {
            rx.await
                .map_err(|_| "The settings worker stopped.".to_owned())?
        })
    }

    pub fn camera(&self, write: impl FnOnce() -> Result<(), String> + Send + 'static) {
        let error = self.camera_error.clone();
        let job = Box::new(move || {
            let result = write();
            *error.lock().unwrap_or_else(PoisonError::into_inner) = result.err();
        });
        let slot = self.camera.clone();
        if slot
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .replace(job)
            .is_some()
        {
            return;
        }
        if self
            .tx
            .send(Box::new(move || {
                let pending = slot.lock().unwrap_or_else(PoisonError::into_inner).take();
                if let Some(job) = pending {
                    job();
                }
            }))
            .is_err()
        {
            *self
                .camera_error
                .lock()
                .unwrap_or_else(PoisonError::into_inner) =
                Some("The settings worker stopped.".into());
        }
    }

    pub fn camera_error(&self) -> Option<String> {
        self.camera_error
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// Only at process exit or restart, before stopping the servers.
    pub fn flush(&self) {
        let (tx, rx) = mpsc::channel();
        if self
            .tx
            .send(Box::new(move || {
                let _ = tx.send(());
            }))
            .is_err()
            || rx.recv().is_err()
        {
            tracing::error!("the settings worker stopped before shutdown");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ui_writes_are_ordered_off_thread_and_keep_only_the_latest_camera() {
        let writes = Writes::start().expect("worker");
        let (release, wait) = mpsc::channel();
        let (tx, rx) = mpsc::channel();
        let caller = std::thread::current().id();
        let first = writes.enqueue(move || {
            assert_ne!(caller, std::thread::current().id());
            wait.recv().expect("release worker");
            Ok(())
        });
        for n in [1, 2, 3] {
            let tx = tx.clone();
            writes.camera(move || {
                tx.send(n).expect("camera");
                Ok(())
            });
        }
        drop(writes.enqueue(move || {
            tx.send(4).expect("preference");
            Ok(())
        }));
        release.send(()).expect("release");
        writes.flush();
        futures::executor::block_on(first).expect("first write");
        assert_eq!(rx.try_iter().collect::<Vec<_>>(), [3, 4]);
        let failed = writes.enqueue(|| Err::<(), _>("disk full".to_owned()));
        assert_eq!(
            futures::executor::block_on(failed),
            Err("disk full".to_owned())
        );
    }
}
