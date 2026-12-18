//! Place search: Nominatim, asked only when the user presses Enter (its usage
//! policy forbids search-as-you-type), at most once a second, with Turnout's
//! User-Agent. A pasted openrailwaymap link skips the search and flies there.

use std::collections::VecDeque;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use futures::future::BoxFuture;
use serde::Deserialize;
use tokio::runtime::Handle;
use turnout_core::orm_url::parse_orm_link;
use turnout_core::web_mercator::{LngLat, LngLatBounds};

use super::http::USER_AGENT;

/// Public Nominatim. The shell may pass another endpoint from settings.
pub const NOMINATIM_URL: &str = "https://nominatim.openstreetmap.org/search";
/// Nominatim's usage policy: at most one request per second.
pub const MIN_INTERVAL: Duration = Duration::from_secs(1);
const RESULT_LIMIT: &str = "5";
const CACHED_QUERIES: usize = 32;
const TIMEOUT: Duration = Duration::from_secs(15);
/// Credit shown with search results, as Nominatim's policy asks.
pub const CREDIT: &str = "Search by Nominatim, © OpenStreetMap contributors";

/// A search result.
#[derive(Debug, Clone, PartialEq)]
pub struct Place {
    pub name: String,
    pub center: LngLat,
    pub bounds: Option<LngLatBounds>,
}

/// Where a search box entry should take the map.
#[derive(Debug, Clone, PartialEq)]
pub enum Query {
    /// An openrailwaymap link's view.
    Link {
        center: LngLat,
        zoom: f64,
    },
    /// Text to search for.
    Text(String),
    Blank,
}

/// Reads what was typed or pasted into the search box.
#[must_use]
pub fn parse_query(text: &str) -> Query {
    let text = text.trim();
    if text.is_empty() {
        return Query::Blank;
    }
    match parse_orm_link(text) {
        Some((zoom, lat, lng)) => Query::Link {
            center: LngLat { lng, lat },
            zoom,
        },
        None => Query::Text(text.to_owned()),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SearchError {
    /// The service could not be reached or answered with an error.
    Unreachable(String),
}

/// Finds places by name. The seam between the search box and the network.
pub trait Geocoder: Send + Sync + 'static {
    fn search(&self, query: String) -> BoxFuture<'static, Result<Vec<Place>, SearchError>>;
}

/// Nominatim over reqwest on the app's tokio runtime.
pub struct Nominatim {
    runtime: Handle,
    client: reqwest::Client,
    url: String,
    state: std::sync::Arc<Mutex<State>>,
}

#[derive(Default)]
struct State {
    last: Option<Instant>,
    cache: VecDeque<(String, Vec<Place>)>,
}

impl Nominatim {
    pub fn new(runtime: Handle, url: Option<String>) -> Result<Self, reqwest::Error> {
        let client = reqwest::Client::builder()
            .user_agent(USER_AGENT)
            .timeout(TIMEOUT)
            .build()?;
        Ok(Self {
            runtime,
            client,
            url: url.unwrap_or_else(|| NOMINATIM_URL.to_owned()),
            state: std::sync::Arc::default(),
        })
    }
}

impl Geocoder for Nominatim {
    fn search(&self, query: String) -> BoxFuture<'static, Result<Vec<Place>, SearchError>> {
        let (client, url, state) = (self.client.clone(), self.url.clone(), self.state.clone());
        let task = self.runtime.spawn(async move {
            if let Some(hit) = lock(&state)
                .cache
                .iter()
                .find(|(q, _)| *q == query)
                .map(|(_, places)| places.clone())
            {
                return Ok(hit);
            }
            let wait = {
                let mut state = lock(&state);
                let now = Instant::now();
                let next = state
                    .last
                    .map_or(now, |last| (last + MIN_INTERVAL).max(now));
                state.last = Some(next);
                next - now
            };
            tokio::time::sleep(wait).await;
            let places = request(&client, &url, &query).await?;
            let mut state = lock(&state);
            if state.cache.len() == CACHED_QUERIES {
                state.cache.pop_front();
            }
            state.cache.push_back((query, places.clone()));
            Ok(places)
        });
        Box::pin(async move {
            task.await
                .unwrap_or_else(|e| Err(SearchError::Unreachable(e.to_string())))
        })
    }
}

fn lock(state: &Mutex<State>) -> std::sync::MutexGuard<'_, State> {
    state
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

async fn request(
    client: &reqwest::Client,
    url: &str,
    query: &str,
) -> Result<Vec<Place>, SearchError> {
    let unreachable = |e: reqwest::Error| SearchError::Unreachable(e.to_string());
    let body = client
        .get(url)
        .query(&[("q", query), ("format", "jsonv2"), ("limit", RESULT_LIMIT)])
        .send()
        .await
        .and_then(reqwest::Response::error_for_status)
        .map_err(unreachable)?
        .bytes()
        .await
        .map_err(unreachable)?;
    parse_places(&body).map_err(|e| SearchError::Unreachable(e.to_string()))
}

/// One result as Nominatim's `jsonv2` format gives it. Coordinates are strings.
#[derive(Deserialize)]
struct RawPlace {
    display_name: String,
    lat: String,
    lon: String,
    /// `[south, north, west, east]`.
    #[serde(default)]
    boundingbox: Option<[String; 4]>,
}

/// Parses Nominatim's `jsonv2` search answer, skipping malformed entries.
pub fn parse_places(body: &[u8]) -> Result<Vec<Place>, serde_json::Error> {
    let raw: Vec<RawPlace> = serde_json::from_slice(body)?;
    Ok(raw.into_iter().filter_map(place).collect())
}

fn place(raw: RawPlace) -> Option<Place> {
    let center = LngLat {
        lng: raw.lon.parse().ok()?,
        lat: raw.lat.parse().ok()?,
    };
    let bounds = raw.boundingbox.and_then(|[south, north, west, east]| {
        Some(LngLatBounds {
            west: west.parse().ok()?,
            south: south.parse().ok()?,
            east: east.parse().ok()?,
            north: north.parse().ok()?,
        })
    });
    Some(Place {
        name: raw.display_name,
        center,
        bounds,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const ANSWER: &str = r#"[
        {"place_id": 1, "display_name": "Leeds, West Yorkshire, England, United Kingdom",
         "lat": "53.7974185", "lon": "-1.5437941",
         "boundingbox": ["53.6989675", "53.9458715", "-1.8004214", "-1.2903516"]},
        {"display_name": "broken", "lat": "north", "lon": "0"}
    ]"#;

    #[test]
    fn nominatim_answers_parse_with_bounds() {
        let places = parse_places(ANSWER.as_bytes()).expect("parses");
        assert_eq!(places.len(), 1);
        let leeds = &places[0];
        assert!((leeds.center.lat - 53.797_418_5).abs() < 1e-9);
        assert!((leeds.center.lng + 1.543_794_1).abs() < 1e-9);
        let bounds = leeds.bounds.expect("bounds");
        assert!((bounds.south - 53.698_967_5).abs() < 1e-9);
        assert!((bounds.east + 1.290_351_6).abs() < 1e-9);
    }

    #[test]
    fn a_pasted_openrailwaymap_link_is_a_view_not_a_search() {
        assert_eq!(
            parse_query(" https://www.openrailwaymap.org/#view=17.33/55.86/-4.25&style=speed "),
            Query::Link {
                center: LngLat {
                    lng: -4.25,
                    lat: 55.86
                },
                zoom: 17.33
            }
        );
        assert_eq!(parse_query("Leeds"), Query::Text("Leeds".into()));
        assert_eq!(parse_query("   "), Query::Blank);
    }
}
