//! A std-only unbounded channel whose receiver is a future, so a GPUI
//! foreground task can await what tray-icon handlers and the instance
//! listener thread send from other threads.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::task::{Poll, Waker};

struct Shared<T> {
    queue: Mutex<(VecDeque<T>, Option<Waker>)>,
    senders: AtomicUsize,
}

/// The sending half of [`channel`]. Any thread may send.
pub struct Sender<T>(Arc<Shared<T>>);

/// The receiving half of [`channel`], awaited on one task.
pub struct Receiver<T>(Arc<Shared<T>>);

/// An unbounded channel. Its senders are the tray menu, the tray icon and the
/// instance listener, which send at human speed, so the queue stays short.
pub fn channel<T>() -> (Sender<T>, Receiver<T>) {
    let shared = Arc::new(Shared {
        queue: Mutex::new((VecDeque::new(), None)),
        senders: AtomicUsize::new(1),
    });
    (Sender(Arc::clone(&shared)), Receiver(shared))
}

impl<T> Sender<T> {
    /// Queues `value` and wakes the receiver.
    pub fn send(&self, value: T) {
        let waker = {
            let mut queue = self.0.queue.lock().unwrap_or_else(PoisonError::into_inner);
            queue.0.push_back(value);
            queue.1.take()
        };
        if let Some(waker) = waker {
            waker.wake();
        }
    }
}

impl<T> Clone for Sender<T> {
    fn clone(&self) -> Self {
        self.0.senders.fetch_add(1, Ordering::SeqCst);
        Self(Arc::clone(&self.0))
    }
}

impl<T> Drop for Sender<T> {
    fn drop(&mut self) {
        if self.0.senders.fetch_sub(1, Ordering::SeqCst) != 1 {
            return;
        }
        let waker = self
            .0
            .queue
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .1
            .take();
        if let Some(waker) = waker {
            waker.wake();
        }
    }
}

impl<T> Receiver<T> {
    /// The next value, or `None` once every sender is gone and the queue is empty.
    pub async fn recv(&mut self) -> Option<T> {
        std::future::poll_fn(|cx| {
            let mut queue = self.0.queue.lock().unwrap_or_else(PoisonError::into_inner);
            if let Some(value) = queue.0.pop_front() {
                return Poll::Ready(Some(value));
            }
            if self.0.senders.load(Ordering::SeqCst) == 0 {
                return Poll::Ready(None);
            }
            queue.1 = Some(cx.waker().clone());
            Poll::Pending
        })
        .await
    }

    /// The next queued value without waiting.
    #[cfg(test)]
    pub fn try_recv(&mut self) -> Option<T> {
        self.0
            .queue
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .0
            .pop_front()
    }
}

#[cfg(test)]
mod tests {
    use std::future::Future;

    use super::*;

    #[test]
    fn values_arrive_in_order_across_threads() {
        let (sender, mut receiver) = channel();
        let other = sender.clone();
        std::thread::spawn(move || {
            other.send(1);
            other.send(2);
        })
        .join()
        .expect("sender thread");
        sender.send(3);
        assert_eq!(receiver.try_recv(), Some(1));
        assert_eq!(receiver.try_recv(), Some(2));
        assert_eq!(receiver.try_recv(), Some(3));
        assert_eq!(receiver.try_recv(), None);
    }

    #[test]
    fn recv_ends_once_every_sender_is_dropped() {
        let (sender, mut receiver) = channel::<u8>();
        sender.send(7);
        drop(sender);
        let waker = Waker::noop();
        let mut task = std::task::Context::from_waker(waker);
        assert_eq!(
            std::pin::pin!(receiver.recv()).poll(&mut task),
            Poll::Ready(Some(7))
        );
        assert_eq!(
            std::pin::pin!(receiver.recv()).poll(&mut task),
            Poll::Ready(None)
        );
    }
}
