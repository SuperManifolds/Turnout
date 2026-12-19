//! The "Map sources" sidebar section: one card per NIMBY Rails map source,
//! with its link, NIMBY Rails status, visibility, order and layers.

use std::collections::HashSet;
use std::rc::Rc;
use std::time::{Duration, Instant};

use crate::assets::Lucide;
use gpui_kit::component::button::ButtonVariant;
use gpui_kit::component::menu::{DropdownMenu, PopupMenuItem};
use gpui_kit::component::slider::{SliderEvent, SliderState};
use gpui_kit::component::tag::Tag;
use gpui_kit::component::{ActiveTheme as _, IconName, Sizable as _, WindowExt as _, h_flex};
use gpui_kit::component::{Disableable as _, Icon, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::{
    App, ClickEvent, ClipboardItem, Context, Entity, EventEmitter, Hsla, Role, ScrollHandle,
    SharedString, Task, TestSupportExt as _, Window, div, px,
};

use super::add_dialog::AddMapDialog;
use super::backend::{
    Direction, HeldEntry, LayerInfo, NimbyActivity, SourceInfo, SourcesBackend, SourcesSnapshot,
};
use super::backend::{LayerProblem, Reply};
use super::copy;
use super::model::{self, HeldKind, StatusDot};
use crate::ui::alert::{self, Alert};
use crate::ui::style::{self, ButtonRole, Tone};

mod edit;
mod inspector;

pub use inspector::{
    INSPECTOR_CLOSE_ID, INSPECTOR_DOWN_ID, INSPECTOR_FIX_ID, INSPECTOR_ID, INSPECTOR_NAME_ID,
    INSPECTOR_OPACITY_ID, INSPECTOR_PROBLEM_ID, INSPECTOR_REMOVE_ID, INSPECTOR_UP_ID,
    INSPECTOR_ZOOM_ID, Inspector,
};

/// Page padding is outside the panel content measured here.
const COMPACT_CONTENT_WIDTH: f32 = 360.0 - 2.0 * style::SPACE_XL;
const SECTION_GAP: f32 = style::SPACE_LG;
const ROW_GAP: f32 = style::SPACE_SM;
const DOT_BORDER: f32 = 1.5;
/// Layer rows indent their problem line and details past the eye button.
const LAYER_INDENT: f32 = 28.;
/// The kind tag's column, wide enough for "Shapefile", so tags line up.
const TAG_WIDTH: f32 = 64.;
const DIALOG_WIDTH: f32 = 560.;
const COPY_FEEDBACK: Duration = Duration::from_secs(2);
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
    /// The local metro map’s published centre and zoom.
    ZoomCity([f64; 2], u32),
    /// Open Settings (Apple Maps lives there).
    OpenSettings,
    /// Open the Report a problem form.
    ReportProblem,
}

