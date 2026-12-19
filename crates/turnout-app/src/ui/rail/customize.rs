//! The Customize sub-page of the Rail overlay page: every option of the rail
//! overlay in four cards (Tracks, Stations, Signals, In NIMBY Rails). Two or
//! three short choices are a segmented control, longer lists a select, sets
//! of values toggle chips, and on/off a switch. The map beside the panel
//! shows each change at once.

use gpui_kit::component::button::{Button, ButtonVariants, Toggle, ToggleGroup, ToggleVariants};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::select::{Select, SelectEvent, SelectState};
use gpui_kit::component::slider::{Slider, SliderEvent, SliderState};
use gpui_kit::component::switch::Switch;
use gpui_kit::component::{ActiveTheme, IndexPath, Sizable, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AnyElement, App, AppContext, Context, Div, Entity, FontWeight, InteractiveElement, IntoElement,
    ParentElement, Render, RenderOnce, SharedString, StatefulInteractiveElement, Styled,
    Subscription, TestSupportExt, Window, div, px,
};
use serde_json::{Map, Value};
use turnout_core::orm_levels::{
    BandSelection, LEVELS_KEY, LEVELS_MIN_ZOOM, band_levels, band_selection, toggle_band,
};

use super::model::{
    self, ALSO_SHOW_ROWS, COLOURS_ROW, Choice, MultiRow, NIMBY_SCALE_KEY, NIMBY_SCALE_MAX,
    NIMBY_SCALE_MIN, NIMBY_SCALE_STEP, OPTION_ROWS, OptionRow, Pick, RESET_PRESET, SPEED_UNIT_ROW,
};
use super::state::RailState;
use crate::ui::style::{self, ButtonRole};

const PAGE_GAP: f32 = style::SPACE_XL;
const CARD_GAP: f32 = style::SPACE_LG;
const ROW_GAP: f32 = style::SPACE_SM;
const CONTROL_GAP: f32 = style::SPACE_LG;
const LEVEL_INDENT: f32 = style::SPACE_2XL;
const SELECT_WIDTH: f32 = 150.0;
/// Room for the slider's thumb at either end of its track.
const SLIDER_INSET: f32 = style::SPACE_MD;
/// Choices whose labels add up to more letters than this don't fit a
/// segmented control in the panel, so they get a select.
const SEGMENTED_MAX_LETTERS: usize = 32;
const SEGMENTED_MAX_CHOICES: usize = 3;

const TITLE: &str = "Customize";
const NOTE: &str = "The map shows each change now. Copy a new link to use it in NIMBY Rails; links already in the game keep their settings.";
const LEVELS_LABEL: &str = "Vertical levels";
const SIZE_LABEL: &str = "Size";
const SIZE_HELP: &str = "NIMBY Rails draws these tiles smaller than websites do. Raise this if lines look tiny in the game. The map here doesn't change.";
const RESET_LABEL: &str = "Reset to Infrastructure";
const SHOW_LEVELS_LABEL: &str = "Show levels";
const HIDE_LEVELS_LABEL: &str = "Hide levels";

/// Element ids, used by the tests and the driver.
pub const PAGE_ID: &str = "rail-customize-page";
pub const OPTION_ID: &str = "rail-option";
pub const SIZE_ID: &str = "rail-option-nimby-scale";
pub const RESET_ID: &str = "rail-reset";

/// The key each window keeps its Customize view under.
const VIEW_KEY: &str = "rail-customize";

/// One line of a card.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Item {
    /// A row of [`OPTION_ROWS`], by key.
    Option(&'static str),
    /// A [`MultiRow`], by id.
    Multi(&'static str),
    Levels,
    Scale,
}

/// The cards, top to bottom, and what each holds.
const GROUPS: &[(&str, &[Item])] = &[
    (
        "Tracks",
        &[
            Item::Option(model::TRACKS_KEY),
            Item::Levels,
            Item::Multi("future"),
            Item::Multi("old"),
            Item::Option("catenaries"),
            Item::Option("substations"),
        ],
    ),
    (
        "Stations",
        &[
            Item::Option("stations"),
            Item::Option("platforms"),
            Item::Option("switches"),
            Item::Multi("station-labels"),
        ],
    ),
    (
        "Signals",
        &[
            Item::Option("signals"),
            Item::Option("boxes"),
            Item::Option("pois"),
        ],
    ),
    (
        "In NIMBY Rails",
        &[
            Item::Multi("colours"),
            Item::Scale,
            Item::Multi("speed-unit"),
        ],
    ),
];

/// Every option row with several choices, wherever it shows.
fn multi_rows() -> impl Iterator<Item = &'static MultiRow> {
    ALSO_SHOW_ROWS.iter().chain([&COLOURS_ROW, &SPEED_UNIT_ROW])
}

