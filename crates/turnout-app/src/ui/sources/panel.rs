//! The "Your map sources" sidebar section: one card per NIMBY Rails map source,
//! with its link, NIMBY Rails status, visibility, order and layers.

use std::collections::HashSet;
use std::rc::Rc;
use std::time::Instant;

use gpui_kit::component::button::{Button, ButtonVariant, ButtonVariants as _};
use gpui_kit::component::empty::{Empty, EmptyContent, EmptyDescription, EmptyHeader, EmptyTitle};
use gpui_kit::component::slider::{Slider, SliderEvent, SliderState};
use gpui_kit::component::tag::Tag;
use gpui_kit::component::{ActiveTheme as _, IconName, Sizable as _, WindowExt as _};
use gpui_kit::prelude::*;
use gpui_kit::{
    App, ClickEvent, ClipboardItem, Context, Entity, EventEmitter, Hsla, Role, SharedString,
    TestSupportExt as _, Window, div, px,
};

use super::add_dialog::AddMapDialog;
use super::backend::{
    Direction, HeldEntry, LayerInfo, SourceInfo, SourcesBackend, SourcesSnapshot,
};
use super::copy;
use super::model::{self, HeldKind, ProblemAction, StatusDot};

mod inspector;

pub use inspector::{
    INSPECTOR_CLOSE_ID, INSPECTOR_DOWN_ID, INSPECTOR_FIX_ID, INSPECTOR_ID, INSPECTOR_NAME_ID,
    INSPECTOR_OPACITY_ID, INSPECTOR_PROBLEM_ID, INSPECTOR_REMOVE_ID, INSPECTOR_UP_ID,
    INSPECTOR_ZOOM_ID, Inspector,
};

const SECTION_GAP: f32 = 12.;
const CARD_PADDING: f32 = 10.;
const ROW_GAP: f32 = 6.;
const DOT_SIZE: f32 = 8.;
const DOT_BORDER: f32 = 1.5;
const DIALOG_WIDTH: f32 = 560.;
const OPACITY_STEP: f32 = 0.05;
/// The two ends of the opacity slider.
const OPACITY_RANGE: (f32, f32) = (0.0, 1.0);

/// Requests the panel sends to the rest of the app.
#[derive(Clone, Debug, PartialEq)]
pub enum SourcesEvent {
    /// The sources changed; the map preview should follow.
    Changed,
    /// Show this area, `[west, south, east, north]`, on the map.
    ZoomTo([f64; 4]),
    /// Open Settings (Apple Maps lives there).
    OpenSettings,
    /// Open the Report a problem form.
    ReportProblem,
}

/// The map sources section. It renders the backend's snapshot and sends each
/// change through the [`SourcesBackend`] seam.
pub struct SourcesPanel {
    backend: Rc<dyn SourcesBackend>,
    pub(super) snapshot: SourcesSnapshot,
    /// The layer whose details are open, as `(source, layer)`.
    selected: Option<(u32, u32)>,
    /// The selected layer's opacity slider.
    opacity: Entity<SliderState>,
    /// The opacity shown while the slider is dragged, before it's committed.
    dragged_opacity: Option<f32>,
    /// The source whose link was copied last.
    copied: Option<u32>,
    /// Sources (and `None` for the section) whose kept-entry details are open.
    open_details: HashSet<Option<u32>>,
    /// The last operation that failed, in words.
    error: Option<String>,
}

impl EventEmitter<SourcesEvent> for SourcesPanel {}

impl SourcesPanel {
    pub fn new(backend: Rc<dyn SourcesBackend>, cx: &mut Context<Self>) -> Self {
        let opacity = cx.new(|_| {
            SliderState::new()
                .min(OPACITY_RANGE.0)
                .max(OPACITY_RANGE.1)
                .step(OPACITY_STEP)
        });
        cx.subscribe(&opacity, Self::on_opacity).detach();
        let snapshot = backend.snapshot();
        Self {
            backend,
            snapshot,
            selected: None,
            opacity,
            dragged_opacity: None,
            copied: None,
            open_details: HashSet::new(),
            error: None,
        }
    }

