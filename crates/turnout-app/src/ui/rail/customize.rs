//! The Customize sheet: every option of the rail overlay, the overlay colours
//! and the settings only NIMBY Rails' tiles use.

use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::radio::RadioGroup;
use gpui_kit::component::select::{Select, SelectEvent, SelectState};
use gpui_kit::component::slider::{Slider, SliderEvent, SliderState};
use gpui_kit::component::switch::Switch;
use gpui_kit::component::{ActiveTheme, IndexPath, Sizable, h_flex, v_flex};
use gpui_kit::{
    App, AppContext, Context, Div, Entity, FontWeight, InteractiveElement, IntoElement,
    ParentElement, Render, SharedString, StatefulInteractiveElement, Styled, Subscription,
    TestSupportExt, Window, div, px,
};
use serde_json::Value;
use turnout_core::orm_levels::{
    BandSelection, LEVELS_KEY, LEVELS_MIN_ZOOM, band_levels, band_selection, toggle_band,
};

use super::model::{
    self, ALSO_SHOW_ROWS, COLOURS_ROW, MultiRow, NIMBY_SCALE_KEY, NIMBY_SCALE_MAX, NIMBY_SCALE_MIN,
    NIMBY_SCALE_STEP, OPTION_ROWS, OptionRow, Pick, RESET_PRESET, SPEED_UNIT_ROW, TRACK_CHOICES,
    TRACKS_KEY,
};
use super::state::RailState;

const SECTION_GAP: f32 = 16.0;
const ROW_GAP: f32 = 6.0;
const LEVEL_INDENT: f32 = 20.0;
/// Room for the slider's thumb at either end of its track.
const SLIDER_INSET: f32 = 8.0;
const LEVELS_LABEL: &str = "Vertical levels";
const ALSO_SHOW_LABEL: &str = "Also show";
const NIMBY_ONLY_LABEL: &str = "In NIMBY Rails only";
const SIZE_LABEL: &str = "Size in NIMBY Rails";
const SIZE_HELP: &str = "NIMBY Rails draws these tiles smaller than websites do, so lines and labels can look tiny. Raise this to make them bigger in the game. The map here doesn't change.";
const RESET_LABEL: &str = "Reset to Infrastructure";
const FOOTER_NOTE: &str = "Changes show on this map and go into the next link you copy. Links already in NIMBY Rails keep their settings.";
const SHOW_LEVELS_LABEL: &str = "Show levels";
const HIDE_LEVELS_LABEL: &str = "Hide levels";

/// Element ids, used by the tests and the driver.
pub const SHEET_ID: &str = "rail-customize-sheet";
pub const OPTION_ID: &str = "rail-option";
pub const SIZE_ID: &str = "rail-option-nimby-scale";
pub const RESET_ID: &str = "rail-reset";

type TrackSelect = SelectState<Vec<&'static str>>;

/// The Customize sheet's content. It edits the app-wide [`RailState`].
pub struct Customize {
    state: Entity<RailState>,
    tracks: Entity<TrackSelect>,
    scale: Entity<SliderState>,
    expanded_bands: Vec<&'static str>,
    _subscriptions: Vec<Subscription>,
}

impl Customize {
    pub fn new(state: Entity<RailState>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let options = state.read(cx).options();
        let selected = track_index(options).map(|row| IndexPath::default().row(row));
        let scale_value = model::nimby_scale(options);
        let labels: Vec<&'static str> = TRACK_CHOICES.iter().map(|(_, label)| *label).collect();
        let tracks = cx.new(|cx| SelectState::new(labels, selected, window, cx));
        let scale = cx.new(|_| {
            SliderState::new()
                .min(NIMBY_SCALE_MIN)
                .max(NIMBY_SCALE_MAX)
                .step(NIMBY_SCALE_STEP)
                .default_value(scale_value)
        });
        let subscriptions = vec![
            cx.subscribe_in(&tracks, window, Self::on_track_picked),
            cx.subscribe_in(&scale, window, Self::on_scale_changed),
            cx.observe_in(&state, window, |this, state, window, cx| {
                this.follow_state(&state, window, cx);
            }),
        ];
        Self {
            state,
            tracks,
            scale,
            expanded_bands: Vec::new(),
            _subscriptions: subscriptions,
        }
    }

