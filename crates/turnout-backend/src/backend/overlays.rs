//! Overlay groups and their layers: the map sources NIMBY Rails reads.

use std::future::Future;
use std::path::PathBuf;

use crate::arcgis::{self, ArcGisServiceInfo};
use crate::cartometro::{self, CartoMetroInfo};
use crate::error::{CommandError, CommandResult};
use crate::overlay::{self, OverlayStatus, SavedLayer};
use crate::wms::{self, WmsLayerInfo};
use crate::wmts::{self, WmtsLayerInfo};

use super::Backend;
use super::start::apple_refresher;

/// Which way to move a group or layer in its list.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Direction {
    Up,
    Down,
}

impl Direction {
    fn as_str(self) -> &'static str {
        match self {
            Self::Up => "up",
            Self::Down => "down",
        }
    }
}

/// The kind of a tile-template layer added with [`Backend::add_xyz_layer`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TemplateKind {
    #[default]
    Xyz,
    Wmts,
    Apple,
    Bing,
}

impl TemplateKind {
    fn as_str(self) -> &'static str {
        match self {
            Self::Xyz => "xyz",
            Self::Wmts => "wmts",
            Self::Apple => "apple",
            Self::Bing => "bing",
        }
    }
}

/// A path as the overlay code keeps it.
fn path_string(path: &std::path::Path) -> CommandResult<String> {
    path.to_str()
        .map(String::from)
        .ok_or_else(|| CommandError::Invalid(format!("{} is not valid UTF-8", path.display())))
}

impl Backend {
    /// The groups and their layers, with each group's tile and `TileJSON` URLs.
    #[must_use]
    pub fn overlay_status(&self) -> OverlayStatus {
        overlay::get_overlay_status(&self.inner.overlays)
    }

