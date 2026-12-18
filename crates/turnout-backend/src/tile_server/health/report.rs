//! Read service exceptions only for failed tile requests. Both OGC and
//! `ArcGIS` servers can send them with HTTP 200, even as image/png.

use quick_xml::Reader;
use quick_xml::events::Event;
use reqwest::StatusCode;
use serde::Deserialize;

use super::LayerProblem;

/// Limit parsing of untrusted pages and the text retained per layer.
const REPORT_BYTES: usize = 32 * 1024;
const MESSAGE_CHARS: usize = 2048;

#[derive(Default)]
struct Report {
    code: String,
    locator: String,
    text: String,
}

#[derive(Deserialize)]
struct ArcError {
    code: u16,
    message: String,
    #[serde(default)]
    details: Vec<String>,
}

impl LayerProblem {
    pub(in crate::tile_server) fn server_message(
        body: &[u8],
        status: StatusCode,
        layer: Option<&str>,
    ) -> Self {
        let bytes = &body[..body.len().min(REPORT_BYTES)];
        let text = std::str::from_utf8(bytes)
            .unwrap_or_default()
            .trim_start_matches('\u{feff}')
            .trim();
        let report = if text.starts_with('<') {
            markup_report(text)
        } else if text.starts_with('{') {
            arc_report(text).unwrap_or_default()
        } else if text.contains(|c: char| c.is_control() && !c.is_whitespace()) {
            Report::default()
        } else {
            Report {
                text: text.to_owned(),
                ..Report::default()
            }
        };
        let cause = report.cause(status, layer, body.is_empty());
        let mut detail = report.text;
        if detail.is_empty() {
            detail = report.code;
        }
        if status != StatusCode::OK {
            detail = if detail.is_empty() {
                format!("HTTP {status}")
            } else {
                format!("HTTP {status} {detail}")
            };
        }
        Self::server(
            cause,
            detail.chars().take(MESSAGE_CHARS).collect::<String>(),
        )
    }
}

fn arc_report(body: &str) -> Option<Report> {
    #[derive(Deserialize)]
    struct Response {
        error: ArcError,
    }
    let error = serde_json::from_str::<Response>(body).ok()?.error;
    let mut lines = vec![error.message];
    lines.extend(error.details);
    Some(Report {
        code: error.code.to_string(),
        text: lines.join("\n"),
        ..Report::default()
    })
}

fn markup_report(body: &str) -> Report {
    let mut reader = Reader::from_str(body);
    let mut report = Report::default();
    let mut fallback = String::new();
    let mut in_message = false;
    loop {
        let text = match reader.read_event() {
            Ok(Event::Start(tag) | Event::Empty(tag)) => {
                let name = tag.local_name();
                if matches!(name.as_ref(), b"ServiceException" | b"Exception") {
                    for attr in tag.attributes().flatten() {
                        let field = match attr.key.as_ref() {
                            b"code" | b"exceptionCode" => &mut report.code,
                            b"locator" => &mut report.locator,
                            _ => continue,
                        };
                        if field.is_empty() {
                            *field = String::from_utf8_lossy(&attr.value).into_owned();
                        }
                    }
                }
                in_message = matches!(name.as_ref(), b"ServiceException" | b"ExceptionText");
                continue;
            }
            Ok(Event::End(_)) => {
                in_message = false;
                continue;
            }
            Ok(Event::Text(e)) => e.unescape().map_or_default(std::borrow::Cow::into_owned),
            Ok(Event::CData(e)) => String::from_utf8_lossy(&e.into_inner()).into_owned(),
            Ok(Event::Eof) | Err(_) => break,
            Ok(_) => continue,
        };
        let text = text.trim();
        if text.is_empty() {
            continue;
        }
        if in_message {
            if !report.text.is_empty() {
                report.text.push('\n');
            }
            report.text.push_str(text);
        } else if fallback.is_empty() {
            fallback.push_str(text);
        }
    }
    if report.text.is_empty() {
        report.text = fallback;
    }
    report
}

impl Report {
    fn cause(&self, status: StatusCode, layer: Option<&str>, empty: bool) -> String {
        let code = self.code.to_ascii_lowercase();
        let text = self.text.to_ascii_lowercase();
        let parameter = self.locator.to_ascii_lowercase();
        if code == "layernotdefined"
            || text.contains("layernotdefined")
            || text.contains("invalid layer")
            || text.contains("unknown layer")
            || (code == "invalidparametervalue" && matches!(parameter.as_str(), "layer" | "layers"))
        {
            return layer.map_or_else(
                || "Unknown map layer".into(),
                |name| format!("The map server doesn't know layer {name}"),
            );
        }
        if text.contains("service")
            && (text.contains("not found") || text.contains("does not exist"))
        {
            return "Map service not found".into();
        }
        if text.contains("service unavailable") || text.contains("service is not available") {
            return "Map service unavailable".into();
        }
        let cause = match code.as_str() {
            "invalidcrs" | "invalidsrs" => "Unsupported map projection",
            "invalidformat" => "Unsupported tile format",
            "stylenotdefined" => "Unknown map style",
            "tileoutofrange" => "Tile outside the map's coverage",
            "invalidparametervalue" => match parameter.as_str() {
                "tilematrixset" => "Unknown tile grid",
                "tilematrix" => "Unsupported zoom level",
                "style" => "Unknown map style",
                "format" => "Unsupported tile format",
                _ => "Invalid map request",
            },
            "missingparametervalue" => "Missing map setting",
            "operationnotsupported" => "Unsupported map request",
            _ => return self.status_cause(status, empty),
        };
        cause.into()
    }

