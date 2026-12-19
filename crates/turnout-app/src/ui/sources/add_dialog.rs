//! The "Add a map to <source>" dialog. It explains each kind of map by what
//! the user has, and adds the result to the source whose button opened it.

use std::rc::Rc;

use crate::ui::alert::Alert;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, IconName, Sizable as _, WindowExt as _, h_flex,
    v_flex,
};
use gpui_kit::prelude::*;
use gpui_kit::{
    App, ClickEvent, Context, Entity, PathPromptOptions, Role, SharedString, TestSupportExt as _,
    WeakEntity, Window, div, px,
};

use super::backend::{
    AppleAvailability, CartoMetroCity, NewLayer, ServiceKind, ServiceMap, SourcesBackend,
};
use super::copy;
use super::model::{self, ADD_CHOICES, AddChoice};
use super::panel::{SourcesEvent, SourcesPanel};
use crate::assets::Lucide;
use crate::ui::style::{self, ButtonRole};

const LIST_GAP: f32 = style::SPACE_SM;
const TILE_COLUMNS: usize = 2;
const LIST_MAX_HEIGHT: f32 = 320.;

/// The same file choices and validation for adding and locating a map.
pub(super) fn pick_map_file(
    prompt: &'static str,
    cx: &App,
) -> super::backend::Reply<Option<NewLayer>> {
    let picked = cx.prompt_for_paths(PathPromptOptions {
        files: true,
        directories: false,
        multiple: false,
        prompt: Some(prompt.into()),
    });
    Box::pin(async move {
        match picked.await {
            Ok(Ok(Some(paths))) => paths
                .first()
                .map(|path| model::file_layer(path))
                .transpose(),
            Ok(Ok(None)) | Err(_) => Ok(None),
            Ok(Err(e)) => Err(format!("{} {e}", copy::PICKER_FAILED)),
        }
    })
}

/// Where the dialog is.
enum Step {
    /// The list of kinds.
    Choose,
    /// A link field for a tile link or a map server.
    Link(AddChoice),
    /// The maps a server listed for `url`.
    Maps {
        kind: ServiceKind,
        url: String,
        maps: Vec<ServiceMap>,
    },
    /// `CartoMetro`'s cities.
    Cities(Vec<CartoMetroCity>),
}

/// The dialog's content. Created once per opening, outside the dialog builder,
/// so its inputs keep their text across rebuilds.
pub struct AddMapDialog {
    /// The source every add goes to.
    target: u32,
    backend: Rc<dyn SourcesBackend>,
    apple: AppleAvailability,
    panel: WeakEntity<SourcesPanel>,
    step: Step,
    link: Entity<InputState>,
    filter: Entity<InputState>,
    map_filter: Entity<InputState>,
    busy: bool,
    error: Option<String>,
}

impl AddMapDialog {
    pub fn new(
        target: u32,
        backend: Rc<dyn SourcesBackend>,
        apple: AppleAvailability,
        panel: WeakEntity<SourcesPanel>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let link = cx.new(|cx| InputState::new(window, cx));
        let filter = cx.new(|cx| InputState::new(window, cx).placeholder(copy::FILTER_CITIES));
        let map_filter = cx.new(|cx| InputState::new(window, cx).placeholder("Filter maps"));
        cx.subscribe(&map_filter, |_, _, _: &InputEvent, cx| cx.notify())
            .detach();
        cx.subscribe_in(&link, window, |this, _, event: &InputEvent, window, cx| {
            if matches!(event, InputEvent::PressEnter { .. }) {
                this.submit_link(window, cx);
            }
        })
        .detach();
        cx.subscribe(&filter, |_, _, _: &InputEvent, cx| cx.notify())
            .detach();
        Self {
            target,
            backend,
            apple,
            panel,
            step: Step::Choose,
            link,
            filter,
            map_filter,
            busy: false,
            error: None,
        }
    }

