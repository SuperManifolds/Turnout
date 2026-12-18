//! Why a layer isn't drawing, kept per layer so the UI can say so in words.

use std::path::{Path, PathBuf};

use quick_xml::Reader;
use quick_xml::events::Event;
use serde::Serialize;

use crate::server_core::FetchError;

/// Longest server error message kept, in characters. Enough for a sentence,
/// short enough for a line under a layer row.
const SERVER_MESSAGE_MAX_CHARS: usize = 200;
/// Shown when a server's error response has no text at all.
const EMPTY_SERVER_MESSAGE: &str = "no message";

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
    ServerMessage(String),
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

    /// The problem for a server error `body`: its first line of text, with XML
    /// or HTML markup stripped.
    #[must_use]
    pub fn server_message(body: &str) -> Self {
        let text = markup_text(body).unwrap_or_else(|| body.to_owned());
        let line = text.lines().map(str::trim).find(|l| !l.is_empty());
        let message = line.unwrap_or(EMPTY_SERVER_MESSAGE);
        LayerProblem::ServerMessage(message.chars().take(SERVER_MESSAGE_MAX_CHARS).collect())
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

/// The first non-empty text inside a markup `body`, or `None` when the body
/// isn't markup or has no text.
fn markup_text(body: &str) -> Option<String> {
    if !body.trim_start().starts_with('<') {
        return None;
    }
    let mut reader = Reader::from_str(body);
    loop {
        let text = match reader.read_event() {
            Ok(Event::Text(e)) => e.unescape().map_or_default(std::borrow::Cow::into_owned),
            Ok(Event::CData(e)) => String::from_utf8_lossy(&e.into_inner()).into_owned(),
            Ok(Event::Eof) | Err(_) => return None,
            Ok(_) => continue,
        };
        if !text.trim().is_empty() {
            return Some(text);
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
    fn a_wms_service_exception_gives_its_message() {
        let body = r#"<?xml version="1.0" encoding="UTF-8"?>
<ServiceExceptionReport version="1.1.1">
  <ServiceException code="LayerNotDefined">
    Layer &quot;raudtee&quot; is not defined
  </ServiceException>
</ServiceExceptionReport>"#;
        assert_eq!(
            LayerProblem::server_message(body),
            LayerProblem::ServerMessage("Layer \"raudtee\" is not defined".into())
        );
    }

    #[test]
    fn a_cdata_message_and_an_html_page_give_their_text() {
        let cdata = "<ServiceExceptionReport><ServiceException><![CDATA[msWMSLoadGetMapParams(): missing BBOX]]></ServiceException></ServiceExceptionReport>";
        assert_eq!(
            LayerProblem::server_message(cdata),
            LayerProblem::ServerMessage("msWMSLoadGetMapParams(): missing BBOX".into())
        );
        let html = "<html><head><title>502 Bad Gateway</title></head><body></body></html>";
        assert_eq!(
            LayerProblem::server_message(html),
            LayerProblem::ServerMessage("502 Bad Gateway".into())
        );
    }

    #[test]
    fn a_plain_text_message_gives_its_first_line_capped() {
        let body = format!("\n  Service unavailable: {}\nsecond line", "x".repeat(400));
        let LayerProblem::ServerMessage(message) = LayerProblem::server_message(&body) else {
            panic!("a server message");
        };
        assert!(message.starts_with("Service unavailable: x"));
        assert_eq!(message.chars().count(), SERVER_MESSAGE_MAX_CHARS);
        assert_eq!(
            LayerProblem::server_message("   "),
            LayerProblem::ServerMessage(EMPTY_SERVER_MESSAGE.into())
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
