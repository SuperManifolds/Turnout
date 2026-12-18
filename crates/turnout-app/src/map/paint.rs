//! Drawing the map: one canvas per layer inside a div that carries the layer's
//! opacity (a canvas ignores `opacity`), then the controls on top.

use std::sync::Arc;

use gpui::{
    App, BorderStyle, Bounds, Context, Corners, DispatchPhase, Hsla, InteractiveElement,
    IntoElement, MouseButton, MouseMoveEvent, MouseUpEvent, ParentElement, Pixels, Render,
    RenderImage, SharedString, Styled, Window, canvas, div, outline, px, rgba,
};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{ActiveTheme as _, Icon, IconName, Sizable as _};
use turnout_core::map_camera::Viewport;
use turnout_core::tile_budget::Rung;
use turnout_core::tile_cover::{LevelPolicy, cover};
use turnout_core::web_mercator::Rect;

use super::basemap::UNAVAILABLE_TEXT;
use super::input::BUTTON_ZOOM;
use super::layer::{RASTER_TILE_SIZE, attribution_line, grid};
use super::{LayerPaint, TileMap, to_bounds};
use crate::ui::style;

const LIGHT_BACKGROUND: u32 = 0xf2ef_e9ff;
const DARK_BACKGROUND: u32 = 0x1e1f_22ff;
const LIGHT_GRID: u32 = 0x0000_0018;
const DARK_GRID: u32 = 0xffff_ff18;
/// The map's controls and labels use the app theme's raised surface; the
/// attribution lets a little of the map show through.
const ATTRIBUTION_OPACITY: f32 = 0.85;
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
#[derive(Clone)]
pub(crate) struct Sprite {
    pub clip: Rect,
    pub image: Rect,
    pub tile: Arc<RenderImage>,
}

impl Render for TileMap {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.renders += 1;
        self.scale = window.scale_factor();
        self.step_animation(window);
        let paints = self.plan_frame(cx);
        let dark = matches!(self.base, super::basemap::BaseMap::Carto { dark: true, .. });
        let placeholder = self.base.unavailable() || self.base_failed;
        let attribution = attribution_line(&self.visible_layers());

        let mut root = div()
            .id("tile-map")
            .relative()
            .size_full()
            .overflow_hidden()
            .bg(rgba(if dark {
                DARK_BACKGROUND
            } else {
                LIGHT_BACKGROUND
            }))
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
            .child(self.frame_canvas(cx));
        if placeholder {
            root = root.child(placeholder_grid(self, dark));
        }
        root = root.children(paints.into_iter().map(layer_canvas));
        if placeholder {
            root = root.child(centered_text(UNAVAILABLE_TEXT, cx));
        }
        root.child(
            div()
                .absolute()
                .top(px(EDGE_GAP))
                .left(px(EDGE_GAP))
                .child(self.search.clone()),
        )
        .children(self.notice().map(|text| notice(text, cx)))
        .child(zoom_buttons(cx))
        .children((!attribution.is_empty()).then(|| attribution_label(attribution, cx)))
    }
}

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

    /// An invisible canvas that tracks the map's bounds and, while a drag is
    /// on, follows the pointer anywhere in the window.
    fn frame_canvas(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let map = cx.entity();
        let known = self.bounds;
        let map_for_paint = map.clone();
        canvas(
            move |bounds, _, cx: &mut App| {
                if bounds != known {
                    cx.defer(move |cx| map.update(cx, |map, cx| map.set_bounds(bounds, cx)));
                }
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

fn layer_canvas(paint: LayerPaint) -> impl IntoElement {
    let LayerPaint { opacity, ops } = paint;
    div().absolute().size_full().opacity(opacity).child(
        canvas(
            |_, _, _| (),
            move |bounds: Bounds<Pixels>, (), window, _| {
                for sprite in ops {
                    // A failed paint leaves the cell empty for this frame only.
                    let _ = window.paint_image(
                        to_bounds(sprite.clip, bounds.origin),
                        to_bounds(sprite.image, bounds.origin),
                        Corners::default(),
                        sprite.tile,
                        0,
                        false,
                    );
                }
            },
        )
        .size_full(),
    )
}

/// Faint tile outlines standing in for the base map.
fn placeholder_grid(map: &TileMap, dark: bool) -> impl IntoElement {
    let cells: Vec<Rect> = map.viewport().map_or_else(Vec::new, |vp: Viewport| {
        let grid = grid(RASTER_TILE_SIZE, u8::MAX, None);
        cover(&map.camera, vp, &grid, LevelPolicy::Floor)
            .into_iter()
            .map(|placed| placed.rect)
            .collect()
    });
    let color: Hsla = rgba(if dark { DARK_GRID } else { LIGHT_GRID }).into();
    canvas(
        |_, _, _| (),
        move |bounds, (), window, _| {
            for cell in cells {
                window.paint_quad(outline(
                    to_bounds(cell, bounds.origin),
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
    div()
        .absolute()
        .right(px(0.0))
        .bottom(px(0.0))
        .occlude()
        .px(px(ATTRIBUTION_PADDING))
        .rounded_tl(px(style::RADIUS_CONTROL))
        .bg(style::raised(cx).opacity(ATTRIBUTION_OPACITY))
        .text_size(px(ATTRIBUTION_TEXT_SIZE))
        .text_color(style::muted_text(cx))
        .child(text)
}
