//! The inspector under the Map sources list: the selected map's problem with
//! its fix, name, opacity, Zoom to, Move to, Move up, Move down and Remove. It sits
//! outside the scrolling list, so it stays in view however long the list is.

use gpui_kit::component::WindowExt as _;
use gpui_kit::component::button::Button;
use gpui_kit::component::button::ButtonVariant;
use gpui_kit::component::slider::Slider;
use gpui_kit::component::{ActiveTheme as _, Disableable as _, Icon, IconName, h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, App, Entity, RenderOnce, SharedString, TestSupportExt as _, Window, div, px,
};

use super::super::backend::{
    Direction, LayerInfo, LayerKind, LayerProblem, SourcesBackend, SourcesSnapshot,
};
use super::super::copy;
use super::super::model::{self, ProblemAction};
use super::{SourcesEvent, SourcesPanel, layer_of, problem_tone};
use crate::assets::Lucide;
use crate::ui::alert::Alert;
use crate::ui::style::{self, ButtonRole};

const PADDING: f32 = style::SPACE_LG;
const GAP: f32 = style::SPACE_MD;
/// Room for "100%" after the opacity slider.
const PERCENT_WIDTH: f32 = style::SPACE_2XL + style::SPACE_LG;

/// Element ids, used by the tests and the driver.
pub const INSPECTOR_ID: &str = "inspector";
pub const INSPECTOR_NAME_ID: &str = "inspector-name";
pub const INSPECTOR_CLOSE_ID: &str = "inspector-close";
pub const INSPECTOR_PROBLEM_ID: &str = "inspector-problem";
pub const INSPECTOR_FIX_ID: &str = "inspector-fix";
pub const INSPECTOR_OPACITY_ID: &str = "inspector-opacity";
pub const INSPECTOR_ZOOM_ID: &str = "inspector-zoom";
pub const INSPECTOR_UP_ID: &str = "inspector-up";
pub const INSPECTOR_DOWN_ID: &str = "inspector-down";
pub const INSPECTOR_REMOVE_ID: &str = "inspector-remove";

/// The inspector for the map selected in the installed panel. Empty while no
/// map is selected.
#[derive(IntoElement)]
pub struct Inspector;

impl RenderOnce for Inspector {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let Some(panel) = super::super::panel(cx) else {
            return gpui_kit::Empty.into_any_element();
        };
        let read = panel.read(cx);
        let Some((source, layer)) = read.selected else {
            return gpui_kit::Empty.into_any_element();
        };
        let Some(info) = layer_of(&read.snapshot, source, layer).cloned() else {
            return gpui_kit::Empty.into_any_element();
        };
        let shown = read.dragged_opacity.unwrap_or(info.opacity);
        let slider = read.opacity.clone();
        let place = Place::of(&read.snapshot, source, layer);
        card(&panel, source, &info, shown, &slider, place, cx)
    }
}

/// Where the map sits in its source's list, which decides the move buttons.
#[derive(Clone, Copy)]
struct Place {
    first: bool,
    last: bool,
}

impl Place {
    fn of(snapshot: &SourcesSnapshot, source: u32, layer: u32) -> Self {
        let layers = snapshot
            .source(source)
            .map_or(&[][..], |s| s.layers.as_slice());
        Self {
            first: layers.first().is_some_and(|l| l.id == layer),
            last: layers.last().is_some_and(|l| l.id == layer),
        }
    }
}

fn card(
    panel: &Entity<SourcesPanel>,
    sid: u32,
    layer: &LayerInfo,
    shown: f32,
    slider: &Entity<gpui_kit::component::slider::SliderState>,
    place: Place,
    cx: &App,
) -> AnyElement {
    v_flex()
        .id(INSPECTOR_ID)
        .test_support()
        .flex_none()
        .p(px(PADDING))
        .gap(px(GAP))
        .bg(style::raised(cx))
        .shadow_md()
        .border_t_1()
        .border_color(style::hairline(cx))
        .child(header(panel, sid, layer, cx))
        .children(problem(panel, sid, layer, cx))
        .child(opacity(layer.id, shown, slider, cx))
        .child(actions(panel, sid, layer, place, cx))
        .into_any_element()
}

