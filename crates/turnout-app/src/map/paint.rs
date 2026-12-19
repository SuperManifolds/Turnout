//! Drawing the map: one canvas per layer inside a div that carries the layer's
//! opacity (a canvas ignores `opacity`), then the controls on top.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

use gpui::{
    App, BorderStyle, Bounds, ContentMask, Context, Corners, DispatchPhase, Entity, Hsla,
    InteractiveElement, IntoElement, MouseButton, MouseMoveEvent, MouseUpEvent, ParentElement,
    Pixels, Render, SharedString, StatefulInteractiveElement, Styled, UploadedImage, Window,
    canvas, div, outline, px, rgba,
};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{ActiveTheme as _, Icon, IconName, Sizable as _};
use turnout_core::tile_budget::Rung;
use turnout_core::tile_cover::{LevelPolicy, cover};
use turnout_core::web_mercator::Rect;

use super::basemap::UNAVAILABLE_TEXT;
use super::input::BUTTON_ZOOM;
use super::layer::{RASTER_TILE_SIZE, attribution_line, grid};
use super::store::{TileKey, Upload};
use super::{LayerPaint, TileMap, to_bounds, viewport_of};
use crate::ui::style;

const LIGHT_BACKGROUND: u32 = 0xf2ef_e9ff;
const DARK_BACKGROUND: u32 = 0x1e1f_22ff;
const LIGHT_GRID: u32 = 0x0000_0018;
const DARK_GRID: u32 = 0xffff_ff18;
const ATTRIBUTION_TEXT_SIZE: f32 = 10.0;
const EDGE_GAP: f32 = 10.0;
const ATTRIBUTION_PADDING: f32 = 4.0;
/// A pill's padding: the L4 hint and the base map notice.
const PILL_PADDING_X: f32 = 12.0;
const PILL_PADDING_Y: f32 = 6.0;
/// Bottom offset of the zoom buttons, above the attribution line.
const BUTTONS_BOTTOM: f32 = 28.0;
const BASE_FAILED_TEXT: &str =
    "The background map isn't loading. Your overlays and NIMBY Rails still work.";
const L4_HINT: &str = "Hide a layer or zoom in to see the whole map.";

/// One tile image drawn into a clip rectangle, in map-local logical pixels.
pub(super) struct Sprite {
    pub clip: Rect,
    pub image: Rect,
    pub key: TileKey,
    pub tile: Arc<UploadedImage>,
    pub upload: Option<Arc<Upload>>,
}

pub(super) fn background(dark: bool) -> u32 {
    if dark {
        DARK_BACKGROUND
    } else {
        LIGHT_BACKGROUND
    }
}

impl Render for TileMap {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.renders += 1;
        self.scale = window.scale_factor();
        self.step_animation(window);
        let layers = self.visible_layers();
        let frame = Frame::default();
        let dark = self.base.is_dark();
        let placeholder = self.base.unavailable() || self.base_failed;
        let attribution = attribution_line(&layers);

        let mut root = div()
            .id("tile-map")
            .relative()
            .size_full()
            .overflow_hidden()
            .bg(rgba(background(dark)))
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|map, event, _, cx| map.key_down(event, cx)))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|map, event, window, cx| {
                    map.mouse_down(event, window, cx);
                }),
            )
            .on_scroll(cx.listener(|map, event, _, cx| map.scroll(event, cx)))
            .on_pinch(cx.listener(|map, event, _, cx| map.pinch(event, cx)))
            .child(Self::frame_canvas(frame.clone(), cx));
        if placeholder {
            root = root.child(placeholder_grid(self, dark));
        }
        root =
            root.children(layers.iter().enumerate().map(|(index, layer)| {
                layer_canvas(frame.clone(), index, layer.opacity, cx.entity())
            }));
        if placeholder {
            root = root.child(centered_text(UNAVAILABLE_TEXT, cx));
        }
        root.child(
            div()
                .absolute()
                .top(px(EDGE_GAP))
                .left(px(EDGE_GAP))
                .right(px(EDGE_GAP))
                .child(self.search.clone()),
        )
        .children(self.notice().map(|text| notice(text, cx)))
        .child(zoom_buttons(cx))
        .children((!attribution.is_empty()).then(|| attribution_label(attribution, cx)))
    }
}