    /// Shows `snapshot` and tells listeners the sources changed. The app
    /// calls it with `backend.snapshot()` when the backend pushes a change
    /// (layer health, NIMBY Rails activity).
    pub fn apply(&mut self, snapshot: SourcesSnapshot, cx: &mut Context<Self>) {
        let selection_gone = self
            .selected
            .is_some_and(|(s, l)| layer_of(&snapshot, s, l).is_none());
        if selection_gone {
            self.selected = None;
        }
        self.snapshot = snapshot;
        self.error = None;
        cx.emit(SourcesEvent::Changed);
        cx.notify();
    }

    /// Applies the backend's snapshot if it differs from the one shown.
    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        let snapshot = self.backend.snapshot();
        if snapshot != self.snapshot {
            self.apply(snapshot, cx);
        }
    }

    pub(super) fn show_error(&mut self, error: String, cx: &mut Context<Self>) {
        self.error = Some(error);
        cx.notify();
    }

    /// Opens the Add dialog for `source`. Whatever it adds goes into that source.
    pub fn open_add_dialog(&mut self, source: u32, window: &mut Window, cx: &mut Context<Self>) {
        let Some(name) = self.snapshot.source(source).map(|s| s.name.clone()) else {
            return;
        };
        let panel = cx.entity().downgrade();
        let backend = self.backend.clone();
        let apple = self.snapshot.apple;
        let dialog = cx.new(|cx| AddMapDialog::new(source, backend, apple, panel, window, cx));
        let title = SharedString::from(format!("{} {name}", copy::ADD_TITLE_PREFIX));
        window.open_dialog(cx, move |d, _, _| {
            d.title(title.clone())
                .width(px(DIALOG_WIDTH))
                .child(dialog.clone())
        });
    }

    /// Creates a source, then opens the Add dialog for it.
    fn new_source(&mut self, open_add: bool, window: &mut Window, cx: &mut Context<Self>) {
        let reply = self
            .backend
            .create_source(model::next_source_name(&self.snapshot));
        cx.spawn_in(window, async move |this, cx| {
            let result = reply.await;
            this.update_in(cx, |this, window, cx| match result {
                Ok(snapshot) => {
                    let created = snapshot.sources.last().map(|s| s.id);
                    this.apply(snapshot, cx);
                    if let Some(source) = created.filter(|_| open_add) {
                        this.open_add_dialog(source, window, cx);
                    }
                }
                Err(e) => this.show_error(e, cx),
            })
        })
        .detach();
    }

    /// Asks before deleting: the NIMBY Rails source using it stops working.
    fn confirm_delete(&mut self, source: u32, window: &mut Window, cx: &mut Context<Self>) {
        let Some(name) = self.snapshot.source(source).map(|s| s.name.clone()) else {
            return;
        };
        let panel = cx.entity().downgrade();
        let title = SharedString::from(format!("Delete “{name}”?"));
        window.open_alert_dialog(cx, move |alert, _, _| {
            let panel = panel.clone();
            alert
                .title(title.clone())
                .description(copy::DELETE_BODY)
                .show_cancel(true)
                .ok_text(copy::DELETE_CONFIRM)
                .ok_variant(ButtonVariant::Danger)
                .on_ok(move |_, _, cx| {
                    let _ = panel.update(cx, |panel, cx| panel.delete_source(source, cx));
                    true
                })
        });
    }

    fn delete_source(&mut self, source: u32, cx: &mut Context<Self>) {
        let snapshot = self.backend.delete_source(source);
        self.apply(snapshot, cx);
    }

    fn copy_link(&mut self, source: u32, cx: &mut Context<Self>) {
        let Some(url) = self.snapshot.source(source).map(|s| s.tilejson_url.clone()) else {
            return;
        };
        cx.write_to_clipboard(ClipboardItem::new_string(url));
        self.copied = Some(source);
        cx.notify();
    }

    fn select_layer(
        &mut self,
        source: u32,
        layer: u32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.selected == Some((source, layer)) {
            self.selected = None;
            cx.notify();
            return;
        }
        let Some(opacity) = layer_of(&self.snapshot, source, layer).map(|l| l.opacity) else {
            return;
        };
        self.selected = Some((source, layer));
        self.dragged_opacity = None;
        self.opacity
            .update(cx, |slider, cx| slider.set_value(opacity, window, cx));
        cx.notify();
    }

    /// Closes the inspector.
    fn deselect(&mut self, cx: &mut Context<Self>) {
        self.selected = None;
        cx.notify();
    }

    /// Shows the percentage while dragging and saves it on release, so the
    /// store is written once per drag.
    fn on_opacity(&mut self, _: Entity<SliderState>, event: &SliderEvent, cx: &mut Context<Self>) {
        let Some((source, layer)) = self.selected else {
            return;
        };
        match event {
            SliderEvent::Change(value) => {
                self.dragged_opacity = Some(value.end());
                cx.notify();
            }
            SliderEvent::Release(value) => {
                self.dragged_opacity = None;
                let snapshot = self.backend.set_layer_opacity(source, layer, value.end());
                self.apply(snapshot, cx);
            }
        }
    }

    fn toggle_details(&mut self, key: Option<u32>, cx: &mut Context<Self>) {
        if !self.open_details.remove(&key) {
            self.open_details.insert(key);
        }
        cx.notify();
    }

    /// Runs a synchronous backend change and shows its result.
    fn change(
        &mut self,
        cx: &mut Context<Self>,
        change: impl FnOnce(&dyn SourcesBackend) -> SourcesSnapshot,
    ) {
        let snapshot = change(self.backend.as_ref());
        self.apply(snapshot, cx);
    }
}

