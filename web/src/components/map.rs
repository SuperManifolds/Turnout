use leptos::{
    IntoView, component, create_effect, create_node_ref, html, spawn_local, view, wasm_bindgen,
    web_sys,
};
use turnout_core::orm_url::parse_orm_link;
use wasm_bindgen::JsCast;
use wasm_bindgen::prelude::*;

const ORM_DEFAULT_STYLE: &str = "orm";

#[wasm_bindgen]
extern "C" {
    fn map_init(container: &web_sys::HtmlElement) -> JsValue;
    fn map_on_load(callback: &Closure<dyn Fn()>);
    fn map_fly_to(lng: f64, lat: f64, zoom: f64);
    fn map_set_orm_style(style_name: &str);
    fn map_set_orm_port(port: u16);
}

#[component]
pub fn Map() -> impl IntoView {
    let map_ref = create_node_ref::<html::Div>();

    // Listen for paste events on the window to handle ORM links
    create_effect(move |_| {
        let closure = Closure::<dyn Fn(web_sys::Event)>::new(move |ev: web_sys::Event| {
            let Some(clipboard_ev) = ev.dyn_ref::<web_sys::ClipboardEvent>() else { return };
            let Some(data) = clipboard_ev.clipboard_data() else { return };
            let Ok(text) = data.get_data("text/plain") else { return };
            if let Some((zoom, lat, lng)) = parse_orm_link(&text) {
                ev.prevent_default();
                map_fly_to(lng, lat, zoom);
            }
        });
        let window = web_sys::window().expect("window");
        let _ = window.add_event_listener_with_callback("paste", closure.as_ref().unchecked_ref());
        closure.forget();
    });

    create_effect(move |_| {
        let Some(div) = map_ref.get() else { return };
        let element: &web_sys::HtmlElement = &div;
        map_init(element);

        let on_load = Closure::new(move || {
            // Defer ORM style load slightly — MapLibre needs to complete its
            // first render cycle before raster tile sources trigger fetching.
            // Resolve the tile server's actual bound port first; every ORM tile
            // URL is built from it.
            let cb = Closure::once(move || {
                spawn_local(async move {
                    match crate::tauri::get_orm_port().await {
                        Ok(port) => {
                            map_set_orm_port(port);
                            map_set_orm_style(ORM_DEFAULT_STYLE);
                        }
                        // A disabled server already reported its cause, and the
                        // layer switcher shows it; report only an unexpected failure.
                        Err(err) if crate::tauri::orm_disabled_reason().await.is_none() => {
                            crate::tauri::report_error("ORM tile server bootstrap", &err);
                        }
                        Err(_) => {}
                    }
                });
            });
            if let Some(win) = web_sys::window() {
                let _ = win.set_timeout_with_callback_and_timeout_and_arguments_0(
                    cb.as_ref().unchecked_ref(), 500,
                );
            }
            cb.forget();
        });
        map_on_load(&on_load);
        on_load.forget();
    });

    view! {
        <div id="map-wrapper">
            <div node_ref=map_ref id="map-canvas"></div>
        </div>
    }
}