fn option_row(key: &str) -> Option<&'static OptionRow> {
    OPTION_ROWS.iter().find(|row| row.key == key)
}

fn multi_row(id: &str) -> Option<&'static MultiRow> {
    multi_rows().find(|row| row.id == id)
}

/// Whether `labels` fit a segmented control rather than a select.
fn fits_segmented<'a>(labels: impl ExactSizeIterator<Item = &'a str>) -> bool {
    let count = labels.len();
    count <= SEGMENTED_MAX_CHOICES && labels.map(str::len).sum::<usize>() <= SEGMENTED_MAX_LETTERS
}

/// What a select stands for: an option's values, or a multi row's choices.
#[derive(Clone, Copy)]
enum SelectTarget {
    Option(&'static OptionRow, &'static [Choice]),
    Multi(&'static MultiRow),
}

impl SelectTarget {
    fn id(self) -> String {
        match self {
            Self::Option(row, _) => format!("{OPTION_ID}-{}", row.key),
            Self::Multi(row) => format!("{OPTION_ID}-{}", row.id),
        }
    }

    fn labels(self) -> Vec<&'static str> {
        match self {
            Self::Option(_, choices) => choices.iter().map(|(_, label)| *label).collect(),
            Self::Multi(row) => row.choices.iter().map(|(label, _)| *label).collect(),
        }
    }

    /// The row of the current value, if any.
    fn selected(self, options: &Map<String, Value>) -> Option<usize> {
        match self {
            Self::Option(row, choices) => {
                let value = model::string_value(options, row.key)?;
                choices.iter().position(|(v, _)| *v == value)
            }
            Self::Multi(row) => row
                .choices
                .iter()
                .position(|(_, values)| model::choice_matches(options, values)),
        }
    }

    /// The options that picking choice `index` sets.
    fn changes(self, index: usize) -> Option<Map<String, Value>> {
        match self {
            Self::Option(row, choices) => {
                let (value, _) = choices.get(index)?;
                Some(Map::from_iter([(row.key.to_owned(), Value::from(*value))]))
            }
            Self::Multi(row) => {
                let (_, values) = row.choices.get(index)?;
                Some(model::choice_options(values))
            }
        }
    }
}

/// Every row that shows as a select, in page order.
fn select_targets() -> Vec<SelectTarget> {
    GROUPS
        .iter()
        .flat_map(|(_, items)| items.iter())
        .filter_map(|item| match *item {
            Item::Option(key) => {
                let row = option_row(key)?;
                match row.pick {
                    Pick::Select(choices) => Some(SelectTarget::Option(row, choices)),
                    Pick::One(choices)
                        if !fits_segmented(choices.iter().map(|(_, label)| *label)) =>
                    {
                        Some(SelectTarget::Option(row, choices))
                    }
                    _ => None,
                }
            }
            Item::Multi(id) => {
                let row = multi_row(id)?;
                (!fits_segmented(row.choices.iter().map(|(label, _)| *label)))
                    .then_some(SelectTarget::Multi(row))
            }
            Item::Levels | Item::Scale => None,
        })
        .collect()
}

type ChoiceSelect = SelectState<Vec<&'static str>>;

/// The Customize page as the Rail overlay page shows it. Each window keeps
/// its own [`Customize`] over the shared [`RailState`].
#[derive(IntoElement)]
pub struct CustomizePage;

impl RenderOnce for CustomizePage {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let Some(state) = super::state(cx) else {
            return gpui_kit::Empty.into_any_element();
        };
        window
            .use_keyed_state(VIEW_KEY, cx, |window, cx| Customize::new(state, window, cx))
            .into_any_element()
    }
}

/// The Customize page's content. It edits the app-wide [`RailState`].
pub struct Customize {
    state: Entity<RailState>,
    selects: Vec<(SelectTarget, Entity<ChoiceSelect>)>,
    scale: Entity<SliderState>,
    expanded_bands: Vec<&'static str>,
    _subscriptions: Vec<Subscription>,
}

