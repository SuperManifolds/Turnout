//! Why a layer isn't drawing, kept per layer so the UI can say so in words.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde::Serialize;

use crate::server_core::FetchError;

/// Sentry receives the initial warning. Follow-up info lines stay in the local log.
pub const LAYER_HEALTH_TARGET: &str = module_path!();
const SUMMARY_INTERVAL: Duration = Duration::from_mins(5);

mod report;

/// A one-line explanation for the list, plus the server's words for the inspector.
#[derive(Clone, PartialEq, Eq, Serialize)]
pub struct ServerMessage {
    pub cause: String,
    pub detail: String,
}

// A server can echo request credentials in the response body.
impl std::fmt::Debug for ServerMessage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.cause.fmt(f)
    }
}

/// Why a layer's tiles aren't drawing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "reason", content = "detail", rename_all = "camelCase")]
pub enum LayerProblem {
    /// The server couldn't be reached, or kept failing until the retries ran out.
    Network,
    /// The server refused access (403): a key is needed or has expired.
    Forbidden,
    /// The server kept limiting requests (429) past the retry budget.
    Throttled,
    /// The server answered with an error message instead of an image.
    ServerMessage(ServerMessage),
    /// Every tile asked for so far was missing (404), so the layer has drawn nothing.
    NoTilesHere,
    /// The layer's file isn't where it was saved.
    FileMissing(PathBuf),
    /// The layer's file is there but couldn't be read.
    FileUnreadable(String),
}

impl LayerProblem {
    /// The problem for a file layer at `path` that couldn't be loaded because of
    /// `reason`: missing when nothing is at the path, else unreadable.
    #[must_use]
    pub fn for_file(path: &str, reason: String) -> Self {
        if Path::new(path).exists() {
            LayerProblem::FileUnreadable(reason)
        } else {
            LayerProblem::FileMissing(PathBuf::from(path))
        }
    }

    pub(super) fn server(cause: impl Into<String>, detail: impl Into<String>) -> Self {
        Self::ServerMessage(ServerMessage {
            cause: cause.into(),
            detail: detail.into(),
        })
    }
}

impl From<FetchError> for LayerProblem {
    fn from(error: FetchError) -> Self {
        match error {
            FetchError::NotFound => LayerProblem::NoTilesHere,
            FetchError::Forbidden => LayerProblem::Forbidden,
            FetchError::Throttled => LayerProblem::Throttled,
            FetchError::Failed => LayerProblem::Network,
        }
    }
}

/// A layer's health, updated by every fetch of its tiles.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LayerHealth {
    /// Why the layer isn't drawing, or `None` while it is.
    pub problem: Option<LayerProblem>,
    /// Whether a tile was ever fetched. Once one was, a missing tile is sparse
    /// coverage, not a problem.
    served: bool,
    /// Cumulative for the current problem, including the initial warning.
    failures: u64,
    last_report: Option<Instant>,
}

impl LayerHealth {
    /// The health of a layer that can't draw at all because of `problem`.
    #[must_use]
    pub(super) fn unavailable(problem: LayerProblem) -> Self {
        Self {
            problem: Some(problem),
            ..Self::default()
        }
    }

    /// Records one fetch: a success clears the problem, a failure sets it. A
    /// missing tile counts only while the layer has never served one.
    pub(super) fn record<'a>(
        &mut self,
        outcome: Result<(), &'a LayerProblem>,
    ) -> Option<LayerReport<'a>> {
        match outcome {
            Ok(()) => {
                self.served = true;
                self.problem.take()?;
                self.last_report = None;
                Some(LayerReport::Recovered(std::mem::take(&mut self.failures)))
            }
            Err(LayerProblem::NoTilesHere) if self.served => None,
            Err(problem) => self.failure(problem, Instant::now()),
        }
    }

    fn failure<'a>(&mut self, problem: &'a LayerProblem, now: Instant) -> Option<LayerReport<'a>> {
        match (&mut self.problem, problem) {
            (Some(LayerProblem::ServerMessage(previous)), LayerProblem::ServerMessage(current))
                if previous.cause == current.cause =>
            {
                // Details can include tile coordinates. Keep the latest for the inspector.
                previous.detail.clone_from(&current.detail);
            }
            (Some(previous), current) if previous == current => {}
            _ => {
                self.problem = Some(problem.clone());
                self.failures = 1;
                self.last_report = Some(now);
                return Some(LayerReport::Problem(problem));
            }
        }
        self.failures = self.failures.saturating_add(1);
        if self
            .last_report
            .is_some_and(|last| now.duration_since(last) < SUMMARY_INTERVAL)
        {
            return None;
        }
        self.last_report = Some(now);
        Some(LayerReport::Summary(problem, self.failures))
    }
}