    fn choose(&mut self, choice: AddChoice, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        self.error = None;
        if let Some(layer) = choice.ready_layer() {
            self.add(layer, window, cx);
            return;
        }
        match choice {
            AddChoice::File => self.pick_file(window, cx),
            AddChoice::CartoMetro => self.load_cities(window, cx),
            _ => self.ask_for_link(choice, window, cx),
        }
    }

    fn ask_for_link(&mut self, choice: AddChoice, window: &mut Window, cx: &mut Context<Self>) {
        let placeholder = match choice.service() {
            Some(ServiceKind::Wms) => copy::WMS_PLACEHOLDER,
            Some(ServiceKind::Wmts) => copy::WMTS_PLACEHOLDER,
            Some(ServiceKind::ArcGis) => copy::ARCGIS_PLACEHOLDER,
            None => copy::XYZ_PLACEHOLDER,
        };
        self.link.update(cx, |input, cx| {
            input.set_value("", window, cx);
            input.set_placeholder(placeholder, window, cx);
        });
        self.step = Step::Link(choice);
        cx.notify();
    }

    fn back(&mut self, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        self.step = match self.step {
            Step::Maps { kind, .. } => Step::Link(match kind {
                ServiceKind::Wms => AddChoice::Wms,
                ServiceKind::Wmts => AddChoice::Wmts,
                ServiceKind::ArcGis => AddChoice::ArcGis,
            }),
            _ => Step::Choose,
        };
        self.error = None;
        cx.notify();
    }

    /// Adds a tile link, or asks a map server what maps it has.
    fn submit_link(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        let Step::Link(choice) = self.step else {
            return;
        };
        let link = self.link.read(cx).value().to_string();
        let Some(kind) = choice.service() else {
            match model::xyz_layer(&link) {
                Ok(layer) => self.add(layer, window, cx),
                Err(message) => self.show_error(message.to_owned(), cx),
            }
            return;
        };
        match model::validate_link(&link) {
            Ok(url) => self.list_maps(kind, url, window, cx),
            Err(message) => self.show_error(message.to_owned(), cx),
        }
    }

    fn list_maps(
        &mut self,
        kind: ServiceKind,
        url: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.map_filter
            .update(cx, |input, cx| input.set_value("", window, cx));
        let reply = self.backend.list_service_maps(kind, url.clone());
        self.set_busy(cx);
        cx.spawn_in(window, async move |this, cx| {
            let result = reply.await;
            this.update(cx, |this, cx| match result {
                Ok(maps) => this.show_step(Step::Maps { kind, url, maps }, cx),
                Err(e) => this.show_error(e, cx),
            })
        })
        .detach();
    }

    fn load_cities(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let reply = self.backend.cartometro_cities();
        self.set_busy(cx);
        cx.spawn_in(window, async move |this, cx| {
            let result = reply.await;
            this.update(cx, |this, cx| match result {
                Ok(cities) => this.show_step(Step::Cities(cities), cx),
                Err(e) => this.show_error(e, cx),
            })
        })
        .detach();
    }

    /// Opens the system file picker, then checks what was picked before adding it.
    fn pick_file(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.set_busy(cx);
        let picked = pick_map_file(copy::PICK_FILE_PROMPT, cx);
        cx.spawn_in(window, async move |this, cx| {
            let result = picked.await;
            let _ = this.update_in(cx, |this, window, cx| match result {
                Ok(Some(layer)) => {
                    this.busy = false;
                    this.add(layer, window, cx);
                }
                Ok(None) => this.show_step(Step::Choose, cx),
                Err(message) => this.show_error(message, cx),
            });
        })
        .detach();
    }

    /// Adds `layer` to the target source and closes the dialog when it's in.
    fn add(&mut self, layer: NewLayer, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        let reply = self.backend.add_layer(self.target, layer);
        let panel = self.panel.clone();
        self.set_busy(cx);
        cx.spawn_in(window, async move |this, cx| {
            let result = reply.await;
            let _ = this.update_in(cx, |this, window, cx| match result {
                Ok(snapshot) => {
                    let _ = panel.update(cx, |panel, cx| panel.apply(snapshot, cx));
                    window.close_dialog(cx);
                }
                Err(e) => this.show_error(e, cx),
            });
        })
        .detach();
    }