impl Customize {
    pub fn new(state: Entity<RailState>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let options = state.read(cx).options().clone();
        let scale_value = model::nimby_scale(&options);
        let scale = cx.new(|_| {
            SliderState::new()
                .min(NIMBY_SCALE_MIN)
                .max(NIMBY_SCALE_MAX)
                .step(NIMBY_SCALE_STEP)
                .default_value(scale_value)
        });
        let mut subscriptions = vec![
            cx.subscribe_in(&scale, window, Self::on_scale_changed),
            cx.observe_in(&state, window, |this, state, window, cx| {
                this.follow_state(&state, window, cx);
            }),
        ];
        let selects: Vec<(SelectTarget, Entity<ChoiceSelect>)> = select_targets()
            .into_iter()
            .map(|target| {
                let selected = target
                    .selected(&options)
                    .map(|row| IndexPath::default().row(row));
                let select = cx.new(|cx| SelectState::new(target.labels(), selected, window, cx));
                (target, select)
            })
            .collect();
        subscriptions.extend(selects.iter().map(|(target, select)| {
            let target = *target;
            cx.subscribe_in(select, window, move |this, _, event, _, cx| {
                this.on_picked(target, event, cx);
            })
        }));
        Self {
            state,
            selects,
            scale,
            expanded_bands: Vec::new(),
            _subscriptions: subscriptions,
        }
    }