/// Decided under the health lock, logged after releasing it.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum LayerReport<'a> {
    Problem(&'a LayerProblem),
    Summary(&'a LayerProblem, u64),
    Recovered(u64),
}

impl LayerReport<'_> {
    pub(super) fn log(self, port: u16, id: u32, source: &impl std::fmt::Display) {
        match self {
            Self::Problem(problem) => tracing::warn!(port, id, "{source}: {problem:?}"),
            Self::Summary(problem, count) => {
                tracing::info!(port, id, "{source}: {count} failures so far: {problem:?}");
            }
            Self::Recovered(count) => {
                tracing::info!(port, id, "{source} recovered after {count} failures");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_missing_tile_before_any_success_means_no_tiles_here() {
        let mut health = LayerHealth::default();
        health.record(Err(&LayerProblem::NoTilesHere));
        assert_eq!(health.problem, Some(LayerProblem::NoTilesHere));
        health.record(Ok(()));
        assert_eq!(health.problem, None, "a success clears it");
    }

    #[test]
    fn a_missing_tile_after_a_success_is_sparse_coverage() {
        let mut health = LayerHealth::default();
        health.record(Ok(()));
        health.record(Err(&LayerProblem::NoTilesHere));
        assert_eq!(health.problem, None);
    }

    #[test]
    fn a_failure_after_a_success_is_a_problem_until_the_next_success() {
        let mut health = LayerHealth::default();
        health.record(Ok(()));
        health.record(Err(&LayerProblem::Throttled));
        assert_eq!(health.problem, Some(LayerProblem::Throttled));
        health.record(Err(&LayerProblem::NoTilesHere));
        assert_eq!(
            health.problem,
            Some(LayerProblem::Throttled),
            "a 404 doesn't hide it"
        );
        health.record(Ok(()));
        assert_eq!(health.problem, None);
    }

    #[test]
    fn changing_tile_details_only_report_once_per_cause() {
        let mut health = LayerHealth::default();
        let now = Instant::now();
        for x in 0..24 {
            let problem = LayerProblem::server(
                "Tile outside the map's coverage",
                format!("Tile column {x} exceeds limit"),
            );
            assert_eq!(
                health.failure(&problem, now),
                (x == 0).then_some(LayerReport::Problem(&problem))
            );
            assert_eq!(health.problem.as_ref(), Some(&problem));
        }
        let changed = LayerProblem::server("Unknown tile grid", "Expected EPSG:3857.");
        assert_eq!(
            health.failure(&changed, now),
            Some(LayerReport::Problem(&changed))
        );
    }

    #[test]
    fn layer_reports_count_failures_and_restart_on_problem_change() {
        let mut health = LayerHealth::default();
        let start = Instant::now();
        let problem = &LayerProblem::Forbidden;
        assert_eq!(
            health.failure(problem, start),
            Some(LayerReport::Problem(problem))
        );
        let due = start + SUMMARY_INTERVAL;
        let before = due
            .checked_sub(Duration::from_secs(1))
            .expect("after start");
        for _ in 0..1000 {
            assert_eq!(health.failure(problem, before), None);
        }
        assert_eq!(
            health.failure(problem, due),
            Some(LayerReport::Summary(problem, 1002))
        );
        assert_eq!(health.failure(problem, due), None);
        assert_eq!(
            health.failure(problem, due + SUMMARY_INTERVAL),
            Some(LayerReport::Summary(problem, 1004))
        );
        let changed = &LayerProblem::Network;
        assert_eq!(
            health.failure(changed, due + SUMMARY_INTERVAL),
            Some(LayerReport::Problem(changed))
        );
        assert_eq!(health.problem.as_ref(), Some(changed));
        assert_eq!(health.record(Ok(())), Some(LayerReport::Recovered(1)));
        assert_eq!(health.record(Ok(())), None);
        assert_eq!(health.record(Err(&LayerProblem::NoTilesHere)), None);
        assert_eq!(
            health.record(Err(changed)),
            Some(LayerReport::Problem(changed))
        );
    }

    #[test]
    fn fetch_errors_map_to_their_problems() {
        assert_eq!(
            LayerProblem::from(FetchError::NotFound),
            LayerProblem::NoTilesHere
        );
        assert_eq!(
            LayerProblem::from(FetchError::Forbidden),
            LayerProblem::Forbidden
        );
        assert_eq!(
            LayerProblem::from(FetchError::Throttled),
            LayerProblem::Throttled
        );
        assert_eq!(
            LayerProblem::from(FetchError::Failed),
            LayerProblem::Network
        );
    }

    #[test]
    fn a_file_problem_tells_missing_from_unreadable() {
        let dir = std::env::temp_dir();
        let missing = dir.join("turnout-health-test-no-such-file.kmz");
        let missing = missing.to_str().expect("utf-8 temp path");
        assert_eq!(
            LayerProblem::for_file(missing, "gone".into()),
            LayerProblem::FileMissing(PathBuf::from(missing))
        );
        let present = dir.to_str().expect("utf-8 temp path");
        assert_eq!(
            LayerProblem::for_file(present, "not a KMZ".into()),
            LayerProblem::FileUnreadable("not a KMZ".into())
        );
    }
}