    fn set_busy(&mut self, cx: &mut Context<Self>) {
        self.busy = true;
        self.error = None;
        cx.notify();
    }

    fn show_step(&mut self, step: Step, cx: &mut Context<Self>) {
        self.step = step;
        self.busy = false;
        cx.notify();
    }

    fn show_error(&mut self, error: String, cx: &mut Context<Self>) {
        self.error = Some(error);
        self.busy = false;
        cx.notify();
    }
}

impl Render for AddMapDialog {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let body = match &self.step {
            Step::Choose => self.render_choices(cx).into_any_element(),
            Step::Link(choice) => self.render_link(*choice, cx).into_any_element(),
            Step::Maps { kind, url, maps } => {
                self.render_maps(*kind, url, maps, cx).into_any_element()
            }
            Step::Cities(cities) => self.render_cities(cities, cx).into_any_element(),
        };
        div()
            .id("add-map-dialog")
            .flex()
            .flex_col()
            .gap_3()
            .when(!matches!(self.step, Step::Choose), |el| {
                el.child(
                    div().flex().child(
                        style::button("add-back", ButtonRole::Ghost, copy::BACK, cx)
                            .disabled(self.busy)
                            .icon(IconName::ChevronLeft)
                            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.back(cx))),
                    ),
                )
            })
            .when_some(self.error.clone(), |el, error| {
                el.child(Alert::error("add-error", error))
            })
            .child(body)
            .when(self.busy, |el| {
                el.child(
                    div()
                        .text_sm()
                        .text_color(cx.theme().muted_foreground)
                        .child(copy::LOADING),
                )
            })
            .child(
                style::secondary(copy::ADD_FOOTER, cx)
                    .id("add-footer")
                    .role(Role::Label)
                    .aria_label(copy::ADD_FOOTER)
                    .test_support(),
            )
    }
}

impl AddMapDialog {
    fn render_choices(&self, cx: &Context<Self>) -> impl IntoElement {
        v_flex()
            .id("add-choices")
            .gap(px(style::SPACE_MD))
            .children(ADD_CHOICES.iter().map(|&(title, choices)| {
                v_flex()
                    .gap(px(LIST_GAP))
                    .child(style::overline(title, cx))
                    .children(choices.chunks(TILE_COLUMNS).map(|row| {
                        h_flex()
                            .items_stretch()
                            .gap(px(style::SPACE_MD))
                            .children(row.iter().map(|&choice| self.tile(choice, cx)))
                            .when(row.len() < TILE_COLUMNS && choices.len() > 1, |row| {
                                row.child(div().flex_1())
                            })
                    }))
            }))
    }