/// This frame's draw lists, planned in the frame canvas's prepaint, once the
/// map's bounds for this frame are known, and drawn by the layer canvases.
type Frame = Rc<RefCell<Vec<LayerPaint>>>;

impl TileMap {
    fn notice(&self) -> Option<&'static str> {
        if self.base_failed {
            Some(BASE_FAILED_TEXT)
        } else if self.rung == Rung::L4 {
            Some(L4_HINT)
        } else {
            None
        }
    }

    /// An invisible canvas that plans the frame at the map's bounds and,
    /// while a drag is on, follows the pointer anywhere in the window.
    fn frame_canvas(frame: Frame, cx: &mut Context<Self>) -> impl IntoElement {
        let map = cx.entity();
        let map_for_paint = map.clone();
        canvas(
            move |bounds, _, cx: &mut App| {
                let paints = map.update(cx, |map, cx| map.plan_at(bounds, cx));
                *frame.borrow_mut() = paints;
            },
            move |_, (), window, _| {
                let moving = map_for_paint.clone();
                window.on_mouse_event(move |event: &MouseMoveEvent, phase, _, cx| {
                    if phase == DispatchPhase::Bubble && event.dragging() {
                        moving.update(cx, |map, cx| map.drag_to(event.position, cx));
                    }
                });
                let releasing = map_for_paint;
                window.on_mouse_event(move |event: &MouseUpEvent, phase, _, cx| {
                    if phase == DispatchPhase::Bubble && event.button == MouseButton::Left {
                        releasing.update(cx, |map, _| map.drag_end());
                    }
                });
            },
        )
        .absolute()
        .size_full()
    }
}

/// Draws layer `index` of the frame's plan, inside a div that carries the
/// layer's opacity.
fn layer_canvas(
    frame: Frame,
    index: usize,
    opacity: f32,
    map: Entity<TileMap>,
) -> impl IntoElement {
    div().absolute().size_full().opacity(opacity).child(
        canvas(
            |_, _, _| (),
            move |bounds: Bounds<Pixels>, (), window, cx| {
                let ops = frame
                    .borrow_mut()
                    .get_mut(index)
                    .map_or_default(std::mem::take);
                let scale = window.scale_factor();
                let snap = |v: Pixels| px((f32::from(v) * scale).round() / scale);
                let snapped = |rect| {
                    let b = to_bounds(rect, bounds.origin);
                    Bounds::from_corners(b.origin.map(snap), b.bottom_right().map(snap))
                };
                let mut missing = Vec::new();
                for sprite in ops {
                    // GPUI rounds a source crop to whole atlas texels.
                    // Clip the full image with a device-aligned mask instead.
                    let image = snapped(sprite.image);
                    let mask = (sprite.clip != sprite.image).then(|| ContentMask {
                        // GPUI rounds masks outward. Give it the centres of
                        // the first and last pixels, even at fractional scales.
                        bounds: snapped(sprite.clip).inset(px(0.5 / scale)),
                    });
                    let painted = window.with_content_mask(mask, |window| {
                        window.paint_uploaded_image(
                            image,
                            image,
                            Corners::default(),
                            sprite.tile,
                            sprite
                                .upload
                                .as_ref()
                                .and_then(|upload| upload.0.as_bytes(0)),
                            false,
                        )
                    });
                    match painted {
                        Ok(false) => missing.push(sprite.key),
                        Ok(true) => {}
                        Err(error) => tracing::warn!(%error, "map tile upload failed"),
                    }
                }
                if !missing.is_empty() {
                    map.update(cx, |map, cx| {
                        for key in missing {
                            map.restore_tile(key, cx);
                        }
                    });
                }
            },
        )
        .size_full(),
    )
}