    fn on_track_picked(
        &mut self,
        _: &Entity<TrackSelect>,
        event: &SelectEvent<Vec<&'static str>>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let SelectEvent::Confirm(Some(label)) = event else {
            return;
        };
        let Some((value, _)) = TRACK_CHOICES.iter().find(|(_, l)| l == label) else {
            return;
        };
        self.state.update(cx, |state, cx| {
            state.set(TRACKS_KEY, Value::from(*value), cx);
        });
    }

    fn on_scale_changed(
        &mut self,
        _: &Entity<SliderState>,
        event: &SliderEvent,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            SliderEvent::Change(_) => cx.notify(),
            SliderEvent::Release(value) => {
                let percent = value.end().round() as i64;
                self.state.update(cx, |state, cx| {
                    state.set(NIMBY_SCALE_KEY, Value::from(percent), cx);
                });
            }
        }
    }

    /// Keeps the select and the slider on the current options when a preset
    /// or a reset changes them.
    fn follow_state(
        &mut self,
        state: &Entity<RailState>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let options = state.read(cx).options();
        let track = track_index(options).map(|row| IndexPath::default().row(row));
        let scale = model::nimby_scale(options);
        self.tracks.update(cx, |select, cx| {
            if select.selected_index(cx) != track {
                select.set_selected_index(track, window, cx);
            }
        });
        self.scale.update(cx, |slider, cx| {
            if slider.value().end() != scale {
                slider.set_value(scale, window, cx);
            }
        });
        cx.notify();
    }

    fn option_row(&self, row: &'static OptionRow, cx: &App) -> Div {
        let options = self.state.read(cx).options();
        let id = format!("{OPTION_ID}-{}", row.key);
        let control = match row.pick {
            Pick::Select(_) => Select::new(&self.tracks)
                .id(SharedString::from(id))
                .small()
                .into_any_element(),
            Pick::One(choices) => {
                let selected = model::string_value(options, row.key)
                    .and_then(|value| choices.iter().position(|(v, _)| *v == value));
                let state = self.state.clone();
                let key = row.key;
                RadioGroup::vertical(SharedString::from(id))
                    .children(choices.iter().map(|(_, label)| *label))
                    .selected_index(selected)
                    .on_click(move |index, _, cx| {
                        let Some((value, _)) = choices.get(*index) else {
                            return;
                        };
                        state.update(cx, |state, cx| state.set(key, Value::from(*value), cx));
                    })
                    .into_any_element()
            }
            Pick::Switch(on, off) => {
                let state = self.state.clone();
                let key = row.key;
                Switch::new(SharedString::from(id))
                    .checked(model::string_value(options, key) == Some(on))
                    .accessibility_label(row.label)
                    .on_click(move |checked, _, cx| {
                        let value = if *checked { on } else { off };
                        state.update(cx, |state, cx| state.set(key, Value::from(value), cx));
                    })
                    .into_any_element()
            }
            Pick::Many(choices) => {
                let selected = model::list_values(options, row.key);
                v_flex()
                    .gap(px(ROW_GAP))
                    .children(choices.iter().map(|(value, label)| {
                        let state = self.state.clone();
                        let key = row.key;
                        Checkbox::new(SharedString::from(format!("{id}-{value}")))
                            .label(*label)
                            .checked(selected.contains(value))
                            .on_click(move |_, _, cx| {
                                state.update(cx, |state, cx| {
                                    let next = model::toggled(state.options(), key, value);
                                    state.set(key, next, cx);
                                });
                            })
                    }))
                    .into_any_element()
            }
        };
        labelled(row.label, row.help, cx).child(control)
    }

    fn multi_row(&self, row: &'static MultiRow, cx: &App) -> Div {
        let options = self.state.read(cx).options();
        let selected = row
            .choices
            .iter()
            .position(|(_, values)| model::choice_matches(options, values));
        let state = self.state.clone();
        let group = RadioGroup::vertical(SharedString::from(format!("{OPTION_ID}-{}", row.id)))
            .children(row.choices.iter().map(|(label, _)| *label))
            .selected_index(selected)
            .on_click(move |index, _, cx| {
                let Some((_, values)) = row.choices.get(*index) else {
                    return;
                };
                state.update(cx, |state, cx| {
                    state.apply(model::choice_options(values), cx);
                });
            });
        labelled(row.label, row.help, cx).child(group)
    }

    fn levels(&self, cx: &mut Context<Self>) -> Div {
        let selected = model::selected_levels(self.state.read(cx).options());
        let help = format!(
            "Show only tracks at some levels: underground, ground or elevated. Works from zoom {LEVELS_MIN_ZOOM}; further out every level shows."
        );
        let bands = model::LEVEL_BAND_LABELS
            .iter()
            .map(|(band, label)| self.band(band, label, &selected, cx))
            .collect::<Vec<_>>();
        section(LEVELS_LABEL)
            .child(muted(&help, cx))
            .children(bands)
    }

    fn band(
        &self,
        band: &'static str,
        label: &'static str,
        selected: &[&'static str],
        cx: &mut Context<Self>,
    ) -> Div {
        let levels = band_levels(band);
        let selection = band_selection(selected, band);
        let state = self.state.clone();
        let checkbox = Checkbox::new(SharedString::from(format!(
            "{OPTION_ID}-{LEVELS_KEY}-{band}"
        )))
        .label(label)
        .checked(selection == BandSelection::All)
        .indeterminate(selection == BandSelection::Partial)
        .on_click(move |_, _, cx| {
            state.update(cx, |state, cx| {
                let current = model::selected_levels(state.options());
                state.set(LEVELS_KEY, Value::from(toggle_band(&current, band)), cx);
            });
        });
        let expanded = self.expanded_bands.contains(&band);
        let expander = (levels.len() > 1).then(|| {
            Button::new(SharedString::from(format!(
                "{OPTION_ID}-{LEVELS_KEY}-{band}-expand"
            )))
            .label(if expanded {
                HIDE_LEVELS_LABEL
            } else {
                SHOW_LEVELS_LABEL
            })
            .xsmall()
            .ghost()
            .on_click(cx.listener(move |this, _, _, cx| this.toggle_expanded(band, cx)))
        });
        let level_rows = expanded.then(|| {
            v_flex()
                .pl(px(LEVEL_INDENT))
                .gap(px(ROW_GAP))
                .children(levels.iter().zip(1..).map(|(level, distance)| {
                    let state = self.state.clone();
                    Checkbox::new(SharedString::from(format!(
                        "{OPTION_ID}-{LEVELS_KEY}-{level}"
                    )))
                    .label(format!("{label} {distance}"))
                    .checked(selected.contains(level))
                    .on_click(move |_, _, cx| {
                        state.update(cx, |state, cx| {
                            let next = model::toggled(state.options(), LEVELS_KEY, level);
                            state.set(LEVELS_KEY, next, cx);
                        });
                    })
                }))
        });
        v_flex()
            .gap(px(ROW_GAP))
            .child(
                h_flex()
                    .justify_between()
                    .child(checkbox)
                    .children(expander),
            )
            .children(level_rows)
    }

    fn toggle_expanded(&mut self, band: &'static str, cx: &mut Context<Self>) {
        match self.expanded_bands.iter().position(|b| *b == band) {
            Some(index) => {
                self.expanded_bands.remove(index);
            }
            None => self.expanded_bands.push(band),
        }
        cx.notify();
    }

    fn nimby_only(&self, cx: &App) -> Div {
        let shown = self.scale.read(cx).value().end().round();
        section(NIMBY_ONLY_LABEL)
            .child(
                labelled(SIZE_LABEL, Some(SIZE_HELP), cx).child(
                    h_flex()
                        .gap(px(ROW_GAP))
                        .child(
                            div()
                                .id(SIZE_ID)
                                .flex_1()
                                .px(px(SLIDER_INSET))
                                .child(Slider::new(&self.scale).accessibility_label(SIZE_LABEL)),
                        )
                        .child(div().text_sm().child(format!("{shown} %"))),
                ),
            )
            .child(self.multi_row(&SPEED_UNIT_ROW, cx))
    }

    fn footer(&self, cx: &App) -> Div {
        let state = self.state.clone();
        v_flex()
            .gap(px(ROW_GAP))
            .child(
                Button::new(RESET_ID)
                    .label(RESET_LABEL)
                    .small()
                    .outline()
                    .on_click(move |_, _, cx| {
                        state.update(cx, |state, cx| state.apply_preset(RESET_PRESET, cx));
                    }),
            )
            .child(muted(FOOTER_NOTE, cx))
    }
}