fn header(panel: &Entity<SourcesPanel>, sid: u32, layer: &LayerInfo, cx: &App) -> impl IntoElement {
    let close = panel.clone();
    let source = panel
        .read(cx)
        .snapshot
        .source(sid)
        .map_or("", |s| s.name.as_str());
    let details = format!("{} · in {source}", model::kind_label(layer.kind));
    v_flex()
        .gap(px(style::SPACE_XS))
        .child(
            h_flex()
                .gap(px(GAP))
                .child(
                    Icon::new(kind_icon(layer.kind))
                        .size(px(style::ICON))
                        .text_color(style::muted_text(cx)),
                )
                .child(
                    div()
                        .id(INSPECTOR_NAME_ID)
                        .flex_1()
                        .min_w_0()
                        .line_clamp(2)
                        .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                        .text_size(px(style::TEXT_BODY))
                        .test_support()
                        .aria_label(SharedString::from(layer.name.clone()))
                        .child(layer.name.clone()),
                )
                .child(
                    style::icon_button(INSPECTOR_CLOSE_ID, IconName::Close, copy::CLOSE_INSPECTOR)
                        .on_click(move |_, _, cx| close.update(cx, SourcesPanel::deselect)),
                ),
        )
        .child(style::secondary(details, cx).truncate())
}

fn zoom_target(layer: &LayerInfo) -> SourcesEvent {
    match layer.city_view {
        Some((center, zoom)) => SourcesEvent::ZoomCity(center, zoom),
        None => SourcesEvent::ZoomTo(layer.bbox),
    }
}

/// The map's problem with the button that fixes it, when there is one.
fn problem(
    panel: &Entity<SourcesPanel>,
    sid: u32,
    layer: &LayerInfo,
    cx: &App,
) -> Option<AnyElement> {
    let problem = layer.problem.as_ref()?;
    let note = model::problem_note(problem, layer.kind);
    let lid = layer.id;
    let target = zoom_target(layer);
    let fix = note.action.map(|action| {
        let panel = panel.clone();
        let label = match action {
            ProblemAction::Locate => copy::LOCATE,
            ProblemAction::ZoomTo => copy::ZOOM_TO,
            ProblemAction::OpenSettings => copy::OPEN_SETTINGS,
        };
        style::button(INSPECTOR_FIX_ID, ButtonRole::Secondary, label, cx).on_click(
            move |_, _, cx| {
                panel.update(cx, |panel, cx| match action {
                    ProblemAction::Locate => panel.locate(sid, lid, cx),
                    ProblemAction::ZoomTo => cx.emit(target.clone()),
                    ProblemAction::OpenSettings => cx.emit(SourcesEvent::OpenSettings),
                });
            },
        )
    });
    let next_step = panel
        .read(cx)
        .locate_error
        .as_deref()
        .unwrap_or(note.next_step);
    let label = format!("{}. {next_step}", note.text.trim_end_matches('.'));
    let alert = Alert::new(INSPECTOR_PROBLEM_ID, problem_tone(problem), note.text)
        .body(next_step.to_owned())
        .accessible_label(label);
    let alert = match problem {
        LayerProblem::FileMissing(path) => alert.path(model::path_hint(path)),
        _ => alert,
    };
    let alert = match fix {
        Some(fix) => alert.action(fix),
        None => alert,
    };
    Some(alert.into_any_element())
}

fn opacity(
    lid: u32,
    shown: f32,
    slider: &Entity<gpui_kit::component::slider::SliderState>,
    cx: &App,
) -> impl IntoElement {
    h_flex()
        .gap(px(GAP))
        .text_size(px(style::TEXT_SECONDARY))
        .text_color(style::muted_text(cx))
        .child(copy::OPACITY)
        .child(
            div()
                .flex_1()
                .child(Slider::new(slider).accessibility_label(copy::OPACITY)),
        )
        .child(
            div()
                .id(SharedString::from(format!("{INSPECTOR_OPACITY_ID}-{lid}")))
                .w(px(PERCENT_WIDTH))
                .flex()
                .justify_end()
                .text_color(cx.theme().foreground)
                .test_support()
                .role(gpui_kit::Role::Status)
                .aria_label(copy::OPACITY)
                .aria_value(model::percent(shown))
                .child(model::percent(shown)),
        )
}

