//! The search box over the map: a place name searched on Enter, or a pasted
//! openrailwaymap link.

use std::sync::Arc;

use gpui::{
    AppContext as _, Context, Entity, EventEmitter, InteractiveElement, IntoElement, MouseButton,
    ParentElement, Render, SharedString, StatefulInteractiveElement, Styled, Subscription, Task,
    Window, div, px, rgba,
};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use turnout_core::web_mercator::{LngLat, LngLatBounds};

use super::search::{CREDIT, Geocoder, Place, Query, SearchError, parse_query};

pub const PLACEHOLDER: &str = "Search a place or paste an openrailwaymap link";
const SEARCHING: &str = "Searching…";
const UNREACHABLE: &str = "Couldn't reach the place search. Check your internet connection.";
const TRY_AGAIN: &str = "Try again";
const WIDTH: f32 = 340.0;
const PANEL_BG: u32 = 0xffff_fff0;
const PANEL_TEXT: u32 = 0x2020_20ff;
const MUTED_TEXT: u32 = 0x6060_60ff;
const HOVER_BG: u32 = 0x0000_0010;
const TEXT_SIZE: f32 = 12.0;
const SMALL_TEXT_SIZE: f32 = 11.0;
const ROW_PADDING: f32 = 6.0;
const GAP: f32 = 4.0;
const RADIUS: f32 = 6.0;

/// Where the map should go.
#[derive(Debug, Clone, PartialEq)]
pub enum Destination {
    Point {
        center: LngLat,
        zoom: f64,
    },
    Place {
        center: LngLat,
        bounds: Option<LngLatBounds>,
    },
}

pub enum SearchBoxEvent {
    Go(Destination),
}

#[derive(Debug, Clone, PartialEq)]
enum Status {
    Idle,
    Searching,
    NoResults(String),
    Failed(String),
    Results(Vec<Place>),
}

pub struct SearchBox {
    input: Entity<InputState>,
    geocoder: Arc<dyn Geocoder>,
    status: Status,
    task: Option<Task<()>>,
    _enter: Subscription,
}

impl EventEmitter<SearchBoxEvent> for SearchBox {}

impl SearchBox {
    pub fn new(geocoder: Arc<dyn Geocoder>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let input = cx.new(|cx| InputState::new(window, cx).placeholder(PLACEHOLDER));
        let enter = cx.subscribe(&input, |this: &mut Self, input, event: &InputEvent, cx| {
            if let InputEvent::PressEnter { .. } = event {
                let text = input.read(cx).value().to_string();
                this.submit(&text, cx);
            }
        });
        Self {
            input,
            geocoder,
            status: Status::Idle,
            task: None,
            _enter: enter,
        }
    }

    /// Acts on what was entered: flies to a pasted link's view, or searches.
    pub fn submit(&mut self, text: &str, cx: &mut Context<Self>) {
        match parse_query(text) {
            Query::Blank => self.set_status(Status::Idle, cx),
            Query::Link { center, zoom } => {
                self.set_status(Status::Idle, cx);
                cx.emit(SearchBoxEvent::Go(Destination::Point { center, zoom }));
            }
            Query::Text(query) => self.search(query, cx),
        }
    }

    fn search(&mut self, query: String, cx: &mut Context<Self>) {
        self.set_status(Status::Searching, cx);
        let answer = self.geocoder.search(query.clone());
        self.task = Some(cx.spawn(async move |this, cx| {
            let result = answer.await;
            this.update(cx, |search, cx| search.finished(query, result, cx))
                .ok();
        }));
    }

    fn finished(
        &mut self,
        query: String,
        result: Result<Vec<Place>, SearchError>,
        cx: &mut Context<Self>,
    ) {
        self.task = None;
        let status = match result {
            Ok(places) if places.is_empty() => Status::NoResults(query),
            Ok(places) => {
                go_to(&places[0], cx);
                Status::Results(places)
            }
            Err(SearchError::Unreachable(_)) => Status::Failed(query),
        };
        self.set_status(status, cx);
    }

    fn set_status(&mut self, status: Status, cx: &mut Context<Self>) {
        self.status = status;
        cx.notify();
    }

    fn status_line(&self, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        let line = |text: SharedString| panel_row().text_color(rgba(MUTED_TEXT)).child(text);
        match &self.status {
            Status::Idle => None,
            Status::Searching => Some(line(SEARCHING.into()).into_any_element()),
            Status::NoResults(query) => {
                Some(line(format!("No places found for “{query}”.").into()).into_any_element())
            }
            Status::Failed(query) => {
                let query = query.clone();
                Some(
                    panel_row()
                        .flex()
                        .gap(px(GAP))
                        .text_color(rgba(MUTED_TEXT))
                        .child(UNREACHABLE)
                        .child(
                            div()
                                .id("search-retry")
                                .text_color(rgba(PANEL_TEXT))
                                .underline()
                                .cursor_pointer()
                                .child(TRY_AGAIN)
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.search(query.clone(), cx);
                                })),
                        )
                        .into_any_element(),
                )
            }
            Status::Results(places) => Some(results(places, cx)),
        }
    }
}

fn go_to(place: &Place, cx: &mut Context<SearchBox>) {
    cx.emit(SearchBoxEvent::Go(Destination::Place {
        center: place.center,
        bounds: place.bounds,
    }));
}

fn panel_row() -> gpui::Div {
    div().px(px(ROW_PADDING)).py(px(ROW_PADDING / 2.0))
}

fn results(places: &[Place], cx: &mut Context<SearchBox>) -> gpui::AnyElement {
    let rows = places.iter().enumerate().map(|(i, place)| {
        let place_for_click = place.clone();
        panel_row()
            .id(("search-result", i))
            .text_color(rgba(PANEL_TEXT))
            .cursor_pointer()
            .hover(|s| s.bg(rgba(HOVER_BG)))
            .child(SharedString::from(place.name.clone()))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |_, _, _, cx| go_to(&place_for_click, cx)),
            )
    });
    div()
        .flex()
        .flex_col()
        .children(rows)
        .child(
            panel_row()
                .text_size(px(SMALL_TEXT_SIZE))
                .text_color(rgba(MUTED_TEXT))
                .child(CREDIT),
        )
        .into_any_element()
}

impl Render for SearchBox {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let status = self.status_line(cx);
        div()
            .id("map-search")
            .occlude()
            .w(px(WIDTH))
            .flex()
            .flex_col()
            .gap(px(GAP))
            .text_size(px(TEXT_SIZE))
            .child(Input::new(&self.input))
            .children(
                status.map(|status| div().bg(rgba(PANEL_BG)).rounded(px(RADIUS)).child(status)),
            )
    }
}

/// Reads the box's status for tests.
#[cfg(any(test, feature = "test-support"))]
impl SearchBox {
    #[must_use]
    pub fn status_text(&self) -> Option<String> {
        match &self.status {
            Status::Idle => None,
            Status::Searching => Some(SEARCHING.into()),
            Status::NoResults(query) => Some(format!("No places found for “{query}”.")),
            Status::Failed(_) => Some(UNREACHABLE.into()),
            Status::Results(places) => Some(format!("{} places", places.len())),
        }
    }

    pub fn set_text(&self, text: &str, window: &mut Window, cx: &mut gpui::App) {
        self.input
            .update(cx, |input, cx| input.set_value(text.to_owned(), window, cx));
    }
}
