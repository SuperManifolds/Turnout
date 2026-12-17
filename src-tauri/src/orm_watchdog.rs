//! Finds ORM renders that never return.
//!
//! maplibre-native's `render_tile` waits until every resource the tile needs has
//! loaded, so a request nothing answers blocks it forever, and the blocked call
//! can't be interrupted. Each render worker reports the render it is running here.
//! The watchdog thread in `orm_tiles` collects renders past [`HUNG_RENDER`], fails
//! their tiles, quarantines their keys and starts a replacement worker.

use std::hash::Hash;
use std::num::NonZeroUsize;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use lru::LruCache;

use crate::server_core::UnpoisonExt;

/// A render running longer than this is hung. Twice the HTTP render timeout, so a
/// render that is only slow (a slow download inside it) is left alone.
pub(crate) const HUNG_RENDER: Duration = Duration::from_mins(1);
/// How often the watchdog looks for hung renders.
pub(crate) const WATCHDOG_INTERVAL: Duration = Duration::from_secs(5);
/// How long a key whose render hung fails without rendering, so one bad tile can't
/// take a second worker. It expires so a transient cause gets another try.
const QUARANTINE: Duration = Duration::from_mins(10);
const QUARANTINE_CAPACITY: usize = 256;
/// Most replacement workers started per process. A hung render keeps its thread and
/// renderer forever, so this bounds what a run of bad tiles can hold.
pub(crate) const MAX_REPLACEMENTS: u32 = 32;

/// The render a worker is running: the requested key, the key actually rendered
/// (an overzoomed tile renders its z19 parent) and when it started.
struct Job<K> {
    key: K,
    render_key: K,
    started: Instant,
}

/// One render worker as the watchdog sees it.
pub(crate) struct WorkerSlot<K> {
    pub(crate) id: usize,
    /// The worker's native thread id, where a hang dump can be taken of it.
    thread: Option<u32>,
    job: Mutex<Option<Job<K>>>,
    abandoned: AtomicBool,
}

impl<K> WorkerSlot<K> {
    pub(crate) fn start(&self, key: K, render_key: K) {
        *self.job.lock().unpoison() = Some(Job {
            key,
            render_key,
            started: Instant::now(),
        });
    }

    pub(crate) fn finish(&self) {
        *self.job.lock().unpoison() = None;
    }

    /// Whether the watchdog replaced this worker. It exits once its render returns.
    pub(crate) fn abandoned(&self) -> bool {
        self.abandoned.load(Ordering::SeqCst)
    }
}

/// A render the watchdog gave up on.
pub(crate) struct Hung<K> {
    pub(crate) worker: usize,
    pub(crate) key: K,
    pub(crate) elapsed: Duration,
    /// The hung worker's native thread id (see [`RenderWatch::register`]).
    pub(crate) thread: Option<u32>,
}

pub(crate) struct RenderWatch<K: Hash + Eq> {
    slots: Mutex<Vec<Arc<WorkerSlot<K>>>>,
    /// Render keys whose render hung, with the generation and time it was found.
    quarantine: Mutex<LruCache<K, (u64, Instant)>>,
    replacements: AtomicU32,
    next_id: AtomicUsize,
}

impl<K: Clone + Hash + Eq> RenderWatch<K> {
    /// A watch whose replacement workers are numbered from `first_spare_id`.
    pub(crate) fn new(first_spare_id: usize) -> Self {
        Self {
            slots: Mutex::new(Vec::new()),
            quarantine: Mutex::new(LruCache::new(
                NonZeroUsize::new(QUARANTINE_CAPACITY).expect("nonzero"),
            )),
            replacements: AtomicU32::new(0),
            next_id: AtomicUsize::new(first_spare_id),
        }
    }

    /// Adds worker `id`. Called on the worker's own thread, whose native id it records.
    pub(crate) fn register(&self, id: usize) -> Arc<WorkerSlot<K>> {
        let slot = Arc::new(WorkerSlot {
            id,
            thread: crate::hang_dump::current_thread_id(),
            job: Mutex::new(None),
            abandoned: AtomicBool::new(false),
        });
        self.slots.lock().unpoison().push(Arc::clone(&slot));
        slot
    }

