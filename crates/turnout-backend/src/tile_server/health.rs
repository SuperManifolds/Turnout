//! Why a layer isn't drawing, kept per layer so the UI can say so in words.

use std::path::{Path, PathBuf};

use serde::Serialize;

use crate::server_core::FetchError;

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
}

impl LayerHealth {
    /// The health of a layer that can't draw at all because of `problem`.
    #[must_use]
    pub(super) fn unavailable(problem: LayerProblem) -> Self {
        Self {
            problem: Some(problem),
            served: false,
        }
    }

    /// Records one fetch: a success clears the problem, a failure sets it. A
    /// missing tile counts only while the layer has never served one.
    pub(super) fn record(&mut self, outcome: Result<(), &LayerProblem>) {
        match outcome {
            Ok(()) => {
                self.problem = None;
                self.served = true;
            }
            Err(LayerProblem::NoTilesHere) if self.served => {}
            Err(problem) => self.problem = Some(problem.clone()),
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