    fn on_picked(
        &mut self,
        target: SelectTarget,
        event: &SelectEvent<Vec<&'static str>>,
        cx: &mut Context<Self>,
    ) {
        let SelectEvent::Confirm(Some(label)) = event else {
            return;
        };
        let Some(index) = target.labels().iter().position(|l| l == label) else {
            return;
        };
        if let Some(changes) = target.changes(index) {
            self.state.update(cx, |state, cx| state.apply(changes, cx));
        }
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

    /// Keeps the selects and the slider on the current options when a preset
    /// or a reset changes them.
    fn follow_state(
        &mut self,
        state: &Entity<RailState>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let options = state.read(cx).options().clone();
        for (target, select) in &self.selects {
            let selected = target
                .selected(&options)
                .map(|row| IndexPath::default().row(row));
            select.update(cx, |select, cx| {
                if select.selected_index(cx) != selected {
                    select.set_selected_index(selected, window, cx);
                }
            });
        }
        let scale = model::nimby_scale(&options);
        self.scale.update(cx, |slider, cx| {
            if slider.value().end() != scale {
                slider.set_value(scale, window, cx);
            }
        });
        cx.notify();
    }

    fn select_for(&self, id: &str) -> Option<&Entity<ChoiceSelect>> {
        self.selects
            .iter()
            .find(|(target, _)| target.id() == id)
            .map(|(_, select)| select)
    }

    fn item(&self, item: Item, cx: &mut Context<Self>) -> Option<AnyElement> {
        match item {
            Item::Option(key) => option_row(key).map(|row| self.option(row, cx)),
            Item::Multi(id) => multi_row(id).map(|row| self.multi(row, cx)),
            Item::Levels => Some(self.levels(cx).into_any_element()),
            Item::Scale => Some(self.size(cx).into_any_element()),
        }
    }

    fn option(&self, row: &'static OptionRow, cx: &App) -> AnyElement {
        let options = self.state.read(cx).options();
        let id = format!("{OPTION_ID}-{}", row.key);
        match row.pick {
            Pick::Select(_) | Pick::One(_) if self.select_for(&id).is_some() => {
                self.select_row(&id, row.label, row.help, cx)
            }
            Pick::Select(_) => muted(row.label, cx).into_any_element(),
            Pick::One(choices) => {
                let selected = model::string_value(options, row.key)
                    .and_then(|value| choices.iter().position(|(v, _)| *v == value));
                let target = SelectTarget::Option(row, choices);
                let labels = choices.iter().map(|(_, label)| *label);
                beside(
                    row.label,
                    row.help,
                    segmented(&self.state, target, &id, labels, selected, cx),
                    cx,
                )
            }
            Pick::Switch(on, off) => {
                let state = self.state.clone();
                let key = row.key;
                let switch = Switch::new(SharedString::from(id))
                    .checked(model::string_value(options, key) == Some(on))
                    .accessibility_label(row.label)
                    .on_click(move |checked, _, cx| {
                        let value = if *checked { on } else { off };
                        state.update(cx, |state, cx| state.set(key, Value::from(value), cx));
                    });
                beside(row.label, row.help, switch, cx)
            }
            Pick::Many(choices) => {
                let chips = chips(&self.state, row.key, &id, choices, options, cx);
                stacked(row.label, row.help, chips, cx)
            }
        }
    }

    fn multi(&self, row: &'static MultiRow, cx: &App) -> AnyElement {
        let id = format!("{OPTION_ID}-{}", row.id);
        if self.select_for(&id).is_some() {
            return self.select_row(&id, row.label, row.help, cx);
        }
        let options = self.state.read(cx).options();
        let target = SelectTarget::Multi(row);
        let labels = row.choices.iter().map(|(label, _)| *label);
        let control = segmented(
            &self.state,
            target,
            &id,
            labels,
            target.selected(options),
            cx,
        );
        beside(row.label, row.help, control, cx)
    }

    fn select_row(
        &self,
        id: &str,
        label: &'static str,
        help: Option<&'static str>,
        cx: &App,
    ) -> AnyElement {
        let Some(select) = self.select_for(id) else {
            return muted(label, cx).into_any_element();
        };
        let control = div().w(px(SELECT_WIDTH)).child(
            Select::new(select)
                .id(SharedString::from(id.to_owned()))
                .accessibility_label(label)
                .small(),
        );
        beside(label, help, control, cx)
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
        labelled(LEVELS_LABEL, Some(&help), cx).children(bands)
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
        .small()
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
                    .small()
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

    fn size(&self, cx: &App) -> Div {
        let shown = self.scale.read(cx).value().end().round();
        labelled(SIZE_LABEL, Some(SIZE_HELP), cx).child(
            h_flex()
                .gap(px(ROW_GAP))
                .child(
                    div()
                        .id(SIZE_ID)
                        .role(gpui_kit::Role::Status)
                        .aria_label(SIZE_LABEL)
                        .aria_value(format!("{shown}%"))
                        .test_support()
                        .flex_1()
                        .px(px(SLIDER_INSET))
                        .child(Slider::new(&self.scale).accessibility_label(SIZE_LABEL)),
                )
                .child(div().text_sm().child(format!("{shown}%"))),
        )
    }

    fn header(&self, cx: &App) -> Div {
        let state = self.state.clone();
        v_flex()
            .gap(px(ROW_GAP))
            .child(
                h_flex()
                    .justify_between()
                    .gap(px(CONTROL_GAP))
                    .child(style::title(TITLE))
                    .child(
                        style::button(RESET_ID, ButtonRole::Ghost, RESET_LABEL, cx).on_click(
                            move |_, _, cx| {
                                state.update(cx, |state, cx| {
                                    state.apply_preset(RESET_PRESET, cx);
                                });
                            },
                        ),
                    ),
            )
            .child(muted(NOTE, cx))
    }
}

impl Render for Customize {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let cards = GROUPS
            .iter()
            .map(|(title, items)| {
                let rows = items
                    .iter()
                    .filter_map(|item| self.item(*item, cx))
                    .collect::<Vec<_>>();
                card(title, rows, cx)
            })
            .collect::<Vec<_>>();
        v_flex()
            .id(PAGE_ID)
            .test_support()
            .w_full()
            .gap(px(PAGE_GAP))
            .child(self.header(cx))
            .children(cards)
    }
}

/// A titled card holding a group's rows.
fn card(title: &str, rows: Vec<AnyElement>, cx: &App) -> Div {
    v_flex()
        .gap(px(ROW_GAP))
        .child(style::overline(title.to_owned(), cx))
        .child(style::card(cx).gap(px(CARD_GAP)).children(rows))
}

/// The same colour choice in Customize and the guide.
pub(crate) fn colours(state: &Entity<RailState>, id: &str, cx: &App) -> impl IntoElement + use<> {
    let target = SelectTarget::Multi(&COLOURS_ROW);
    let labels = COLOURS_ROW.choices.iter().map(|(label, _)| *label);
    segmented(
        state,
        target,
        id,
        labels,
        target.selected(state.read(cx).options()),
        cx,
    )
}

/// A segmented control for an exclusive choice.
fn segmented<'a>(
    state: &Entity<RailState>,
    target: SelectTarget,
    id: &str,
    labels: impl Iterator<Item = &'a str>,
    selected: Option<usize>,
    cx: &App,
) -> ToggleGroup {
    let state = state.clone();
    ToggleGroup::new(SharedString::from(id.to_owned()))
        .segmented()
        .single()
        .outline()
        .small()
        .rounded(px(style::RADIUS_CONTROL))
        .bg(cx.theme().muted)
        .children(labels.enumerate().map(|(index, label)| {
            toggle(format!("{id}-{index}"), label, selected == Some(index), cx)
        }))
        .on_click(move |checks, _, cx| {
            // A click on the checked segment clears the group; the option keeps
            // its value.
            let Some(index) = checks.iter().position(|checked| *checked) else {
                return;
            };
            if let Some(changes) = target.changes(index) {
                state.update(cx, |state, cx| state.apply(changes, cx));
            }
        })
}

