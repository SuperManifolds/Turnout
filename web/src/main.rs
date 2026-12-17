use leptos::{wasm_bindgen, component, view, mount_to_body, IntoView, create_signal, SignalSet, SignalGet, Show, spawn_local};
use wasm_bindgen::prelude::*;
use wasm_bindgen::JsCast;

mod components;
pub mod tauri;
mod utils;

#[wasm_bindgen]
extern "C" {
    fn map_set_theme(theme: &str);
    fn map_on_load(callback: &js_sys::Function);
    #[wasm_bindgen(js_name = __turnout_report_panic)]
    fn report_panic(msg: &str);
}

/// Installs a panic hook that keeps the standard console output and additionally
/// forwards the panic (message plus `file:line` location) to Sentry. The Sentry
/// forwarding is a no-op when the plugin global is absent.
fn install_panic_hook() {
    std::panic::set_hook(Box::new(|info| {
        console_error_panic_hook::hook(info);
        report_panic(&info.to_string());
    }));
}

fn setup_theme_handling() {
    let on_load = Closure::once(move || {
        spawn_local(async {
            let settings = components::app_settings::load_settings().await;
            map_set_theme(&settings.map_theme);
        });
    });
    map_on_load(on_load.as_ref().unchecked_ref());
    on_load.forget();

    spawn_local(async {
        let window = web_sys::window().expect("window");
        let Ok(tauri) = js_sys::Reflect::get(&window, &"__TAURI__".into()) else { return };
        let Ok(event_mod) = js_sys::Reflect::get(&tauri, &"event".into()) else { return };
        let Ok(listen_fn) = js_sys::Reflect::get(&event_mod, &"listen".into()) else { return };
        let Ok(listen_fn) = listen_fn.dyn_into::<js_sys::Function>() else { return };

        let callback = Closure::wrap(Box::new(move |event: JsValue| {
            let Ok(payload) = js_sys::Reflect::get(&event, &"payload".into()) else { return };
            let Ok(theme) = js_sys::Reflect::get(&payload, &"map_theme".into()) else { return };
            if let Some(theme_str) = theme.as_string() {
                map_set_theme(&theme_str);
            }
        }) as Box<dyn Fn(JsValue)>);

        let _ = listen_fn.call2(&event_mod, &"settings-changed".into(), callback.as_ref().unchecked_ref());
        callback.forget();
    });
}

fn main() {
    install_panic_hook();
    mount_to_body(App);
}

#[component]
fn App() -> impl IntoView {
    let is_settings = components::app_settings::is_settings_window();

    if !is_settings {
        setup_theme_handling();
    }

    let (overlay_open, set_overlay_open) = create_signal(false);
    // Shared ORM overlay state: the switcher owns the active mode, the overlay
    // drawer owns visibility, and each reads the other's signal.
    let (orm_tracks, set_orm_tracks) = create_signal("usage".to_string());
    let (orm_visible, set_orm_visible) = create_signal(true);

    // First-launch guided tour: auto-opens until completed, and re-openable from
    // the settings window via the `start-tutorial` event.
    let (tour_active, set_tour_active) = create_signal(false);
    let (tour_replay, set_tour_replay) = create_signal(false);
    if !is_settings {
        spawn_local(async move {
            if !components::app_settings::load_settings().await.tutorial_completed {
                set_tour_active.set(true);
            }
        });
        tauri::listen_to_events(&["start-tutorial"], move |_| {
            set_tour_replay.set(true);
            set_tour_active.set(true);
        });
    }

    view! {
        <Show when=move || is_settings>
            <components::AppSettings />
        </Show>
        <Show when=move || !is_settings>
            <main>
                <section id="map-container">
                    <components::Map />
                    <components::Search />
                    <components::LayerSwitcher set_orm_tracks=set_orm_tracks />
                    <button id="overlay-toggle" on:click=move |_| set_overlay_open.set(!overlay_open.get()) title="Overlays">
                        <i class="fa-solid fa-layer-group"></i>
                    </button>
                    <components::OverlayDrawer
                        open=overlay_open
                        set_open=set_overlay_open
                        orm_tracks=orm_tracks
                        orm_visible=orm_visible
                        set_orm_visible=set_orm_visible
                    />
                    <Show when=move || tour_active.get()>
                        <components::Tutorial
                            set_active=set_tour_active
                            replay=tour_replay
                            set_overlay_open=set_overlay_open
                        />
                    </Show>
                </section>
            </main>
        </Show>
    }
}