fn layer_of(snapshot: &SourcesSnapshot, source: u32, layer: u32) -> Option<&LayerInfo> {
    snapshot
        .source(source)?
        .layers
        .iter()
        .find(|l| l.id == layer)
}

fn id(prefix: &str, source: u32) -> SharedString {
    SharedString::from(format!("{prefix}-{source}"))
}

fn layer_id(prefix: &str, source: u32, layer: u32) -> SharedString {
    SharedString::from(format!("{prefix}-{source}-{layer}"))
}

impl Render for SourcesPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let now = Instant::now();
        let sources: Vec<SourceInfo> = self.snapshot.sources.clone();
        let held = self.snapshot.held_sources.clone();
        div()
            .id("sources")
            .flex()
            .flex_col()
            .gap(px(SECTION_GAP))
            .child(crate::ui::section(
                copy::SECTION_TITLE,
                copy::SECTION_SUBTITLE,
                cx,
            ))
            .when_some(self.error.clone(), |el, error| {
                el.child(div().text_sm().child(labelled(
                    "sources-error".into(),
                    error,
                    cx.theme().danger,
                )))
            })
            .when(!held.is_empty(), |el| {
                el.child(self.render_held(None, HeldKind::Source, &held, cx))
            })
            .when(sources.is_empty(), |el| el.child(Self::render_empty(cx)))
            .children(sources.iter().map(|s| self.render_source(s, now, cx)))
            .when(!sources.is_empty(), |el| {
                el.child(
                    Button::new("new-source")
                        .ghost()
                        .small()
                        .icon(IconName::Plus)
                        .label(copy::NEW_SOURCE)
                        .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                            this.new_source(false, window, cx);
                        })),
                )
            })
    }
}