    /// Adds an empty group on the next free port.
    pub fn create_group(
        &self,
        name: String,
    ) -> impl Future<Output = CommandResult<OverlayStatus>> + Send + 'static {
        self.spawn(|inner| async move {
            overlay::create_group(&inner.overlays, inner.store.as_ref(), name).await
        })
    }

    pub fn remove_group(&self, group_id: u32) -> OverlayStatus {
        overlay::remove_group(&self.inner.overlays, self.inner.store.as_ref(), group_id)
    }

    pub fn reorder_group(&self, group_id: u32, direction: Direction) -> OverlayStatus {
        overlay::reorder_group(
            &self.inner.overlays,
            self.inner.store.as_ref(),
            group_id,
            direction.as_str(),
        )
    }

    pub fn rename_group(&self, group_id: u32, name: String) -> OverlayStatus {
        overlay::rename_group(
            &self.inner.overlays,
            self.inner.store.as_ref(),
            group_id,
            name,
        )
    }

    pub fn set_group_visible(&self, group_id: u32, visible: bool) -> OverlayStatus {
        overlay::set_group_visible(
            &self.inner.overlays,
            self.inner.store.as_ref(),
            group_id,
            visible,
        )
    }

    /// Adds a KMZ/KML, Shapefile, `GeoJSON` or `MBTiles` file to a group (the
    /// first group, created when there is none, for `None`).
    pub fn add_overlay_file(
        &self,
        path: PathBuf,
        group_id: Option<u32>,
    ) -> impl Future<Output = CommandResult<OverlayStatus>> + Send + 'static {
        self.spawn(move |inner| async move {
            let path = path_string(&path)?;
            overlay::add_overlay(&inner.overlays, inner.store.as_ref(), path, group_id).await
        })
    }

    /// The layers a WMS service offers.
    pub fn fetch_wms_layers(
        &self,
        url: String,
    ) -> impl Future<Output = CommandResult<Vec<WmsLayerInfo>>> + Send + 'static {
        self.spawn(|_| async move {
            wms::get_capabilities(&url)
                .await
                .map_err(CommandError::Network)
        })
    }

    pub fn add_wms_layer(
        &self,
        url: String,
        layer_name: String,
        display_name: String,
        group_id: Option<u32>,
    ) -> impl Future<Output = CommandResult<OverlayStatus>> + Send + 'static {
        self.spawn(move |inner| async move {
            let store = inner.store.as_ref();
            overlay::add_wms_layer(
                &inner.overlays,
                store,
                url,
                layer_name,
                display_name,
                group_id,
            )
            .await
        })
    }

    /// The map services in an `ArcGIS` REST services folder.
    pub fn fetch_arcgis_services(
        &self,
        url: String,
    ) -> impl Future<Output = CommandResult<Vec<ArcGisServiceInfo>>> + Send + 'static {
        self.spawn(|_| async move {
            arcgis::list_services(&url)
                .await
                .map_err(CommandError::Network)
        })
    }

    pub fn add_arcgis_layer(
        &self,
        url: String,
        service_name: String,
        display_name: String,
        group_id: Option<u32>,
    ) -> impl Future<Output = CommandResult<OverlayStatus>> + Send + 'static {
        self.spawn(move |inner| async move {
            let store = inner.store.as_ref();
            overlay::add_arcgis_layer(
                &inner.overlays,
                store,
                url,
                service_name,
                display_name,
                group_id,
            )
            .await
        })
    }

    /// The layers a WMTS service offers, each with its tile template.
    pub fn fetch_wmts_layers(
        &self,
        url: String,
    ) -> impl Future<Output = CommandResult<Vec<WmtsLayerInfo>>> + Send + 'static {
        self.spawn(|_| async move {
            wmts::get_capabilities(&url)
                .await
                .map_err(CommandError::Network)
        })
    }

    /// Adds a tile-template layer (`{z}`/`{x}`/`{y}`, or `{q}` for Bing).
    pub fn add_xyz_layer(
        &self,
        url_template: String,
        display_name: String,
        group_id: Option<u32>,
        kind: TemplateKind,
    ) -> impl Future<Output = CommandResult<OverlayStatus>> + Send + 'static {
        self.spawn(move |inner| async move {
            let store = inner.store.as_ref();
            let kind = Some(kind.as_str().to_owned());
            overlay::add_xyz_layer(
                &inner.overlays,
                store,
                url_template,
                display_name,
                group_id,
                kind,
            )
            .await
        })
    }

    pub fn add_mbtiles_layer(
        &self,
        path: PathBuf,
        display_name: String,
        group_id: Option<u32>,
    ) -> impl Future<Output = CommandResult<OverlayStatus>> + Send + 'static {
        self.spawn(move |inner| async move {
            let path = path_string(&path)?;
            overlay::add_mbtiles_layer(
                &inner.overlays,
                inner.store.as_ref(),
                path,
                display_name,
                group_id,
            )
            .await
        })
    }

    /// Reconnects a missing or unreadable file without deleting the layer.
    pub fn relink_file(
        &self,
        group_id: u32,
        layer_id: u32,
        path: PathBuf,
    ) -> impl Future<Output = CommandResult<OverlayStatus>> + Send + 'static {
        self.spawn(move |inner| async move {
            tokio::task::spawn_blocking(move || {
                overlay::relink_file(
                    &inner.overlays,
                    inner.store.as_ref(),
                    group_id,
                    layer_id,
                    path_string(&path)?,
                )
            })
            .await
            .map_err(|e| CommandError::Other(format!("Couldn't load the file: {e}")))?
        })
    }

    pub fn move_layer(
        &self,
        layer_id: u32,
        from_group_id: u32,
        to_group_id: u32,
    ) -> CommandResult<OverlayStatus> {
        overlay::move_layer(
            &self.inner.overlays,
            self.inner.store.as_ref(),
            layer_id,
            from_group_id,
            to_group_id,
        )
    }

    /// Removes a layer, keeping its group and port even when the group is empty.
    pub fn remove_layer(&self, group_id: u32, layer_id: u32) -> OverlayStatus {
        overlay::remove_overlay(
            &self.inner.overlays,
            self.inner.store.as_ref(),
            group_id,
            layer_id,
        )
    }

    /// A layer's stored form, kept by the UI to undo its removal with
    /// [`restore_layer`](Self::restore_layer).
    #[must_use]
    pub fn saved_layer(&self, group_id: u32, layer_id: u32) -> Option<SavedLayer> {
        overlay::saved_layer(&self.inner.overlays, group_id, layer_id)
    }

    /// Puts a layer back from its stored form, at the end of group `group_id`.
    pub fn restore_layer(&self, group_id: u32, layer: &SavedLayer) -> CommandResult<OverlayStatus> {
        let apple = super::start::apple_creds(&self.inner.settings());
        overlay::restore_layer(
            &self.inner.overlays,
            self.inner.store.as_ref(),
            group_id,
            layer,
            &apple,
        )
    }

    pub fn rename_layer(&self, group_id: u32, layer_id: u32, name: String) -> OverlayStatus {
        overlay::rename_layer(
            &self.inner.overlays,
            self.inner.store.as_ref(),
            group_id,
            layer_id,
            name,
        )
    }

    pub fn reorder_layer(
        &self,
        group_id: u32,
        layer_id: u32,
        direction: Direction,
    ) -> OverlayStatus {
        overlay::reorder_layer(
            &self.inner.overlays,
            self.inner.store.as_ref(),
            group_id,
            layer_id,
            direction.as_str(),
        )
    }

    pub fn set_layer_visible(&self, group_id: u32, layer_id: u32, visible: bool) -> OverlayStatus {
        overlay::set_layer_visible(
            &self.inner.overlays,
            self.inner.store.as_ref(),
            group_id,
            layer_id,
            visible,
        )
    }

    pub fn set_layer_opacity(&self, group_id: u32, layer_id: u32, opacity: f32) -> OverlayStatus {
        overlay::set_layer_opacity(
            &self.inner.overlays,
            self.inner.store.as_ref(),
            group_id,
            layer_id,
            opacity,
        )
    }

    /// Rewrites every Apple layer with credentials the user pasted.
    pub fn update_apple_urls(
        &self,
        access_key: &str,
        map_version: Option<&str>,
        sat_version: Option<&str>,
    ) -> OverlayStatus {
        overlay::apply_apple_credentials(&self.inner.overlays, access_key, map_version, sat_version)
    }

    /// Fetches fresh Apple Maps credentials now (the "Refresh now" button).
    pub fn refresh_apple_token(&self) -> impl Future<Output = CommandResult<()>> + Send + 'static {
        self.spawn(|inner| async move { apple_refresher(&inner).refresh_once().await.map(|_| ()) })
    }

    // --- CartoMetro ---

    /// Makes sure the `CartoMetro` proxy runs and returns its cities, each with
    /// the tile template to add as a layer.
    pub fn start_cartometro(
        &self,
    ) -> impl Future<Output = CommandResult<CartoMetroInfo>> + Send + 'static {
        self.spawn(|inner| async move { cartometro::start_cartometro(&inner.cartometro).await })
    }

    pub fn stop_cartometro(&self) {
        cartometro::stop_cartometro(&self.inner.cartometro);
    }
}
