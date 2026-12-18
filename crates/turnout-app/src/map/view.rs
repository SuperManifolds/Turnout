//! Where the map's camera is kept between runs: the `map_view` settings key.
//! [`ViewStore`] is the seam to the settings store, which the shell provides.

use std::sync::Mutex;

use serde::{Deserialize, Serialize};
use turnout_core::map_camera::Camera;
use turnout_core::web_mercator::{LngLat, project, unproject};

/// Where the map opens without a saved view: Paderborn at zoom 14, as before.
pub const DEFAULT_VIEW: MapView = MapView {
    lng: 8.534,
    lat: 52.033,
    zoom: 14.0,
};

/// The `map_view` settings value.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct MapView {
    pub lng: f64,
    pub lat: f64,
    pub zoom: f64,
}

impl MapView {
    #[must_use]
    pub fn camera(self) -> Camera {
        Camera {
            center: project(LngLat {
                lng: self.lng,
                lat: self.lat,
            }),
            zoom: self.zoom,
        }
    }

    #[must_use]
    pub fn of(camera: &Camera) -> Self {
        let LngLat { lng, lat } = unproject(camera.center);
        Self {
            lng,
            lat,
            zoom: camera.zoom,
        }
    }
}

/// Reads and writes the saved camera.
pub trait ViewStore: Send + Sync + 'static {
    fn load(&self) -> Option<MapView>;
    fn save(&self, view: MapView);
}

/// A view store in memory, for tests and the map example.
#[derive(Default)]
pub struct MemoryViewStore(Mutex<Option<MapView>>);

impl MemoryViewStore {
    #[must_use]
    pub fn new(view: Option<MapView>) -> Self {
        Self(Mutex::new(view))
    }
}

impl ViewStore for MemoryViewStore {
    fn load(&self) -> Option<MapView> {
        *self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn save(&self, view: MapView) {
        *self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(view);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_view_round_trips_through_the_camera() {
        let view = MapView::of(&DEFAULT_VIEW.camera());
        assert!((view.lng - DEFAULT_VIEW.lng).abs() < 1e-9);
        assert!((view.lat - DEFAULT_VIEW.lat).abs() < 1e-9);
        assert!((view.zoom - DEFAULT_VIEW.zoom).abs() < 1e-12);
    }

    #[test]
    fn the_settings_value_has_the_documented_shape() {
        let json = serde_json::to_value(DEFAULT_VIEW).expect("serializes");
        assert_eq!(
            json,
            serde_json::json!({"lng": 8.534, "lat": 52.033, "zoom": 14.0})
        );
    }
}
