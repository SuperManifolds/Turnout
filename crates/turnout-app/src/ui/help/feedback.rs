//! Sentry user feedback for "Report a problem".
//!
//! sentry-rust has no feedback item, so the envelope is written here as Sentry's
//! JavaScript SDK writes it: a `feedback` item carrying an event with
//! `contexts.feedback`, then the attachments in the same envelope. The client
//! sends it as a raw envelope, the way the Tauri app forwarded the JavaScript
//! feedback form's envelopes.
//!
//! [`prepare`] runs where the report was made, so the event gets that thread's
//! Sentry scope (release, contexts, breadcrumbs). [`Outgoing::send`] encodes the
//! map picture and sends, and can run on any thread.

use std::io::Write as _;
use std::sync::Arc;

use image::codecs::jpeg::JpegEncoder;
use image::imageops::{self, FilterType};
use image::{DynamicImage, RgbaImage};
use serde_json::{Value, json};

/// Attachment name of the log tail, as Turnout's error events name it.
pub const LOG_TAIL_NAME: &str = "log-tail.txt";
/// Attachment name of the map picture.
pub const MAP_PICTURE_NAME: &str = "map.jpg";
/// The picture's longest side, so a large window doesn't send megabytes.
pub const MAP_PICTURE_MAX_SIDE: u32 = 1600;
const MAP_PICTURE_QUALITY: u8 = 85;
/// Where the report came from, shown on the feedback in Sentry.
const FEEDBACK_SOURCE: &str = "report_a_problem";
const PLATFORM: &str = "native";

/// Why a report can't be sent.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FeedbackError {
    /// Crash reporting is off, so no Sentry client runs.
    CrashReportingOff,
}

/// A feedback event bound to the Sentry client that will send it.
pub struct Outgoing {
    client: Arc<sentry::Client>,
    event: Value,
}

/// One file sent with the report.
struct Part {
    filename: &'static str,
    content_type: &'static str,
    bytes: Vec<u8>,
}

/// Whether reports can be sent from this thread: crash reporting is on.
#[must_use]
pub fn can_send() -> bool {
    sentry::Hub::current().client().is_some()
}

/// Builds the feedback event with this thread's Sentry scope applied.
pub fn prepare(message: &str, contact_email: Option<&str>) -> Result<Outgoing, FeedbackError> {
    let hub = sentry::Hub::current();
    let client = hub.client().ok_or(FeedbackError::CrashReportingOff)?;
    let options = client.options();
    let event = sentry::protocol::Event {
        level: sentry::Level::Info,
        platform: PLATFORM.into(),
        release: options.release.clone(),
        environment: options.environment.clone(),
        ..Default::default()
    };
    let event = hub
        .configure_scope(|scope| scope.apply_to_event(event.clone()))
        .unwrap_or(event);
    let mut event = serde_json::to_value(&event).unwrap_or_else(|_| json!({}));
    let mut feedback = json!({ "message": message, "source": FEEDBACK_SOURCE });
    if let Some(email) = contact_email {
        feedback["contact_email"] = json!(email);
    }
    event["type"] = json!("feedback");
    event["contexts"]["feedback"] = feedback;
    Ok(Outgoing { client, event })
}

impl Outgoing {
    /// The event id, as Sentry shows it.
    #[must_use]
    pub fn event_id(&self) -> Option<&str> {
        self.event["event_id"].as_str()
    }

    /// Sends the feedback with the log tail and, when there is one, the map.
    pub fn send(self, log_tail: String, map: Option<&RgbaImage>) {
        let mut parts = vec![Part {
            filename: LOG_TAIL_NAME,
            content_type: "text/plain",
            bytes: log_tail.into_bytes(),
        }];
        parts.extend(map.and_then(map_jpeg).map(|bytes| Part {
            filename: MAP_PICTURE_NAME,
            content_type: "image/jpeg",
            bytes,
        }));
        let bytes = envelope(&self.event, &parts);
        match sentry::Envelope::from_bytes_raw(bytes) {
            Ok(envelope) => self.client.send_envelope(envelope),
            Err(error) => tracing::error!("problem report not sent: {error}"),
        }
    }
}

/// The map scaled to [`MAP_PICTURE_MAX_SIDE`] as a JPEG, or `None` for an empty
/// picture or an encoder failure.
fn map_jpeg(map: &RgbaImage) -> Option<Vec<u8>> {
    let (width, height) = map.dimensions();
    let longest = width.max(height);
    if longest == 0 {
        return None;
    }
    let scale = (f64::from(MAP_PICTURE_MAX_SIDE) / f64::from(longest)).min(1.0);
    let scaled = if scale < 1.0 {
        let fit = |side: u32| ((f64::from(side) * scale).round() as u32).max(1);
        imageops::resize(map, fit(width), fit(height), FilterType::Triangle)
    } else {
        map.clone()
    };
    let rgb = DynamicImage::ImageRgba8(scaled).into_rgb8();
    let mut jpeg = Vec::new();
    match JpegEncoder::new_with_quality(&mut jpeg, MAP_PICTURE_QUALITY).encode_image(&rgb) {
        Ok(()) => Some(jpeg),
        Err(error) => {
            tracing::warn!("problem report sent without the map picture: {error}");
            None
        }
    }
}

/// The envelope: a header naming the event, the `feedback` item, then one
/// `attachment` item per part.
fn envelope(event: &Value, parts: &[Part]) -> Vec<u8> {
    let payload = serde_json::to_vec(event).unwrap_or_default();
    let mut out = Vec::new();
    let header = json!({ "event_id": event["event_id"] });
    write_item(&mut out, &header, None);
    write_item(
        &mut out,
        &json!({ "type": "feedback", "length": payload.len() }),
        Some(&payload),
    );
    for part in parts {
        let header = json!({
            "type": "attachment",
            "length": part.bytes.len(),
            "filename": part.filename,
            "content_type": part.content_type,
        });
        write_item(&mut out, &header, Some(&part.bytes));
    }
    out
}

