//! The "Your map sources" sidebar section: one card per NIMBY Rails map source,
//! with its link, NIMBY Rails status, visibility, order and layers.

use std::collections::HashSet;
use std::rc::Rc;
use std::time::Instant;

use gpui_kit::component::button::{Button, ButtonVariant};
use gpui_kit::component::empty::{Empty, EmptyContent, EmptyDescription, EmptyHeader, EmptyTitle};
use gpui_kit::component::slider::{Slider, SliderEvent, SliderState};
use gpui_kit::component::tag::Tag;
use gpui_kit::component::{ActiveTheme as _, IconName, Sizable as _, WindowExt as _, h_flex};
use gpui_kit::prelude::*;
use gpui_kit::{
    App, ClickEvent, ClipboardItem, Context, Entity, EventEmitter, Hsla, Role, SharedString,
    TestSupportExt as _, Window, div, px,
};

use super::add_dialog::AddMapDialog;
use super::backend::LayerProblem;
use super::backend::{
    Direction, HeldEntry, LayerInfo, SourceInfo, SourcesBackend, SourcesSnapshot,
};
use super::copy;
use super::model::{self, HeldKind, ProblemAction, StatusDot};
use crate::ui::alert::{self, Alert};
use crate::ui::style::{self, ButtonRole, Tone};

mod inspector;

pub use inspector::{
    INSPECTOR_CLOSE_ID, INSPECTOR_DOWN_ID, INSPECTOR_FIX_ID, INSPECTOR_ID, INSPECTOR_NAME_ID,
    INSPECTOR_OPACITY_ID, INSPECTOR_PROBLEM_ID, INSPECTOR_REMOVE_ID, INSPECTOR_UP_ID,
    INSPECTOR_ZOOM_ID, Inspector,
};

