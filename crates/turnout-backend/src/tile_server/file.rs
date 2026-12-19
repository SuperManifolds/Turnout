//! File content prepared before changing a group's live layers.

use super::{
    LayerKind, LayerProblem, RuntimeData, ServerHandle, SourceDef, WEB_MERCATOR_EXTENT,
    decode_images,
};
use crate::error::{CommandError, CommandResult};
use crate::server_core::UnpoisonExt;
use turnout_core::kml::OverlayData;

pub(crate) struct FileLayer {
    bbox: (f64, f64, f64, f64),
    source: SourceDef,
    runtime: Option<RuntimeData>,
}

impl FileLayer {
    pub(crate) fn geometry(
        data: OverlayData,
        path: Option<String>,
        kind: LayerKind,
    ) -> Option<Self> {
        let mut bounds = Vec::with_capacity(data.placemarks.len());
        let bbox = data.bbox_with_features(|extent| bounds.push(extent))?;
        let images = decode_images(&data);
        Some(Self {
            bbox,
            source: SourceDef::file(kind, path),
            runtime: Some(RuntimeData::File {
                data,
                images,
                bounds,
            }),
        })
    }

    pub(crate) fn mbtiles(path: String) -> CommandResult<Self> {
        let conn = rusqlite::Connection::open_with_flags(
            &path,
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )
        .map_err(|e| CommandError::Io(format!("Failed to open MBTiles: {e}")))?;

        // Opening a database alone also succeeds for empty and unrelated files.
        conn.prepare("SELECT tile_data, zoom_level, tile_column, tile_row FROM tiles LIMIT 0")
            .map_err(|e| CommandError::Invalid(format!("Can't read MBTiles tiles: {e}")))?;
        let bbox = conn
            .query_row(
                "SELECT value FROM metadata WHERE name = 'bounds'",
                [],
                |row| row.get::<_, String>(0),
            )
            .ok()
            .and_then(|s| {
                let parts: Vec<f64> = s.split(',').filter_map(|p| p.parse().ok()).collect();
                if parts.len() == 4 {
                    Some((parts[0], parts[1], parts[2], parts[3]))
                } else {
                    None
                }
            })
            .unwrap_or(WEB_MERCATOR_EXTENT);

        let max_zoom = conn
            .query_row("SELECT MAX(zoom_level) FROM tiles", [], |row| {
                row.get::<_, u8>(0)
            })
            .unwrap_or(super::MAX_ZOOM);

        Ok(Self {
            bbox,
            source: SourceDef::MbTiles { path, max_zoom },
            runtime: None,
        })
    }
}

impl ServerHandle {
    pub(crate) fn add_file(&self, file: FileLayer, name: String) -> u32 {
        let id = self.next_id();
        if let Some(runtime) = file.runtime {
            self.state.runtime.write().unpoison().insert(id, runtime);
        }
        self.push_layer(super::Layer {
            id,
            name,
            bbox: file.bbox,
            visible: true,
            hidden_by_group: false,
            opacity: 1.0,
            source: file.source,
        });
        id
    }

    /// Check again under the layer lock: the user could have moved, removed
    /// or already repaired this map while the file was being parsed.
    pub(crate) fn relink_file(&self, id: u32, file: FileLayer) -> CommandResult<()> {
        let mut layers = self.state.layers.write().unpoison();
        let layer = layers
            .iter_mut()
            .find(|l| l.id == id)
            .ok_or_else(|| CommandError::NotFound("Map not found".into()))?;
        if !matches!(
            self.layer_health(id).problem,
            Some(LayerProblem::FileMissing(_) | LayerProblem::FileUnreadable(_))
        ) {
            return Err(CommandError::Invalid(
                "This map doesn't need a replacement file.".into(),
            ));
        }
        if layer.kind() != file.source.kind() {
            return Err(CommandError::Invalid(
                "Choose the same type of file as the original map.".into(),
            ));
        }
        if let SourceDef::MbTiles { path, .. } = &file.source {
            // The replacement may be a new database at the old path.
            self.state.mbtiles_conns.lock().unpoison().pop(path);
        }
        layer.source = file.source;
        layer.bbox = file.bbox;
        if let Some(runtime) = file.runtime {
            self.state.runtime.write().unpoison().insert(id, runtime);
        }
        self.state.health.lock().unpoison().remove(&id);
        self.clear_cache();
        Ok(())
    }
}