impl SourcesPanel {
    fn render_empty(cx: &Context<Self>) -> impl IntoElement {
        Empty::new()
            .header(
                EmptyHeader::new()
                    .title(EmptyTitle::new().child(copy::EMPTY_TITLE))
                    .description(EmptyDescription::new().child(copy::EMPTY_DESCRIPTION)),
            )
            .content(
                EmptyContent::new().child(
                    Button::new("add-first-map")
                        .primary()
                        .small()
                        .icon(IconName::Plus)
                        .label(copy::ADD_MAP)
                        .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                            this.new_source(true, window, cx);
                        })),
                ),
            )
    }

    fn render_source(
        &self,
        source: &SourceInfo,
        now: Instant,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let sid = source.id;
        let status = model::nimby_status(source.nimby, now);
        let any_visible = source.layers.iter().any(|l| l.visible);
        div()
            .id(id("source", sid))
            .test_support()
            .flex()
            .flex_col()
            .gap(px(ROW_GAP))
            .p(px(CARD_PADDING))
            .border_1()
            .border_color(cx.theme().border)
            .rounded(cx.theme().radius)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .child(
                        div()
                            .flex_1()
                            .text_sm()
                            .font_weight(gpui_kit::FontWeight::MEDIUM)
                            .child(source.name.clone()),
                    )
                    .child(
                        Button::new(id("source-visible", sid))
                            .ghost()
                            .xsmall()
                            .icon(if any_visible {
                                IconName::Eye
                            } else {
                                IconName::EyeOff
                            })
                            .tooltip(if any_visible {
                                copy::HIDE_ALL
                            } else {
                                copy::SHOW_ALL
                            })
                            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                this.change(cx, |b| b.set_source_visible(sid, !any_visible));
                            })),
                    )
                    .child(Self::move_button(
                        id("source-up", sid),
                        Direction::Up,
                        cx,
                        move |b| b.move_source(sid, Direction::Up),
                    ))
                    .child(Self::move_button(
                        id("source-down", sid),
                        Direction::Down,
                        cx,
                        move |b| b.move_source(sid, Direction::Down),
                    ))
                    .child(
                        Button::new(id("delete-source", sid))
                            .ghost()
                            .xsmall()
                            .label(copy::DELETE_SOURCE)
                            .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                                this.confirm_delete(sid, window, cx);
                            })),
                    ),
            )
            .child(Self::render_status(sid, &status, cx))
            .child(self.render_link(source, cx))
            .when(!source.held_layers.is_empty(), |el| {
                el.child(self.render_held(Some(sid), HeldKind::Layer, &source.held_layers, cx))
            })
            .when(source.layers.is_empty(), |el| {
                el.child(render_empty_source(cx))
            })
            .children(source.layers.iter().map(|l| self.render_layer(sid, l, cx)))
            .child(
                Button::new(id("add-map", sid))
                    .ghost()
                    .small()
                    .icon(IconName::Plus)
                    .label(copy::ADD_MAP)
                    .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                        this.open_add_dialog(sid, window, cx);
                    })),
            )
    }

    fn move_button(
        element_id: SharedString,
        direction: Direction,
        cx: &Context<Self>,
        change: impl Fn(&dyn SourcesBackend) -> SourcesSnapshot + 'static,
    ) -> Button {
        let (icon, tooltip) = match direction {
            Direction::Up => (IconName::ArrowUp, copy::MOVE_UP),
            Direction::Down => (IconName::ArrowDown, copy::MOVE_DOWN),
        };
        Button::new(element_id)
            .ghost()
            .xsmall()
            .icon(icon)
            .tooltip(tooltip)
            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| this.change(cx, &change)))
    }

    fn render_status(
        sid: u32,
        status: &model::NimbyStatus,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        div()
            .id(id("source-status", sid))
            .flex()
            .items_center()
            .gap_2()
            .text_xs()
            .text_color(cx.theme().muted_foreground)
            .child(status_dot(status.dot, cx))
            .child(labelled(
                id("source-status-text", sid),
                status.text.clone(),
                cx.theme().muted_foreground,
            ))
    }

    fn render_link(&self, source: &SourceInfo, cx: &Context<Self>) -> impl IntoElement {
        let sid = source.id;
        let label = if self.copied == Some(sid) {
            copy::COPIED
        } else {
            copy::COPY_LINK
        };
        div()
            .flex()
            .flex_col()
            .gap_1()
            .text_xs()
            .text_color(cx.theme().muted_foreground)
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(copy::LINK_PREFIX)
                    .child(
                        Button::new(id("copy-link", sid))
                            .outline()
                            .xsmall()
                            .icon(IconName::Copy)
                            .label(label)
                            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                this.copy_link(sid, cx);
                            })),
                    ),
            )
            .child(
                div()
                    .id(id("source-link", sid))
                    .min_w_0()
                    .truncate()
                    .font_family(cx.theme().mono_font_family.clone())
                    .child(source.tilejson_url.clone()),
            )
    }

    fn render_layer(&self, sid: u32, layer: &LayerInfo, cx: &Context<Self>) -> impl IntoElement {
        let lid = layer.id;
        let visible = layer.visible;
        let selected = self.selected == Some((sid, lid));
        div()
            .id(layer_id("layer", sid, lid))
            .flex()
            .flex_col()
            .gap_1()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        Button::new(layer_id("layer-visible", sid, lid))
                            .ghost()
                            .xsmall()
                            .icon(if visible {
                                IconName::Eye
                            } else {
                                IconName::EyeOff
                            })
                            .tooltip(if visible {
                                copy::HIDE_LAYER
                            } else {
                                copy::SHOW_LAYER
                            })
                            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                this.change(cx, |b| b.set_layer_visible(sid, lid, !visible));
                            })),
                    )
                    .child(
                        div()
                            .id(layer_id("layer-name", sid, lid))
                            .test_support()
                            .flex_1()
                            .text_sm()
                            .cursor_pointer()
                            .when(selected, |el| el.font_weight(gpui_kit::FontWeight::MEDIUM))
                            .when(!visible, |el| el.text_color(cx.theme().muted_foreground))
                            .child(layer.name.clone())
                            .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                                this.select_layer(sid, lid, window, cx);
                            })),
                    )
                    .child(
                        Tag::secondary()
                            .small()
                            .child(model::kind_label(layer.kind)),
                    )
                    .when(layer.problem.is_some(), |el| {
                        el.child(status_dot(StatusDot::Amber, cx))
                    }),
            )
            .when_some(layer.problem.clone(), |el, problem| {
                el.child(Self::render_problem(sid, layer, &problem, cx))
            })
            .when(selected, |el| {
                el.child(self.render_layer_details(sid, layer, cx))
            })
    }

    fn render_problem(
        sid: u32,
        layer: &LayerInfo,
        problem: &super::backend::LayerProblem,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let lid = layer.id;
        let bbox = layer.bbox;
        let note = model::problem_note(problem, layer.kind);
        let action = note.action.map(|action| {
            let (label, element) = match action {
                ProblemAction::Remove => (copy::REMOVE_LAYER, "problem-remove"),
                ProblemAction::ZoomTo => (copy::ZOOM_TO, "problem-zoom"),
                ProblemAction::OpenSettings => (copy::OPEN_SETTINGS, "problem-settings"),
            };
            Button::new(layer_id(element, sid, lid))
                .outline()
                .xsmall()
                .label(label)
                .on_click(
                    cx.listener(move |this, _: &ClickEvent, _, cx| match action {
                        ProblemAction::Remove => this.change(cx, |b| b.remove_layer(sid, lid)),
                        ProblemAction::ZoomTo => cx.emit(SourcesEvent::ZoomTo(bbox)),
                        ProblemAction::OpenSettings => cx.emit(SourcesEvent::OpenSettings),
                    }),
                )
        });
        div()
            .id(layer_id("layer-problem", sid, lid))
            .flex()
            .flex_col()
            .gap_1()
            .pl(px(CARD_PADDING * 2.))
            .text_xs()
            .child(labelled(
                layer_id("layer-problem-text", sid, lid),
                note.text,
                cx.theme().warning,
            ))
            .child(labelled(
                layer_id("layer-problem-step", sid, lid),
                note.next_step.to_owned(),
                cx.theme().muted_foreground,
            ))
            .when_some(action, |el, action| el.child(div().child(action)))
    }

    fn render_layer_details(
        &self,
        sid: u32,
        layer: &LayerInfo,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let lid = layer.id;
        let bbox = layer.bbox;
        let shown = self.dragged_opacity.unwrap_or(layer.opacity);
        div()
            .id(layer_id("layer-details", sid, lid))
            .flex()
            .flex_col()
            .gap_2()
            .pl(px(CARD_PADDING * 2.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .text_xs()
                    .child(copy::OPACITY)
                    .child(
                        div()
                            .flex_1()
                            .child(Slider::new(&self.opacity).accessibility_label(copy::OPACITY)),
                    )
                    .child(
                        div()
                            .id(layer_id("layer-opacity", sid, lid))
                            .child(model::percent(shown)),
                    ),
            )
            .child(
                div()
                    .flex()
                    .gap_1()
                    .child(Self::move_button(
                        layer_id("layer-up", sid, lid),
                        Direction::Up,
                        cx,
                        move |b| b.move_layer(sid, lid, Direction::Up),
                    ))
                    .child(Self::move_button(
                        layer_id("layer-down", sid, lid),
                        Direction::Down,
                        cx,
                        move |b| b.move_layer(sid, lid, Direction::Down),
                    ))
                    .child(
                        Button::new(layer_id("layer-zoom", sid, lid))
                            .ghost()
                            .xsmall()
                            .label(copy::ZOOM_TO)
                            .on_click(cx.listener(move |_, _: &ClickEvent, _, cx| {
                                cx.emit(SourcesEvent::ZoomTo(bbox));
                            })),
                    )
                    .child(
                        Button::new(layer_id("layer-remove", sid, lid))
                            .ghost()
                            .xsmall()
                            .label(copy::REMOVE_LAYER)
                            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                this.change(cx, |b| b.remove_layer(sid, lid));
                            })),
                    ),
            )
    }

    /// The note about stored entries the backend kept but couldn't load.
    /// `key` is the source id, or `None` for whole sources.
    fn render_held(
        &self,
        key: Option<u32>,
        kind: HeldKind,
        held: &[HeldEntry],
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let element = key.map_or_else(
            || SharedString::from("held-sources"),
            |sid| id("held-layers", sid),
        );
        let open = self.open_details.contains(&key);
        div()
            .id(element.clone())
            .flex()
            .flex_col()
            .gap_1()
            .p(px(CARD_PADDING / 2.))
            .rounded(cx.theme().radius)
            .border_1()
            .border_color(cx.theme().warning)
            .text_xs()
            .child(labelled(
                format!("{element}-message").into(),
                model::held_message(kind, held.len()),
                cx.theme().foreground,
            ))
            .when(open, |el| {
                el.children(held.iter().map(|h| {
                    div()
                        .text_color(cx.theme().muted_foreground)
                        .child(h.summary.clone())
                }))
            })
            .child(
                div()
                    .flex()
                    .gap_1()
                    .child(
                        Button::new(SharedString::from(format!("{element}-details")))
                            .ghost()
                            .xsmall()
                            .label(if open {
                                copy::HIDE_DETAILS
                            } else {
                                copy::DETAILS
                            })
                            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                this.toggle_details(key, cx);
                            })),
                    )
                    .child(
                        Button::new(SharedString::from(format!("{element}-report")))
                            .ghost()
                            .xsmall()
                            .label(copy::REPORT_PROBLEM)
                            .on_click(cx.listener(|_, _: &ClickEvent, _, cx| {
                                cx.emit(SourcesEvent::ReportProblem);
                            })),
                    ),
            )
    }
}