    fn tile(&self, choice: AddChoice, cx: &Context<Self>) -> impl IntoElement {
        let enabled = choice.enabled(self.apple);
        let icon = match choice {
            _ if !enabled => Lucide::Lock,
            AddChoice::File => Lucide::FileImage,
            AddChoice::Xyz => Lucide::Link,
            AddChoice::Wms | AddChoice::Wmts | AddChoice::ArcGis => Lucide::Server,
            AddChoice::CartoMetro => Lucide::TrainFront,
            _ => Lucide::Globe,
        };
        let help = choice.help(self.apple);
        style::card(cx)
            .id(choice.id())
            .test_support()
            .flex_1()
            .min_w_0()
            .gap(px(style::SPACE_XS))
            .child(
                h_flex()
                    .gap(px(style::SPACE_SM))
                    .child(Icon::new(icon).size(px(style::ICON)).flex_none())
                    .child(style::label(choice.title()).flex_1().min_w_0()),
            )
            .when(enabled, |tile| {
                tile.role(Role::Button)
                    .aria_label(choice.title())
                    .focusable()
                    .tab_index(0)
                    .cursor_pointer()
                    .hover(|s| s.bg(cx.theme().secondary_hover))
                    .focus(|s| s.border_color(style::selected_border(cx)))
                    .child(style::secondary(help, cx).line_clamp(2))
                    .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                        this.choose(choice, window, cx);
                    }))
            })
            .when(!enabled, |tile| {
                tile.child(
                    h_flex().child(
                        style::button((choice.id(), 0_usize), ButtonRole::Ghost, "Set up", cx)
                            .tooltip(help)
                            .disabled(self.busy)
                            .on_click(cx.listener(|this, _, window, cx| {
                                window.close_dialog(cx);
                                let _ = this
                                    .panel
                                    .update(cx, |_, cx| cx.emit(SourcesEvent::OpenSettings));
                            })),
                    ),
                )
            })
    }

    fn render_link(&self, choice: AddChoice, cx: &Context<Self>) -> impl IntoElement {
        let submit = if choice.service().is_some() {
            copy::FIND_MAPS
        } else {
            copy::ADD
        };
        v_flex()
            .gap(px(style::SPACE_MD))
            .child(style::label(choice.title()))
            .child(style::secondary(choice.help(self.apple), cx))
            .child(
                h_flex()
                    .gap(px(style::SPACE_MD))
                    .child(
                        div().flex_1().child(
                            Input::new(&self.link)
                                .id("link-input")
                                .aria_label(choice.title())
                                .small()
                                .min_h(px(style::CONTROL_HEIGHT)),
                        ),
                    )
                    .child(
                        style::button("link-submit", ButtonRole::Primary, submit, cx)
                            .disabled(self.busy)
                            .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                                this.submit_link(window, cx);
                            })),
                    ),
            )
    }

    fn render_maps(
        &self,
        kind: ServiceKind,
        url: &str,
        maps: &[ServiceMap],
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let query = self.map_filter.read(cx).value();
        let mut matches = model::filter_maps(maps, &query).peekable();
        v_flex()
            .gap(px(LIST_GAP))
            .child(Input::new(&self.map_filter).id("map-filter"))
            .child(div().text_sm().child(if matches.peek().is_some() {
                copy::PICK_A_MAP
            } else {
                copy::NO_MAPS_FOUND
            }))
            .child(
                v_flex()
                    .id("service-maps")
                    .gap(px(LIST_GAP))
                    .max_h(px(LIST_MAX_HEIGHT))
                    .overflow_y_scroll()
                    .children(matches.enumerate().map(|(index, map)| {
                        let layer = model::service_layer(kind, url, &map.id, &map.title);
                        pick_row(format!("service-map-{index}").into(), &map.title, layer, cx)
                    })),
            )
    }

    fn render_cities(&self, cities: &[CartoMetroCity], cx: &Context<Self>) -> impl IntoElement {
        let query = self.filter.read(cx).value();
        let matches = model::filter_cities(cities, &query);
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(div().text_sm().child(copy::PICK_A_CITY))
            .child(
                Input::new(&self.filter)
                    .id("city-filter")
                    .aria_label(copy::FILTER_CITIES),
            )
            .when(matches.is_empty(), |el| {
                el.child(crate::ui::settings::layout::status(
                    "no-cities",
                    copy::NO_CITIES,
                    cx,
                ))
            })
            .child(
                div()
                    .id("cities")
                    .flex()
                    .flex_col()
                    .gap(px(LIST_GAP))
                    .max_h(px(LIST_MAX_HEIGHT))
                    .overflow_y_scroll()
                    .children(matches.into_iter().enumerate().map(|(index, city)| {
                        pick_row(
                            format!("city-{index}").into(),
                            &city.name,
                            model::cartometro_layer(city),
                            cx,
                        )
                    })),
            )
    }
}

/// A row that adds `layer` when clicked.
fn pick_row(
    element: SharedString,
    title: &str,
    layer: NewLayer,
    cx: &Context<AddMapDialog>,
) -> impl IntoElement {
    style::card(cx)
        .id(element)
        .role(Role::Button)
        .aria_label(title.to_owned())
        .test_support()
        .child(style::label(title.to_owned()))
        .cursor_pointer()
        .hover(|style| style.bg(cx.theme().secondary_hover))
        .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
            this.add(layer.clone(), window, cx);
        }))
}