    fn status_cause(&self, status: StatusCode, empty: bool) -> String {
        // ArcGIS can return an HTTP-style error code inside a 200 response.
        match self.code.parse().unwrap_or(status.as_u16()) {
            204 => "No tile returned".into(),
            400 => "Invalid map request".into(),
            401 | 499 => "Access key required".into(),
            403 => "Access denied".into(),
            404 | 410 => "Map service not found".into(),
            408 | 504 => "Map server timed out".into(),
            429 => "Too many requests".into(),
            498 => "Invalid or expired access key".into(),
            502 | 503 => "Map service unavailable".into(),
            500..=599 => "Map server failed".into(),
            _ if !status.is_success() => format!("Map request failed (HTTP {})", status.as_u16()),
            _ if empty => "No tile returned".into(),
            _ if !self.code.is_empty() => "Map request rejected".into(),
            _ => "Unreadable tile image".into(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mapserver_cdata_keeps_the_cause_after_the_first_line() {
        let message = "msWMSLoadGetMapParams(): WMS server error.\nInvalid layer(s) given in the LAYERS parameter";
        let xml = format!(
            "<ServiceExceptionReport><ServiceException><![CDATA[{message}]]></ServiceException></ServiceExceptionReport>"
        );
        assert_eq!(
            LayerProblem::server_message(xml.as_bytes(), StatusCode::BAD_REQUEST, Some("raudtee")),
            LayerProblem::server(
                "The map server doesn't know layer raudtee",
                format!("HTTP 400 Bad Request {message}")
            )
        );
    }

    #[test]
    fn wmts_uses_the_exception_code_and_locator_and_keeps_each_message() {
        let xml = br#"<ows:ExceptionReport>
          <ows:Exception exceptionCode="InvalidParameterValue" locator="TileMatrixSet">
            <ows:ExceptionText>Unknown grid &amp; origin</ows:ExceptionText>
            <ows:ExceptionText>Expected EPSG:3857.</ows:ExceptionText>
          </ows:Exception></ows:ExceptionReport>"#;
        assert_eq!(
            LayerProblem::server_message(xml, StatusCode::OK, None),
            LayerProblem::server(
                "Unknown tile grid",
                "Unknown grid & origin\nExpected EPSG:3857."
            )
        );
    }

    #[test]
    fn arcgis_details_explain_the_generic_error() {
        let body = br#"{"error":{"code":400,"message":"Unable to complete operation.","details":["Service RailNetwork not found."]}}"#;
        assert_eq!(
            LayerProblem::server_message(body, StatusCode::OK, None),
            LayerProblem::server(
                "Map service not found",
                "Unable to complete operation.\nService RailNetwork not found."
            )
        );
        let auth = br#"{"error":{"code":498,"message":"Invalid token."}}"#;
        assert_eq!(
            LayerProblem::server_message(auth, StatusCode::OK, None),
            LayerProblem::server("Invalid or expired access key", "Invalid token.")
        );
    }

    #[test]
    fn http_failures_keep_the_status_and_plain_detail() {
        let html = b"<html><head><title>Upstream down</title></head><body></body></html>";
        assert_eq!(
            LayerProblem::server_message(html, StatusCode::BAD_GATEWAY, None),
            LayerProblem::server(
                "Map service unavailable",
                "HTTP 502 Bad Gateway Upstream down"
            )
        );
        assert_eq!(
            LayerProblem::server_message(b"", StatusCode::NO_CONTENT, None),
            LayerProblem::server("No tile returned", "HTTP 204 No Content")
        );
        assert_eq!(
            LayerProblem::server_message(b"\x89PNG", StatusCode::OK, None),
            LayerProblem::server("Unreadable tile image", "")
        );
    }

    #[test]
    fn plain_text_is_bounded_in_characters() {
        let text = format!("Service unavailable: {}", "å".repeat(MESSAGE_CHARS));
        let LayerProblem::ServerMessage(message) =
            LayerProblem::server_message(text.as_bytes(), StatusCode::OK, None)
        else {
            panic!("a server message");
        };
        assert!(message.detail.starts_with("Service unavailable: å"));
        assert_eq!(message.detail.chars().count(), MESSAGE_CHARS);
    }
}
