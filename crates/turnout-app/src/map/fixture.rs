//! Stand-ins for the network: a tile source that serves fixed PNGs per layer
//! and ratio, and a geocoder with fixed answers. Used by tests, the snapshot
//! test and the map example.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};

use futures::future::{BoxFuture, FutureExt as _, ready};

use super::layer::LayerKey;
use super::search::{Geocoder, Place, SearchError};
use super::source::{Fetched, TileError, TileRequest, TileSource};

/// Which kind of layer a request is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Kind {
    Base,
    Group,
    Orm,
}

impl From<LayerKey> for Kind {
    fn from(key: LayerKey) -> Self {
        match key {
            LayerKey::Base => Kind::Base,
            LayerKey::Group(_) => Kind::Group,
            LayerKey::Orm => Kind::Orm,
        }
    }
}

/// Serves one PNG per (kind, ratio) and records every request.
#[derive(Default)]
pub struct FixtureTiles {
    images: HashMap<(Kind, u8), Arc<Vec<u8>>>,
    /// Kinds answered as the busy ORM server does, with a 204.
    evicted: HashSet<Kind>,
    requests: Mutex<Vec<TileRequest>>,
}

impl FixtureTiles {
    /// Adds the PNG served for `kind` at `ratio`.
    #[must_use]
    pub fn with(mut self, kind: Kind, ratio: u8, png: Vec<u8>) -> Self {
        self.images.insert((kind, ratio), Arc::new(png));
        self
    }

    /// Answers every `kind` request with a 204, as the ORM server does when its
    /// queue drops the request.
    #[must_use]
    pub fn evicting(mut self, kind: Kind) -> Self {
        self.evicted.insert(kind);
        self
    }

    /// Solid tiles of the real sizes: base 256/512 px, groups 256 px, ORM
    /// 512 px, each in its own colour.
    #[must_use]
    pub fn solid() -> Self {
        Self::default()
            .with(Kind::Base, 1, solid_png(256, [226, 222, 214, 255]))
            .with(Kind::Base, 2, solid_png(512, [226, 222, 214, 255]))
            .with(Kind::Group, 1, solid_png(256, [40, 120, 200, 96]))
            .with(Kind::Orm, 1, solid_png(512, [200, 40, 40, 128]))
    }

    /// Every request so far, in order.
    #[must_use]
    pub fn requests(&self) -> Vec<TileRequest> {
        self.requests
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }
}

impl TileSource for FixtureTiles {
    fn fetch(&self, request: TileRequest) -> BoxFuture<'static, Result<Fetched, TileError>> {
        let kind = Kind::from(request.layer);
        let image = self.images.get(&(kind, request.ratio)).cloned();
        self.requests
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(request);
        let fetched = if self.evicted.contains(&kind) {
            Fetched::Evicted
        } else {
            image.map_or(Fetched::Empty, |png| Fetched::Bytes(png.to_vec()))
        };
        ready(Ok(fetched)).boxed()
    }
}

/// A PNG of `size` px filled with `rgba`, with a darker one-pixel border so
/// tile edges show.
#[must_use]
pub fn solid_png(size: u32, rgba: [u8; 4]) -> Vec<u8> {
    let border = [rgba[0] / 2, rgba[1] / 2, rgba[2] / 2, rgba[3]];
    let image = image::RgbaImage::from_fn(size, size, |x, y| {
        let edge = x == 0 || y == 0 || x == size - 1 || y == size - 1;
        image::Rgba(if edge { border } else { rgba })
    });
    let mut out = std::io::Cursor::new(Vec::new());
    image
        .write_to(&mut out, image::ImageFormat::Png)
        .expect("an in-memory PNG encode cannot fail");
    out.into_inner()
}

/// Answers every search with the same places, or fails.
pub struct FixtureGeocoder {
    answer: Result<Vec<Place>, SearchError>,
    queries: Mutex<Vec<String>>,
}

impl FixtureGeocoder {
    #[must_use]
    pub fn new(answer: Result<Vec<Place>, SearchError>) -> Self {
        Self {
            answer,
            queries: Mutex::default(),
        }
    }

    /// Every query so far.
    #[must_use]
    pub fn queries(&self) -> Vec<String> {
        self.queries
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }
}

impl Geocoder for FixtureGeocoder {
    fn search(&self, query: String) -> BoxFuture<'static, Result<Vec<Place>, SearchError>> {
        self.queries
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(query);
        ready(self.answer.clone()).boxed()
    }
}