fn actions(
    panel: &Entity<SourcesPanel>,
    sid: u32,
    layer: &LayerInfo,
    place: Place,
    cx: &App,
) -> impl IntoElement {
    let lid = layer.id;
    let target = zoom_target(layer);
    let zoom = panel.clone();
    let remove = panel.clone();
    let rename = panel.clone();
    let move_map = panel.clone();
    h_flex()
        .gap(px(style::SPACE_XS))
        .child(
            style::button(INSPECTOR_ZOOM_ID, ButtonRole::Ghost, copy::ZOOM_TO, cx)
                .icon(Lucide::Scan)
                .on_click(move |_, _, cx| {
                    zoom.update(cx, |_, cx| cx.emit(target.clone()));
                }),
        )
        .child(
            style::icon_button("inspector-rename", Lucide::Pencil, copy::RENAME).on_click(
                move |_, window, cx| {
                    super::edit::rename_dialog(&rename, sid, Some(lid), window, cx);
                },
            ),
        )
        .child(
            style::icon_button(
                "inspector-move-to",
                Lucide::FolderInput,
                "Move to another source",
            )
            .disabled(panel.read(cx).snapshot.sources.len() < 2)
            .on_click(move |_, window, cx| {
                super::edit::move_dialog(&move_map, sid, lid, window, cx);
            }),
        )
        .child(move_button(
            panel,
            INSPECTOR_UP_ID,
            sid,
            lid,
            Direction::Up,
            place.first,
        ))
        .child(move_button(
            panel,
            INSPECTOR_DOWN_ID,
            sid,
            lid,
            Direction::Down,
            place.last,
        ))
        .child(div().flex_1())
        .child(
            style::button(
                INSPECTOR_REMOVE_ID,
                ButtonRole::Destructive,
                copy::REMOVE_LAYER,
                cx,
            )
            .icon(Lucide::Trash)
            .on_click(move |_, window, cx| confirm_remove(&remove, sid, lid, window, cx)),
        )
}

fn confirm_remove(
    panel: &Entity<SourcesPanel>,
    sid: u32,
    lid: u32,
    window: &mut Window,
    cx: &mut App,
) {
    let snapshot = &panel.read(cx).snapshot;
    let Some(source) = snapshot.source(sid) else {
        return;
    };
    let Some(layer) = layer_of(snapshot, sid, lid) else {
        return;
    };
    let title = format!("Remove “{}”?", layer.name);
    let body = format!("NIMBY Rails stops showing it in {}.", source.name);
    let panel = panel.downgrade();
    window.open_alert_dialog(cx, move |dialog, _, _| {
        let panel = panel.clone();
        dialog
            .title(title.clone())
            .description(body.clone())
            .show_cancel(true)
            .ok_text("Remove map")
            .ok_variant(ButtonVariant::Danger)
            .on_ok(move |_, _, cx| {
                let _ = panel.update(cx, |panel, cx| {
                    panel.change(cx, |b| b.remove_layer(sid, lid));
                });
                true
            })
    });
}

fn move_button(
    panel: &Entity<SourcesPanel>,
    id: &'static str,
    sid: u32,
    lid: u32,
    direction: Direction,
    at_end: bool,
) -> Button {
    let (icon, label) = match direction {
        Direction::Up => (IconName::ArrowUp, copy::MOVE_UP),
        Direction::Down => (IconName::ArrowDown, copy::MOVE_DOWN),
    };
    let panel = panel.clone();
    style::icon_button(id, icon, label)
        .disabled(at_end)
        .on_click(move |_, _, cx| {
            panel.update(cx, |panel, cx| {
                panel.change(cx, |b: &dyn SourcesBackend| {
                    b.move_layer(sid, lid, direction)
                });
            });
        })
}

/// The icon for a layer's kind: files, tile links, map servers.
fn kind_icon(kind: LayerKind) -> Lucide {
    match kind {
        LayerKind::Kmz => Lucide::FileImage,
        LayerKind::GeoJson => Lucide::FileBraces,
        LayerKind::Shp => Lucide::Shapes,
        LayerKind::MbTiles => Lucide::Database,
        LayerKind::Wms | LayerKind::ArcGis => Lucide::Server,
        LayerKind::Wmts | LayerKind::Xyz => Lucide::Grid2x2,
        LayerKind::Apple | LayerKind::Bing => Lucide::Globe,
    }
}