    /// Abandons every render that has run past [`HUNG_RENDER`] at `now`, quarantines
    /// its render key for `generation` and returns them, each once.
    pub(crate) fn take_hung(&self, now: Instant, generation: u64) -> Vec<Hung<K>> {
        let mut hung = Vec::new();
        self.slots.lock().unpoison().retain(|slot| {
            let job = slot.job.lock().unpoison();
            let Some(job) = job.as_ref() else { return true };
            let elapsed = now.saturating_duration_since(job.started);
            if elapsed <= HUNG_RENDER {
                return true;
            }
            slot.abandoned.store(true, Ordering::SeqCst);
            self.quarantine
                .lock()
                .unpoison()
                .put(job.render_key.clone(), (generation, now));
            hung.push(Hung {
                worker: slot.id,
                key: job.key.clone(),
                elapsed,
                thread: slot.thread,
            });
            false
        });
        hung
    }

    /// Whether `render_key` hung under `generation` within the quarantine period.
    pub(crate) fn is_quarantined(&self, render_key: &K, generation: u64, now: Instant) -> bool {
        self.quarantine
            .lock()
            .unpoison()
            .get(render_key)
            .is_some_and(|&(hung_generation, at)| {
                hung_generation == generation && now.saturating_duration_since(at) < QUARANTINE
            })
    }

    /// An id for a replacement worker, or `None` once [`MAX_REPLACEMENTS`] have started.
    pub(crate) fn replacement_id(&self) -> Option<usize> {
        (self.replacements.fetch_add(1, Ordering::SeqCst) < MAX_REPLACEMENTS)
            .then(|| self.next_id.fetch_add(1, Ordering::SeqCst))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const KEY: &str = "signals/16/60294/39327";
    const PARENT: &str = "signals/19/1/2";

    #[test]
    fn a_render_past_the_limit_is_abandoned_and_reported_once() {
        let watch = RenderWatch::new(9);
        let slot = watch.register(3);
        slot.start(KEY, PARENT);
        let later = Instant::now() + HUNG_RENDER + Duration::from_secs(1);

        let hung = watch.take_hung(later, 0);
        assert_eq!(hung.len(), 1);
        assert_eq!((hung[0].worker, hung[0].key), (3, KEY));
        assert!(hung[0].elapsed > HUNG_RENDER);
        assert_eq!(hung[0].thread, crate::hang_dump::current_thread_id());
        assert!(slot.abandoned());
        assert!(
            watch.take_hung(later, 0).is_empty(),
            "a hung render is reported once"
        );
    }

    #[test]
    fn running_and_finished_renders_are_left_alone() {
        let watch = RenderWatch::new(9);
        let running = watch.register(0);
        let finished = watch.register(1);
        running.start(KEY, KEY);
        finished.start(PARENT, PARENT);
        finished.finish();

        assert!(watch
            .take_hung(Instant::now() + HUNG_RENDER / 2, 0)
            .is_empty());
        assert_eq!(
            watch.take_hung(Instant::now() + HUNG_RENDER * 2, 0).len(),
            1
        );
        assert!(!finished.abandoned());
    }

    #[test]
    fn quarantine_holds_the_render_key_for_its_generation_until_it_expires() {
        let watch = RenderWatch::new(9);
        watch.register(0).start(KEY, PARENT);
        let found = Instant::now() + HUNG_RENDER * 2;
        watch.take_hung(found, 4);

        assert!(watch.is_quarantined(&PARENT, 4, found));
        assert!(
            !watch.is_quarantined(&KEY, 4, found),
            "the rendered key is quarantined"
        );
        assert!(
            !watch.is_quarantined(&PARENT, 5, found),
            "an option change lifts it"
        );
        assert!(!watch.is_quarantined(&PARENT, 4, found + QUARANTINE));
    }

    #[test]
    fn replacements_are_numbered_after_the_workers_and_capped() {
        let watch: RenderWatch<&str> = RenderWatch::new(9);
        let ids: Vec<_> = (0..MAX_REPLACEMENTS)
            .map(|_| watch.replacement_id())
            .collect();
        assert_eq!(ids.first(), Some(&Some(9)));
        assert!(ids.iter().all(Option::is_some));
        assert_eq!(watch.replacement_id(), None);
    }
}