/// Faint tile outlines standing in for the base map.
fn placeholder_grid(map: &TileMap, dark: bool) -> impl IntoElement {
    let camera = map.camera;
    let color: Hsla = rgba(if dark { DARK_GRID } else { LIGHT_GRID }).into();
    canvas(
        |_, _, _| (),
        move |bounds: Bounds<Pixels>, (), window, _| {
            let Some(vp) = viewport_of(bounds) else {
                return;
            };
            let grid = grid(RASTER_TILE_SIZE, u8::MAX, None);
            for placed in cover(&camera, vp, &grid, LevelPolicy::Floor) {
                window.paint_quad(outline(
                    to_bounds(placed.rect, bounds.origin),
                    color,
                    BorderStyle::Solid,
                ));
            }
        },
    )
    .absolute()
    .size_full()
}

/// A message in the middle of the map, on a pill so it reads over any
/// tiles behind it.
fn centered_text(text: &'static str, cx: &App) -> impl IntoElement {
    div()
        .absolute()
        .size_full()
        .flex()
        .items_center()
        .justify_center()
        .child(pill(cx).child(text))
}

/// The L4 hint or the base map notice, as a pill at the bottom centre.
fn notice(text: &'static str, cx: &App) -> impl IntoElement {
    div()
        .absolute()
        .bottom(px(BUTTONS_BOTTOM))
        .left_0()
        .right_0()
        .flex()
        .justify_center()
        .child(
            pill(cx)
                .occlude()
                .gap(px(style::SPACE_SM))
                .child(
                    Icon::new(IconName::Info)
                        .size(px(style::ICON_SMALL))
                        .text_color(style::muted_text(cx)),
                )
                .child(text),
        )
}

/// A raised, rounded label in the app theme's popover colours.
fn pill(cx: &App) -> gpui::Div {
    div()
        .flex()
        .items_center()
        .px(px(PILL_PADDING_X))
        .py(px(PILL_PADDING_Y))
        .rounded(px(style::RADIUS_CARD))
        .border_1()
        .border_color(style::hairline(cx))
        .bg(style::raised(cx))
        .shadow_md()
        .text_size(px(style::TEXT_SECONDARY))
        .text_color(cx.theme().popover_foreground)
}

/// Zoom in and out as one raised group, the radius and border of the
/// search box.
fn zoom_buttons(cx: &mut Context<TileMap>) -> impl IntoElement {
    div()
        .absolute()
        .right(px(EDGE_GAP))
        .bottom(px(BUTTONS_BOTTOM))
        .occlude()
        .flex()
        .flex_col()
        .p(px(style::SPACE_XS / 2.0))
        .rounded(px(style::RADIUS_CONTROL))
        .border_1()
        .border_color(style::hairline(cx))
        .bg(style::raised(cx))
        .shadow_md()
        .child(
            Button::new("map-zoom-in")
                .ghost()
                .small()
                .icon(IconName::Plus)
                .tooltip("Zoom in")
                .on_click(cx.listener(|map, _, _, cx| map.zoom_centre(BUTTON_ZOOM, cx))),
        )
        .child(
            Button::new("map-zoom-out")
                .ghost()
                .small()
                .icon(IconName::Minus)
                .tooltip("Zoom out")
                .on_click(cx.listener(|map, _, _, cx| map.zoom_centre(-BUTTON_ZOOM, cx))),
        )
}

fn attribution_label(text: SharedString, cx: &App) -> impl IntoElement {
    let full = text.clone();
    div()
        .id("map-attribution")
        .max_w_full()
        .truncate()
        .tooltip(move |window, cx| {
            gpui_kit::component::tooltip::Tooltip::new(full.clone()).build(window, cx)
        })
        .absolute()
        .right(px(0.0))
        .bottom(px(0.0))
        .occlude()
        .px(px(ATTRIBUTION_PADDING))
        .rounded_tl(px(style::RADIUS_CONTROL))
        .border_1()
        .border_color(style::hairline(cx))
        .bg(style::raised(cx))
        .shadow_md()
        .text_size(px(ATTRIBUTION_TEXT_SIZE))
        .text_color(style::muted_text(cx))
        .child(text)
}