/// The map sources section. It renders the backend's snapshot and sends each
/// change through the [`SourcesBackend`] seam.
pub struct SourcesPanel {
    compact: bool,
    backend: Rc<dyn SourcesBackend>,
    pub(super) snapshot: SourcesSnapshot,
    /// The layer whose details are open, as `(source, layer)`.
    selected: Option<(u32, u32)>,
    /// The selected layer's opacity slider.
    opacity: Entity<SliderState>,
    /// The opacity shown while the slider is dragged, before it's committed.
    dragged_opacity: Option<f32>,
    /// The source whose link was copied last.
    copied: Option<(u32, Task<()>)>,
    pub(in crate::ui) scroll: ScrollHandle,
    locate_error: Option<String>,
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
            compact: false,
            copied: None,
            scroll: ScrollHandle::new(),
            locate_error: None,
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
                .centered()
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
                    this.scroll.scroll_to_bottom();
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
        let Some(info) = self.snapshot.source(source) else {
            return;
        };
        let panel = cx.entity().downgrade();
        let held = info.held_layers.len();
        let title = SharedString::from(format!("Delete “{}”?", info.name));
        window.open_alert_dialog(cx, move |alert, _, cx| {
            let panel = panel.clone();
            alert
                .title(title.clone())
                .description(copy::DELETE_BODY)
                .when(held != 0, |alert| {
                    alert.child(
                        h_flex()
                            .id("delete-held-warning")
                            .test_support()
                            .items_start()
                            .gap(px(style::SPACE_SM))
                            .child(style::tone_icon(Tone::Warning, style::ICON_SMALL, cx))
                            .child(style::secondary(copy::DELETE_HELD, cx).flex_1().min_w_0()),
                    )
                })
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
        self.change(cx, |backend| backend.delete_source(source));
    }

    fn copy_link(&mut self, source: u32, cx: &mut Context<Self>) {
        let Some(url) = self.snapshot.source(source).map(|s| s.tilejson_url.clone()) else {
            return;
        };
        cx.write_to_clipboard(ClipboardItem::new_string(url));
        let timer = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(COPY_FEEDBACK).await;
            let _ = this.update(cx, |panel, cx| {
                panel.copied = None;
                cx.notify();
            });
        });
        self.copied = Some((source, timer));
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
        self.locate_error = None;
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
                self.change(cx, |backend| {
                    backend.set_layer_opacity(source, layer, value.end())
                });
            }
        }
    }

    fn toggle_details(&mut self, key: Option<u32>, cx: &mut Context<Self>) {
        if !self.open_details.remove(&key) {
            self.open_details.insert(key);
        }
        cx.notify();
    }

    /// Re-read on completion: the worker may already have applied another edit.
    fn change(
        &mut self,
        cx: &mut Context<Self>,
        change: impl FnOnce(&dyn SourcesBackend) -> Reply<SourcesSnapshot>,
    ) {
        let reply = change(self.backend.as_ref());
        cx.spawn(async move |this, cx| {
            let result = reply.await;
            let _ = this.update(cx, |panel, cx| {
                panel.refresh(cx);
                if let Err(error) = result {
                    panel.show_error(error, cx);
                }
            });
        })
        .detach();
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
        let panel = cx.weak_entity();
        let compact = self.compact;
        div()
            .on_children_prepainted(move |bounds, _, cx| {
                let Some(header) = bounds.first() else { return };
                let narrow = header.size.width < px(COMPACT_CONTENT_WIDTH);
                if narrow != compact {
                    let panel = panel.clone();
                    cx.defer(move |cx| {
                        let _ = panel.update(cx, |panel, cx| {
                            panel.compact = narrow;
                            cx.notify();
                        });
                    });
                }
            })
            .id("sources")
            .flex()
            .flex_col()
            .gap(px(SECTION_GAP))
            .child(crate::ui::section(
                copy::SECTION_TITLE,
                copy::SECTION_SUBTITLE,
                cx,
            ))
            .when_some(self.snapshot.save_error.clone(), |el, error| {
                el.child(Alert::error("sources-not-saved", copy::NOT_SAVED_TITLE).note(error))
            })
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
        v_flex()
            .items_start()
            .gap(px(style::SPACE_MD))
            .child(
                Icon::new(Lucide::Layers)
                    .size(px(style::ICON_EMPTY))
                    .text_color(style::muted_text(cx)),
            )
            .child(style::label(copy::EMPTY_TITLE))
            .child(style::secondary(copy::EMPTY_DESCRIPTION, cx))
            .child(
                style::button("add-first-map", ButtonRole::Primary, copy::NEW_SOURCE, cx)
                    .icon(IconName::Plus)
                    .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                        this.new_source(true, window, cx);
                    })),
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
        let empty = source.layers.is_empty();
        let any_visible = empty || source.layers.iter().any(|l| l.visible);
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
                            .font_weight(gpui_kit::FontWeight::SEMIBOLD)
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
                            if empty {
                                copy::EMPTY_SOURCE_TITLE
                            } else if any_visible {
                                copy::HIDE_ALL
                            } else {
                                copy::SHOW_ALL
                            },
                        )
                        .disabled(empty)
                        .on_click(cx.listener(
                            move |this, _: &ClickEvent, _, cx| {
                                this.change(cx, |b| b.set_source_visible(sid, !any_visible));
                            },
                        )),
                    )
                    .child(self.source_menu(sid, cx)),
            )
            .when(
                matches!(source.nimby, NimbyActivity::WaitingForPort(_)),
                |el| {
                    el.child(Alert::warning(
                        id("source-waiting", sid),
                        format!("{}: {}", source.name, status.text),
                    ))
                },
            )
            .when(
                !matches!(source.nimby, NimbyActivity::WaitingForPort(_)),
                |el| el.child(self.render_status(source, &status, cx)),
            )
            .when(!source.held_layers.is_empty(), |el| {
                el.child(self.render_held(Some(sid), HeldKind::Layer, &source.held_layers, cx))
            })
            .when(
                source.layers.is_empty() && source.held_layers.is_empty(),
                |el| el.child(render_empty_source(cx)),
            )
            .children(source.layers.iter().map(|l| self.render_layer(sid, l, cx)))
            .child(
                h_flex().justify_between().child(
                    style::button(id("add-map", sid), ButtonRole::Ghost, copy::ADD_MAP, cx)
                        .icon(IconName::Plus)
                        .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                            this.open_add_dialog(sid, window, cx);
                        })),
                ),
            )
    }

    fn source_menu(&self, sid: u32, cx: &Context<Self>) -> impl IntoElement {
        let sources = &self.snapshot.sources;
        let first = sources.first().is_some_and(|s| s.id == sid);
        let last = sources.last().is_some_and(|s| s.id == sid);
        let panel = cx.entity();
        style::icon_button(id("source-more", sid), IconName::Ellipsis, "More")
            .dropdown_menu_with_anchor(gpui_kit::Anchor::TopRight, move |menu, _, _| {
                let rename = panel.clone();
                let delete = panel.clone();
                let move_item = |label: &'static str, direction, disabled| {
                    let panel = panel.clone();
                    PopupMenuItem::new(label)
                        .disabled(disabled)
                        .on_click(move |_, _, cx| {
                            panel.update(cx, |panel, cx| {
                                panel.change(cx, |b| b.move_source(sid, direction));
                            });
                        })
                };
                menu.item(
                    PopupMenuItem::new(copy::RENAME).on_click(move |_, window, cx| {
                        edit::rename_dialog(&rename, sid, None, window, cx);
                    }),
                )
                .item(move_item(copy::MOVE_UP, Direction::Up, first))
                .item(move_item(copy::MOVE_DOWN, Direction::Down, last))
                .separator()
                .item(
                    PopupMenuItem::new(copy::DELETE_SOURCE).on_click(move |_, window, cx| {
                        delete.update(cx, |panel, cx| panel.confirm_delete(sid, window, cx));
                    }),
                )
            })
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
        let copied = self
            .copied
            .as_ref()
            .is_some_and(|(source, _)| *source == sid);
        let icon = if copied {
            IconName::Check
        } else {
            IconName::Copy
        };
        let label = if copied {
            copy::COPIED
        } else {
            copy::COPY_LINK
        };
        let copy = if self.compact {
            style::icon_button(id("copy-link", sid), icon, label)
        } else {
            style::button(id("copy-link", sid), ButtonRole::Secondary, label, cx).icon(icon)
        }
        .tooltip(format!("{label}: {}", source.tilejson_url))
        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| this.copy_link(sid, cx)));
        let words = h_flex()
            .min_w_0()
            .gap(px(style::SPACE_MD))
            .child(status_dot(status.dot, cx))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .when(!self.compact, Styled::truncate)
                    .text_size(px(style::TEXT_SECONDARY))
                    .child(labelled(
                        id("source-status-text", sid),
                        status.text.clone(),
                        style::muted_text(cx),
                    )),
            );
        if self.compact {
            v_flex()
                .id(id("source-status", sid))
                .child(words)
                .child(h_flex().justify_end().child(copy))
                .into_any_element()
        } else {
            h_flex()
                .id(id("source-status", sid))
                .gap(px(style::SPACE_MD))
                .child(words.flex_1())
                .child(copy)
                .into_any_element()
        }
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
                    .role(Role::Button)
                    .aria_label(layer.name.clone())
                    .focusable()
                    .tab_index(0)
                    .border_1()
                    .border_color(gpui_kit::transparent_black())
                    .rounded(px(style::RADIUS_CONTROL))
                    .focus(|s| s.border_color(style::selected_border(cx)))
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
                let mut note = model::problem_note(problem, layer.kind);
                if let LayerProblem::FileMissing(path) = problem
                    && let Some(file) = path.file_name()
                {
                    note.text.push_str(": ");
                    note.text.push_str(&file.to_string_lossy());
                }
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
                Alert::warning(SharedString::from(format!("{element}-message")), message).body(
                    if held.len() == 1 {
                        copy::HELD_ONE
                    } else {
                        copy::HELD_MANY
                    },
                ),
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