impl Render for Customize {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let rows = OPTION_ROWS
            .iter()
            .map(|row| self.option_row(row, cx))
            .collect::<Vec<_>>();
        let also_show = ALSO_SHOW_ROWS
            .iter()
            .map(|row| self.multi_row(row, cx))
            .collect::<Vec<_>>();
        v_flex()
            .id(SHEET_ID)
            .test_support()
            .size_full()
            .overflow_y_scroll()
            .gap(px(SECTION_GAP))
            .children(rows)
            .child(self.levels(cx))
            .child(section(ALSO_SHOW_LABEL).children(also_show))
            .child(self.multi_row(&COLOURS_ROW, cx))
            .child(self.nimby_only(cx))
            .child(self.footer(cx))
    }
}

/// The row of the current track colouring in [`TRACK_CHOICES`].
fn track_index(options: &serde_json::Map<String, Value>) -> Option<usize> {
    let tracks = model::string_value(options, TRACKS_KEY)?;
    TRACK_CHOICES.iter().position(|(value, _)| *value == tracks)
}

fn section(title: &str) -> Div {
    v_flex().gap(px(ROW_GAP)).child(
        div()
            .text_sm()
            .font_weight(FontWeight::SEMIBOLD)
            .child(title.to_owned()),
    )
}

fn labelled(label: &str, help: Option<&str>, cx: &App) -> Div {
    v_flex()
        .gap(px(ROW_GAP))
        .child(div().text_sm().child(label.to_owned()))
        .children(help.map(|help| muted(help, cx)))
}

fn muted(text: &str, cx: &App) -> Div {
    div()
        .text_xs()
        .text_color(cx.theme().muted_foreground)
        .child(text.to_owned())
}