fn toggle(id: String, label: &str, checked: bool, cx: &App) -> Toggle {
    Toggle::new(SharedString::from(id))
        .label(label.to_owned())
        .outline()
        .small()
        .h(px(style::CONTROL_HEIGHT))
        .text_size(px(style::TEXT_BODY))
        .checked(checked)
        .when(checked, |toggle| {
            toggle
                .bg(style::selected_fill(cx))
                .border_color(style::selected_border(cx))
                .text_color(cx.theme().primary)
                .font_weight(FontWeight::MEDIUM)
        })
}

/// Toggle chips for a set of values.
fn chips(
    state: &Entity<RailState>,
    key: &'static str,
    id: &str,
    choices: &'static [Choice],
    options: &Map<String, Value>,
    cx: &App,
) -> impl IntoElement {
    let selected = model::list_values(options, key);
    h_flex()
        .flex_wrap()
        .gap(px(ROW_GAP))
        .children(choices.iter().map(|(value, label)| {
            let state = state.clone();
            toggle(format!("{id}-{value}"), label, selected.contains(value), cx).on_click(
                move |_, _, cx| {
                    state.update(cx, |state, cx| {
                        let next = model::toggled(state.options(), key, value);
                        state.set(key, next, cx);
                    });
                },
            )
        }))
}

/// A row with its control to the right of the label, and the help under
/// both so it can use the row's width.
fn beside(label: &str, help: Option<&str>, control: impl IntoElement, cx: &App) -> AnyElement {
    v_flex()
        .w_full()
        .gap(px(ROW_GAP / 2.0))
        .child(
            h_flex()
                .w_full()
                .justify_between()
                .gap(px(CONTROL_GAP))
                .child(style::label(label.to_owned()).flex_1().min_w_0())
                .child(div().flex_none().child(control)),
        )
        .children(help.map(|help| muted(help, cx)))
        .into_any_element()
}

/// A row with its control under the label.
fn stacked(label: &str, help: Option<&str>, control: impl IntoElement, cx: &App) -> AnyElement {
    labelled(label, help, cx).child(control).into_any_element()
}

fn labelled(label: &str, help: Option<&str>, cx: &App) -> Div {
    text(label, help, cx).gap(px(ROW_GAP))
}

fn text(label: &str, help: Option<&str>, cx: &App) -> Div {
    v_flex()
        .gap(px(ROW_GAP / 2.0))
        .child(style::label(label.to_owned()))
        .children(help.map(|help| muted(help, cx)))
}

fn muted(text: &str, cx: &App) -> Div {
    style::secondary(text.to_owned(), cx)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn items() -> Vec<Item> {
        GROUPS
            .iter()
            .flat_map(|(_, items)| items.iter().copied())
            .collect()
    }

    #[test]
    fn every_option_shows_in_exactly_one_card() {
        let items = items();
        for row in OPTION_ROWS {
            let count = items
                .iter()
                .filter(|item| **item == Item::Option(row.key))
                .count();
            assert_eq!(count, 1, "{}", row.key);
        }
        for row in multi_rows() {
            let count = items
                .iter()
                .filter(|item| **item == Item::Multi(row.id))
                .count();
            assert_eq!(count, 1, "{}", row.id);
        }
        assert!(items.iter().all(|item| match item {
            Item::Option(key) => option_row(key).is_some(),
            Item::Multi(id) => multi_row(id).is_some(),
            Item::Levels | Item::Scale => true,
        }));
    }

    #[test]
    fn long_or_many_choices_get_a_select_and_short_ones_a_segmented_control() {
        let ids: Vec<String> = select_targets().into_iter().map(SelectTarget::id).collect();
        for select in [
            "tracks",
            "stations",
            "catenaries",
            "boxes",
            "substations",
            "future",
        ] {
            assert!(ids.contains(&format!("{OPTION_ID}-{select}")), "{select}");
        }
        for segmented in [
            "platforms",
            "old",
            "station-labels",
            "colours",
            "speed-unit",
        ] {
            assert!(
                !ids.contains(&format!("{OPTION_ID}-{segmented}")),
                "{segmented}"
            );
        }
    }

    #[test]
    fn a_choice_sets_the_values_it_names() {
        let target = SelectTarget::Multi(&COLOURS_ROW);
        let dark = target.changes(1).expect("Dark is the second choice");
        assert_eq!(dark.get(model::THEME_KEY), Some(&Value::from("dark")));
        assert_eq!(target.selected(&dark), Some(1));
        assert_eq!(target.changes(2), None);
    }
}
