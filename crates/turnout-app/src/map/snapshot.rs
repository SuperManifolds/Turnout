//! CPU composition for problem reports. Only map layers enter the attachment,
//! never the search box or other window contents.

use std::collections::HashMap;
use std::sync::Arc;

use image::{ImageBuffer, Pixel as _, Rgba, RgbaImage, imageops};
use turnout_core::web_mercator::Rect;

use super::paint::background;
use super::source::decode;
use super::{PACKED_MAX_PX, TileMap};

/// The report worker can compose this frozen view after the window closes.
pub type MapPicture = Box<dyn FnOnce() -> RgbaImage + Send>;

struct PictureTile {
    encoded: Arc<[u8]>,
    clips: Vec<(Rect, Rect)>,
}

impl TileMap {
    /// Capture the visible tiles without pinning GPU handles or upload buffers.
    pub fn snapshot(&self) -> MapPicture {
        let Some(vp) = self.viewport() else {
            return Box::new(RgbaImage::default);
        };
        let color = Rgba(background(self.base.is_dark()).to_be_bytes());
        let layers = self.visible_layers();
        let frame = self.plan_frame(vp, &layers);
        let mut plan = Vec::new();
        for (layer, sprites) in layers.iter().zip(frame.paints) {
            // Clips within one layer never overlap. Group shared ancestors
            // so the worker only decodes each tile once, one at a time.
            let mut tiles = HashMap::new();
            for sprite in sprites {
                tiles
                    .entry(sprite.key)
                    .or_insert_with(|| PictureTile {
                        encoded: self
                            .store
                            .image(&sprite.key)
                            .expect("planned tile")
                            .encoded
                            .clone(),
                        clips: Vec::new(),
                    })
                    .clips
                    .push((sprite.clip, sprite.image));
            }
            plan.push((layer.opacity, tiles));
        }
        Box::new(move || {
            let mut picture =
                RgbaImage::from_pixel(vp.width.round() as u32, vp.height.round() as u32, color);
            for (opacity, tiles) in plan {
                for tile in tiles.into_values() {
                    composite(&mut picture, &tile, opacity);
                }
            }
            picture
        })
    }
}

fn composite(picture: &mut RgbaImage, source: &PictureTile, opacity: f32) {
    let pixels = match decode(&source.encoded, PACKED_MAX_PX) {
        Ok(pixels) => pixels,
        Err(error) => {
            tracing::warn!(%error, "map tile missing from report");
            return;
        }
    };
    let size = pixels.size(0);
    let Some(bytes) = pixels.as_bytes(0) else {
        return;
    };
    let Some(tile) =
        ImageBuffer::<Rgba<u8>, _>::from_raw(size.width.0 as u32, size.height.0 as u32, bytes)
    else {
        return;
    };
    for &(clip, image) in &source.clips {
        // Snap shared clip edges identically. Sample relative to the whole
        // image, even when only a quadrant of an ancestor is visible.
        let right = (clip.right().round() as u32).min(picture.width());
        let bottom = (clip.bottom().round() as u32).min(picture.height());
        for y in clip.y.round() as u32..bottom {
            let v = ((f64::from(y) + 0.5 - image.y) / image.h) as f32;
            for x in clip.x.round() as u32..right {
                let u = ((f64::from(x) + 0.5 - image.x) / image.w) as f32;
                if let Some(Rgba([b, g, r, a])) = imageops::sample_bilinear(&tile, u, v) {
                    let alpha = (f32::from(a) * opacity).round() as u8;
                    picture.get_pixel_mut(x, y).blend(&Rgba([r, g, b, alpha]));
                }
            }
        }
    }
}