/// A text element tests and screen readers can read by id: its accessible
/// label is the text it shows.
fn labelled(element: SharedString, text: String, color: Hsla) -> impl IntoElement {
    let text = SharedString::from(text);
    div()
        .id(element)
        .text_color(color)
        .role(Role::Status)
        .test_support()
        .aria_label(text.clone())
        .child(text)
}

fn render_empty_source(cx: &App) -> impl IntoElement {
    div()
        .flex()
        .flex_col()
        .gap_1()
        .text_xs()
        .child(
            div()
                .font_weight(gpui_kit::FontWeight::MEDIUM)
                .child(copy::EMPTY_SOURCE_TITLE),
        )
        .child(
            div()
                .text_color(cx.theme().muted_foreground)
                .child(copy::EMPTY_SOURCE_DESCRIPTION),
        )
}

/// A small round status dot: filled, half, hollow, or a warning colour.
fn status_dot(dot: StatusDot, cx: &App) -> impl IntoElement {
    let theme = cx.theme();
    let (fill, border): (Option<Hsla>, Hsla) = match dot {
        StatusDot::Hollow => (None, theme.muted_foreground),
        StatusDot::Half => (
            Some(theme.muted_foreground.opacity(0.5)),
            theme.muted_foreground,
        ),
        StatusDot::Green => (Some(theme.success), theme.success),
        StatusDot::Grey => (Some(theme.muted_foreground), theme.muted_foreground),
        StatusDot::Amber => (Some(theme.warning), theme.warning),
    };
    div()
        .size(px(DOT_SIZE))
        .flex_none()
        .rounded_full()
        .border(px(DOT_BORDER))
        .border_color(border)
        .when_some(fill, Styled::bg)
}
