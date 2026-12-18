//! CPU composition for problem reports. Only map layers enter the attachment,
//! never the search box or other window contents.

use image::{ImageBuffer, Pixel as _, Rgba, RgbaImage, imageops};

use super::TileMap;
use super::paint::{Sprite, background};

impl TileMap {
    /// The visible tiles at one pixel per logical pixel. The report encoder
    /// scales the picture down for large windows.
    #[must_use]
    pub fn snapshot(&self) -> RgbaImage {
        let Some(vp) = self.viewport() else {
            return RgbaImage::default();
        };
        let mut picture = RgbaImage::from_pixel(
            vp.width.round() as u32,
            vp.height.round() as u32,
            Rgba(background(self.base.is_dark()).to_be_bytes()),
        );
        let layers = self.visible_layers();
        let frame = self.plan_frame(vp, &layers);
        for (layer, sprites) in layers.iter().zip(frame.paints) {
            for sprite in sprites {
                composite(&mut picture, &sprite, layer.opacity);
            }
        }
        picture
    }
}

fn composite(picture: &mut RgbaImage, sprite: &Sprite, opacity: f32) {
    let size = sprite.tile.size(0);
    let Some(bytes) = sprite.tile.as_bytes(0) else {
        return;
    };
    let Some(tile) =
        ImageBuffer::<Rgba<u8>, _>::from_raw(size.width.0 as u32, size.height.0 as u32, bytes)
    else {
        return;
    };
    // Snap shared clip edges identically. Sample relative to the whole
    // image, even when only a quadrant of an ancestor is visible.
    let clip = sprite.clip;
    let image = sprite.image;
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