const SECTION_GAP: f32 = style::SPACE_LG;
const ROW_GAP: f32 = style::SPACE_SM;
const DOT_BORDER: f32 = 1.5;
/// Layer rows indent their problem line and details past the eye button.
const LAYER_INDENT: f32 = 28.;
/// The kind tag's column, wide enough for "Shapefile", so tags line up.
const TAG_WIDTH: f32 = 64.;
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
                el.child(Alert::error("sources-error", error))
            })
            .when(!held.is_empty(), |el| {
                el.child(self.render_held(None, HeldKind::Source, &held, cx))
            })
            .when(sources.is_empty(), |el| el.child(Self::render_empty(cx)))
            .children(sources.iter().map(|s| self.render_source(s, now, cx)))
            .when(!sources.is_empty(), |el| {
                el.child(
                    h_flex().child(
                        style::button("new-source", ButtonRole::Ghost, copy::NEW_SOURCE, cx)
                            .icon(IconName::Plus)
                            .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                                this.new_source(false, window, cx);
                            })),
                    ),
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
                    style::button("add-first-map", ButtonRole::Primary, copy::ADD_MAP, cx)
                        .icon(IconName::Plus)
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
        style::card(cx)
            .id(id("source", sid))
            .test_support()
            .gap(px(ROW_GAP))
            .child(
                h_flex()
                    .h(px(style::ROW_HEIGHT))
                    .gap(px(style::SPACE_XS))
                    .child(
                        style::label(source.name.clone())
                            .flex_1()
                            .min_w_0()
                            .truncate(),
                    )
                    .child(
                        style::icon_button(
                            id("source-visible", sid),
                            if any_visible {
                                IconName::Eye
                            } else {
                                IconName::EyeOff
                            },
                            if any_visible {
                                copy::HIDE_ALL
                            } else {
                                copy::SHOW_ALL
                            },
                        )
                        .on_click(cx.listener(
                            move |this, _: &ClickEvent, _, cx| {
                                this.change(cx, |b| b.set_source_visible(sid, !any_visible));
                            },
                        )),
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
                    )),
            )
            .child(self.render_status(source, &status, cx))
            .when(!source.held_layers.is_empty(), |el| {
                el.child(self.render_held(Some(sid), HeldKind::Layer, &source.held_layers, cx))
            })
            .when(source.layers.is_empty(), |el| {
                el.child(render_empty_source(cx))
            })
            .children(source.layers.iter().map(|l| self.render_layer(sid, l, cx)))
            .child(
                h_flex()
                    .justify_between()
                    .child(
                        style::button(id("add-map", sid), ButtonRole::Ghost, copy::ADD_MAP, cx)
                            .icon(IconName::Plus)
                            .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                                this.open_add_dialog(sid, window, cx);
                            })),
                    )
                    .child(
                        style::button(
                            id("delete-source", sid),
                            ButtonRole::Destructive,
                            copy::DELETE_SOURCE,
                            cx,
                        )
                        .on_click(cx.listener(
                            move |this, _: &ClickEvent, window, cx| {
                                this.confirm_delete(sid, window, cx);
                            },
                        )),
                    ),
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
        style::icon_button(element_id, icon, tooltip)
            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| this.change(cx, &change)))
    }

    /// What NIMBY Rails did with the source's link, and the button that
    /// copies it. The link itself shows only in the button's tooltip: it's for
    /// pasting into NIMBY Rails, not for reading.
    fn render_status(
        &self,
        source: &SourceInfo,
        status: &model::NimbyStatus,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let sid = source.id;
        let copied = self.copied == Some(sid);
        h_flex()
            .id(id("source-status", sid))
            .gap(px(style::SPACE_MD))
            .child(status_dot(status.dot, cx))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(px(style::TEXT_SECONDARY))
                    .child(labelled(
                        id("source-status-text", sid),
                        status.text.clone(),
                        cx.theme().muted_foreground,
                    )),
            )
            .child(
                style::button(
                    id("copy-link", sid),
                    ButtonRole::Secondary,
                    if copied {
                        copy::COPIED
                    } else {
                        copy::COPY_LINK
                    },
                    cx,
                )
                .icon(if copied {
                    IconName::Check
                } else {
                    IconName::Copy
                })
                .tooltip(SharedString::from(format!(
                    "{} {}",
                    copy::LINK_PREFIX,
                    source.tilejson_url
                )))
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    this.copy_link(sid, cx);
                })),
            )
    }

    fn render_layer(&self, sid: u32, layer: &LayerInfo, cx: &Context<Self>) -> impl IntoElement {
        let lid = layer.id;
        let visible = layer.visible;
        let selected = self.selected == Some((sid, lid));
        let tone = layer.problem.as_ref().map(problem_tone);
        let row = h_flex()
            .h(px(style::ROW_HEIGHT))
            .gap(px(style::SPACE_XS))
            .rounded(px(style::RADIUS_CONTROL))
            .when(selected, |el| el.bg(style::selected_fill(cx)))
            .child(
                style::icon_button(
                    layer_id("layer-visible", sid, lid),
                    if visible {
                        IconName::Eye
                    } else {
                        IconName::EyeOff
                    },
                    if visible {
                        copy::HIDE_LAYER
                    } else {
                        copy::SHOW_LAYER
                    },
                )
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    this.change(cx, |b| b.set_layer_visible(sid, lid, !visible));
                })),
            )
            .child(
                div()
                    .id(layer_id("layer-name", sid, lid))
                    .test_support()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(px(style::TEXT_BODY))
                    .cursor_pointer()
                    .when(selected, |el| el.font_weight(gpui_kit::FontWeight::MEDIUM))
                    .when(!visible, |el| el.text_color(cx.theme().muted_foreground))
                    .child(layer.name.clone())
                    .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                        this.select_layer(sid, lid, window, cx);
                    })),
            )
            .children(tone.map(|tone| style::tone_icon(tone, style::ICON_SMALL, cx)))
            .child(
                div().w(px(TAG_WIDTH)).flex().justify_end().child(
                    Tag::secondary()
                        .small()
                        .child(model::kind_label(layer.kind)),
                ),
            );
        div()
            .id(layer_id("layer", sid, lid))
            .flex()
            .flex_col()
            .gap(px(style::SPACE_XS))
            .child(row)
            .when_some(layer.problem.as_ref().zip(tone), |el, (problem, tone)| {
                let note = model::problem_note(problem, layer.kind);
                el.child(
                    alert::inline(
                        layer_id("layer-problem-text", sid, lid),
                        tone,
                        note.text,
                        cx,
                    )
                    .pl(px(LAYER_INDENT))
                    .cursor_pointer()
                    .on_click(cx.listener(
                        move |this, _: &ClickEvent, window, cx| {
                            this.select_layer(sid, lid, window, cx);
                        },
                    )),
                )
            })
            .when(selected, |el| {
                el.child(self.render_layer_details(sid, layer, cx))
            })
    }

    /// The selected layer's problem in full: what's wrong, what to do next
    /// and the button that does it.
    fn render_problem(
        sid: u32,
        layer: &LayerInfo,
        problem: &LayerProblem,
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
            style::button(
                layer_id(element, sid, lid),
                ButtonRole::Secondary,
                label,
                cx,
            )
            .on_click(
                cx.listener(move |this, _: &ClickEvent, _, cx| match action {
                    ProblemAction::Remove => this.change(cx, |b| b.remove_layer(sid, lid)),
                    ProblemAction::ZoomTo => cx.emit(SourcesEvent::ZoomTo(bbox)),
                    ProblemAction::OpenSettings => cx.emit(SourcesEvent::OpenSettings),
                }),
            )
        });
        let alert = Alert::new(
            layer_id("layer-problem-step", sid, lid),
            problem_tone(problem),
            note.text,
        )
        .body(note.next_step)
        .accessible_label(note.next_step);
        match action {
            Some(action) => alert.action(action),
            None => alert,
        }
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
            .gap(px(style::SPACE_MD))
            .pl(px(LAYER_INDENT))
            .pb(px(style::SPACE_XS))
            .when_some(layer.problem.clone(), |el, problem| {
                el.child(Self::render_problem(sid, layer, &problem, cx))
            })
            .child(
                h_flex()
                    .gap(px(style::SPACE_MD))
                    .text_size(px(style::TEXT_SECONDARY))
                    .text_color(cx.theme().muted_foreground)
                    .child(copy::OPACITY)
                    .child(
                        div()
                            .flex_1()
                            .child(Slider::new(&self.opacity).accessibility_label(copy::OPACITY)),
                    )
                    .child(
                        div()
                            .id(layer_id("layer-opacity", sid, lid))
                            .w(px(style::SPACE_2XL + style::SPACE_LG))
                            .flex()
                            .justify_end()
                            .text_color(cx.theme().foreground)
                            .child(model::percent(shown)),
                    ),
            )
            .child(
                h_flex()
                    .gap(px(style::SPACE_XS))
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
                        style::button(
                            layer_id("layer-zoom", sid, lid),
                            ButtonRole::Ghost,
                            copy::ZOOM_TO,
                            cx,
                        )
                        .on_click(cx.listener(
                            move |_, _: &ClickEvent, _, cx| {
                                cx.emit(SourcesEvent::ZoomTo(bbox));
                            },
                        )),
                    )
                    .child(div().flex_1())
                    .child(
                        style::button(
                            layer_id("layer-remove", sid, lid),
                            ButtonRole::Destructive,
                            copy::REMOVE_LAYER,
                            cx,
                        )
                        .on_click(cx.listener(
                            move |this, _: &ClickEvent, _, cx| {
                                this.change(cx, |b| b.remove_layer(sid, lid));
                            },
                        )),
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
        let message = model::held_message(kind, held.len());
        let notes: Vec<SharedString> = if open {
            held.iter()
                .map(|h| SharedString::from(h.summary.clone()))
                .collect()
        } else {
            Vec::new()
        };
        notes
            .into_iter()
            .fold(
                Alert::warning(
                    SharedString::from(format!("{element}-message")),
                    message.clone(),
                )
                .accessible_label(message),
                Alert::note,
            )
            .action(
                style::button(
                    SharedString::from(format!("{element}-details")),
                    ButtonRole::Ghost,
                    if open {
                        copy::HIDE_DETAILS
                    } else {
                        copy::DETAILS
                    },
                    cx,
                )
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    this.toggle_details(key, cx);
                })),
            )
            .action(
                style::button(
                    SharedString::from(format!("{element}-report")),
                    ButtonRole::Ghost,
                    copy::REPORT_PROBLEM,
                    cx,
                )
                .on_click(cx.listener(|_, _: &ClickEvent, _, cx| {
                    cx.emit(SourcesEvent::ReportProblem);
                })),
            )
    }
}

/// How serious a layer problem is: errors keep the map from drawing until
/// the user acts, warnings may clear up on their own.
fn problem_tone(problem: &LayerProblem) -> Tone {
    match problem {
        LayerProblem::Network { .. } | LayerProblem::Throttled => Tone::Warning,
        LayerProblem::Forbidden
        | LayerProblem::ServerMessage(_)
        | LayerProblem::NoTilesHere
        | LayerProblem::FileMissing(_)
        | LayerProblem::FileUnreadable(_) => Tone::Error,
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
        .gap(px(style::SPACE_XS))
        .py(px(style::SPACE_SM))
        .child(style::label(copy::EMPTY_SOURCE_TITLE))
        .child(style::secondary(copy::EMPTY_SOURCE_DESCRIPTION, cx))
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
        .size(px(style::STATUS_DOT))
        .flex_none()
        .rounded_full()
        .border(px(DOT_BORDER))
        .border_color(border)
        .when_some(fill, Styled::bg)
}