fn write_item(out: &mut Vec<u8>, header: &Value, payload: Option<&[u8]>) {
    // Writing to a Vec can't fail.
    let _ = serde_json::to_writer(&mut *out, header);
    out.push(b'\n');
    if let Some(payload) = payload {
        let _ = out.write_all(payload);
        out.push(b'\n');
    }
}

/// Reads an envelope back into its header and items, for tests.
#[cfg(any(test, feature = "test-support"))]
pub mod parse {
    use serde_json::Value;

    /// One envelope item: its header and payload.
    pub struct Item {
        pub header: Value,
        pub payload: Vec<u8>,
    }

    /// The envelope header and items of `bytes`.
    #[must_use]
    pub fn envelope(bytes: &[u8]) -> (Value, Vec<Item>) {
        let (header, mut rest) = line(bytes);
        let header = serde_json::from_slice(header).expect("envelope header is JSON");
        let mut items = Vec::new();
        while !rest.is_empty() {
            let (item_header, after) = line(rest);
            let item_header: Value =
                serde_json::from_slice(item_header).expect("item header is JSON");
            let length = item_header["length"].as_u64().expect("item has a length") as usize;
            items.push(Item {
                header: item_header,
                payload: after[..length].to_vec(),
            });
            rest = after.get(length + 1..).unwrap_or_default();
        }
        (header, items)
    }

    /// The envelope as Sentry would receive it.
    #[must_use]
    pub fn captured(envelope: &sentry::Envelope) -> Vec<u8> {
        let mut bytes = Vec::new();
        envelope
            .to_writer(&mut bytes)
            .expect("an envelope writes to a Vec");
        bytes
    }

    fn line(bytes: &[u8]) -> (&[u8], &[u8]) {
        let end = bytes
            .iter()
            .position(|b| *b == b'\n')
            .unwrap_or(bytes.len());
        (&bytes[..end], bytes.get(end + 1..).unwrap_or_default())
    }
}

#[cfg(test)]
mod tests {
    use image::{GenericImageView as _, Rgba};

    use super::parse;
    use super::*;

    const MESSAGE: &str = "The signals overlay stopped drawing past zoom 15 around Bergen.";
    const EMAIL: &str = "jameson@example.org";
    const LOG_TAIL: &str = "[   12.034s  WARN turnout_backend::orm_tiles] slow render z=15\n";

    fn map() -> RgbaImage {
        RgbaImage::from_fn(2400, 1200, |x, y| {
            Rgba([(x % 256) as u8, (y % 256) as u8, 128, 255])
        })
    }

    #[test]
    fn the_feedback_event_carries_its_attachments() {
        let map = map();
        let envelopes = sentry::test::with_captured_envelopes(|| {
            let outgoing = prepare(MESSAGE, Some(EMAIL)).expect("a test client is bound");
            outgoing.send(LOG_TAIL.to_owned(), Some(&map));
        });
        assert_eq!(envelopes.len(), 1);
        let (header, items) = parse::envelope(&parse::captured(&envelopes[0]));
        assert_eq!(items.len(), 3, "the feedback, the log tail and the map");

        let feedback: Value = serde_json::from_slice(&items[0].payload).expect("feedback is JSON");
        assert_eq!(items[0].header["type"], "feedback");
        assert_eq!(feedback["type"], "feedback");
        assert_eq!(feedback["event_id"], header["event_id"]);
        assert_eq!(feedback["contexts"]["feedback"]["message"], MESSAGE);
        assert_eq!(feedback["contexts"]["feedback"]["contact_email"], EMAIL);

        assert_eq!(items[1].header["type"], "attachment");
        assert_eq!(items[1].header["filename"], LOG_TAIL_NAME);
        assert_eq!(items[1].header["content_type"], "text/plain");
        assert_eq!(items[1].payload, LOG_TAIL.as_bytes());

        assert_eq!(items[2].header["type"], "attachment");
        assert_eq!(items[2].header["filename"], MAP_PICTURE_NAME);
        assert_eq!(items[2].header["content_type"], "image/jpeg");
        let picture = image::load_from_memory(&items[2].payload).expect("the map is a JPEG");
        assert_eq!(
            picture.dimensions(),
            (MAP_PICTURE_MAX_SIDE, MAP_PICTURE_MAX_SIDE / 2)
        );
    }

    #[test]
    fn a_report_without_a_map_or_email_still_sends_the_log() {
        let envelopes = sentry::test::with_captured_envelopes(|| {
            prepare(MESSAGE, None)
                .expect("a test client is bound")
                .send(LOG_TAIL.to_owned(), None);
        });
        let (_, items) = parse::envelope(&parse::captured(&envelopes[0]));
        assert_eq!(items.len(), 2);
        let feedback: Value = serde_json::from_slice(&items[0].payload).expect("feedback is JSON");
        assert!(
            feedback["contexts"]["feedback"]
                .get("contact_email")
                .is_none()
        );
        assert_eq!(items[1].header["filename"], LOG_TAIL_NAME);
    }

    #[test]
    fn without_crash_reporting_nothing_can_be_sent() {
        let hub = Arc::new(sentry::Hub::new(None, Arc::default()));
        sentry::Hub::run(hub, || {
            assert!(!can_send());
            assert_eq!(
                prepare(MESSAGE, None).err(),
                Some(FeedbackError::CrashReportingOff)
            );
        });
    }
}
