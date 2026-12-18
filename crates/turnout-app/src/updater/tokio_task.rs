//! Runs updater network and install work on the backend's tokio runtime and awaits it
//! from GPUI tasks. `reqwest` needs a tokio runtime and GPUI has none.

use std::future::Future;
use std::io;
use std::pin::Pin;
use std::task::{Context, Poll};

use tokio::runtime::Handle;
use tokio::task::{JoinError, JoinHandle};

/// A task on the tokio runtime. Awaiting it from any executor yields its output; dropping
/// it aborts the task, so dropping the GPUI task that awaits it also cancels the work.
pub(super) struct TokioTask<T>(JoinHandle<T>);

impl<T: Send + 'static> TokioTask<T> {
    pub(super) fn spawn(
        runtime: &Handle,
        future: impl Future<Output = T> + Send + 'static,
    ) -> Self {
        Self(runtime.spawn(future))
    }

    /// Runs blocking file and process work on the runtime's blocking pool. Aborting it
    /// after it started lets it finish, so an install is never cut off halfway.
    pub(super) fn spawn_blocking(
        runtime: &Handle,
        work: impl FnOnce() -> T + Send + 'static,
    ) -> Self {
        Self(runtime.spawn_blocking(work))
    }
}

impl<T> Future for TokioTask<T> {
    type Output = Result<T, JoinError>;

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        Pin::new(&mut self.get_mut().0).poll(cx)
    }
}

impl<T> Drop for TokioTask<T> {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// A task that panicked or was cancelled, as an updater error.
pub(super) fn join_error(error: JoinError) -> turnout_updater::Error {
    turnout_updater::Error::Io(io::Error::other(error))
}
