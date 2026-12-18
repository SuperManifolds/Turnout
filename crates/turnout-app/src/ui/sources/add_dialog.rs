//! The "Add a map to <source>" dialog. It explains each kind of map by what
//! the user has, and adds the result to the source whose button opened it.

use std::rc::Rc;

use gpui_kit::base::ObservedElement;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, IconName, Sizable as _, WindowExt as _,
};
use gpui_kit::prelude::*;
use gpui_kit::{
    App, ClickEvent, Context, Div, Entity, PathPromptOptions, Role, SharedString, Stateful,
    TestSupportExt as _, WeakEntity, Window, div, px,
};

use super::backend::{
    AppleAvailability, CartoMetroCity, NewLayer, ServiceKind, ServiceMap, SourcesBackend,
};
use super::copy;
use super::model::{self, ADD_CHOICES, AddChoice};
use super::panel::SourcesPanel;

const LIST_GAP: f32 = 6.;
const ROW_PADDING: f32 = 8.;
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
        self.step = Step::Choose;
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
                Self::render_maps(*kind, url, maps, cx).into_any_element()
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
                        Button::new("add-back")
                            .disabled(self.busy)
                            .ghost()
                            .xsmall()
                            .icon(IconName::ChevronLeft)
                            .label(copy::BACK)
                            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.back(cx))),
                    ),
                )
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
            .when_some(self.error.clone(), |el, error| {
                el.child(
                    div()
                        .id("add-error")
                        .role(Role::Alert)
                        .test_support()
                        .aria_label(SharedString::from(error.clone()))
                        .text_sm()
                        .text_color(cx.theme().danger)
                        .child(error),
                )
            })
            .child(
                div()
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .child(copy::ADD_FOOTER),
            )
    }
}

impl AddMapDialog {
    fn render_choices(&self, cx: &Context<Self>) -> impl IntoElement {
        let apple = self.apple;
        div()
            .id("add-choices")
            .flex()
            .flex_col()
            .gap(px(LIST_GAP))
            .children(ADD_CHOICES.iter().map(|&choice| {
                let enabled = choice.enabled(apple);
                list_row(
                    choice.id().into(),
                    choice.title(),
                    Some(choice.help(apple)),
                    cx,
                )
                .when(!enabled, |el| el.opacity(0.5))
                .when(enabled, |el| {
                    el.cursor_pointer()
                        .hover(|style| style.bg(cx.theme().accent))
                        .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                            this.choose(choice, window, cx);
                        }))
                })
            }))
    }

    fn render_link(&self, choice: AddChoice, cx: &Context<Self>) -> impl IntoElement {
        let submit = if choice.service().is_some() {
            copy::FIND_MAPS
        } else {
            copy::ADD
        };
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(
                div()
                    .text_sm()
                    .font_weight(gpui_kit::FontWeight::MEDIUM)
                    .child(choice.title()),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .child(choice.help(self.apple)),
            )
            .child(
                div()
                    .flex()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .child(Input::new(&self.link).id("link-input")),
                    )
                    .child(
                        Button::new("link-submit")
                            .disabled(self.busy)
                            .primary()
                            .small()
                            .label(submit)
                            .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                                this.submit_link(window, cx);
                            })),
                    ),
            )
    }

    fn render_maps(
        kind: ServiceKind,
        url: &str,
        maps: &[ServiceMap],
        cx: &Context<Self>,
    ) -> impl IntoElement {
        div()
            .id("service-maps")
            .flex()
            .flex_col()
            .gap(px(LIST_GAP))
            .max_h(px(LIST_MAX_HEIGHT))
            .overflow_y_scroll()
            .child(div().text_sm().child(if maps.is_empty() {
                copy::NO_MAPS_FOUND
            } else {
                copy::PICK_A_MAP
            }))
            .children(maps.iter().enumerate().map(|(index, map)| {
                let layer = model::service_layer(kind, url, &map.id, &map.title);
                pick_row(format!("service-map-{index}").into(), &map.title, layer, cx)
            }))
    }

    fn render_cities(&self, cities: &[CartoMetroCity], cx: &Context<Self>) -> impl IntoElement {
        let query = self.filter.read(cx).value();
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(div().text_sm().child(copy::PICK_A_CITY))
            .child(Input::new(&self.filter).id("city-filter"))
            .child(
                div()
                    .id("cities")
                    .flex()
                    .flex_col()
                    .gap(px(LIST_GAP))
                    .max_h(px(LIST_MAX_HEIGHT))
                    .overflow_y_scroll()
                    .children(
                        model::filter_cities(cities, &query)
                            .into_iter()
                            .enumerate()
                            .map(|(index, city)| {
                                pick_row(
                                    format!("city-{index}").into(),
                                    &city.name,
                                    model::cartometro_layer(city),
                                    cx,
                                )
                            }),
                    ),
            )
    }
}

/// A bordered row with a title and an optional line of help.
fn list_row(
    element: SharedString,
    title: &str,
    help: Option<&str>,
    cx: &Context<AddMapDialog>,
) -> ObservedElement<Stateful<Div>> {
    div()
        .id(element)
        .test_support()
        .flex()
        .flex_col()
        .gap_1()
        .p(px(ROW_PADDING))
        .rounded(cx.theme().radius)
        .border_1()
        .border_color(cx.theme().border)
        .child(
            div()
                .text_sm()
                .font_weight(gpui_kit::FontWeight::MEDIUM)
                .child(title.to_owned()),
        )
        .when_some(help, |el, help| {
            el.child(
                div()
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .child(help.to_owned()),
            )
        })
}

/// A row that adds `layer` when clicked.
fn pick_row(
    element: SharedString,
    title: &str,
    layer: NewLayer,
    cx: &Context<AddMapDialog>,
) -> impl IntoElement {
    list_row(element, title, None, cx)
        .cursor_pointer()
        .hover(|style| style.bg(cx.theme().accent))
        .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
            this.add(layer.clone(), window, cx);
        }))
}
