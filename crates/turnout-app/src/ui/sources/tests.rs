//! UI tests for the map sources panel, driven by element id through gpui-kit's
//! test layer against [`FakeSources`].

use std::path::PathBuf;
use std::rc::Rc;
use std::time::Duration;

use gpui_kit::base::Root;
use gpui_kit::test::{TestAppContextExt as _, TestWindowExt as _};
use gpui_kit::{AppContext as _, Entity, TestAppContext, WindowHandle, px, size};

use super::backend::{
    AppleAvailability, CartoMetroCity, HeldEntry, LayerInfo, LayerKind, LayerProblem, NewLayer,
    NimbyActivity, NoSources, SourceInfo, SourcesBackend, SourcesSnapshot,
};
use super::fake::{Call, FakeSources};
use super::panel::SourcesPanel;

const WINDOW: (f32, f32) = (640., 1100.);
const WAIT: Duration = Duration::from_secs(2);
/// The demo layers with a problem, one per `LayerProblem` variant.
const DEMO_PROBLEMS: [(u32, u32); 7] = [(1, 1), (1, 3), (2, 0), (2, 1), (2, 2), (3, 1), (3, 2)];
const CARTOMETRO_PARIS: &str = "http://127.0.0.1:17972/paris/{z}/{x}/{y}.png";

fn layer(id: u32, name: &str, kind: LayerKind, problem: Option<LayerProblem>) -> LayerInfo {
    LayerInfo {
        id,
        name: name.into(),
        kind,
        visible: true,
        opacity: 1.0,
        bbox: [10.6, 59.8, 10.9, 60.0],
        city_view: None,
        problem,
    }
}

fn source(id: u32, name: &str, layers: Vec<LayerInfo>) -> SourceInfo {
    SourceInfo {
        id,
        name: name.into(),
        tilejson_url: format!("http://127.0.0.1:{}/tilejson.json", 17853 + id),
        nimby: NimbyActivity::NotSeen,
        layers,
        held_layers: Vec::new(),
    }
}

/// Two sources, so a wrong target shows up as an add to the other one.
fn two_sources() -> SourcesSnapshot {
    SourcesSnapshot {
        sources: vec![
            source(
                1,
                "Tracing maps",
                vec![layer(0, "1920s survey", LayerKind::Kmz, None)],
            ),
            source(2, "Aerial photos", Vec::new()),
        ],
        held_sources: Vec::new(),
        save_error: None,
        apple: AppleAvailability::default(),
    }
}

fn open(
    cx: &mut TestAppContext,
    fake: FakeSources,
) -> (WindowHandle<Root>, Entity<SourcesPanel>, Rc<FakeSources>) {
    let fake = Rc::new(fake);
    let (window, panel) = open_over(cx, fake.clone());
    (window, panel, fake)
}

fn open_over(
    cx: &mut TestAppContext,
    backend: Rc<dyn SourcesBackend>,
) -> (WindowHandle<Root>, Entity<SourcesPanel>) {
    cx.update(|cx| {
        gpui_kit::init(cx);
        cx.set_reduce_motion(true);
    });
    let mut panel = None;
    let window = cx.open_window(size(px(WINDOW.0), px(WINDOW.1)), |window, cx| {
        let view = cx.new(|cx| SourcesPanel::new(backend, cx));
        panel = Some(view.clone());
        Root::new(view, window, cx)
    });
    (window, panel.expect("the window ran its builder"))
}

async fn wait_for_dialog(cx: &mut TestAppContext, window: WindowHandle<Root>) {
    cx.wait_for(window.into(), WAIT, |window, _| {
        window.try_find("dialog").is_some()
    })
    .await;
}

fn adds(fake: &FakeSources) -> Vec<(u32, NewLayer)> {
    fake.calls()
        .into_iter()
        .filter_map(|call| match call {
            Call::AddLayer(source, layer) => Some((source, layer)),
            _ => None,
        })
        .collect()
}

#[gpui_kit::test]
fn copied_feedback_expires_after_the_last_copy(cx: &mut TestAppContext) {
    let (window, _, _) = open(cx, FakeSources::new(two_sources()));
    let check = |cx: &mut TestAppContext, expected: &str| {
        cx.update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            assert_eq!(window.find("copy-link-1").label(), Some(expected));
        })
        .expect("open window");
    };
    for _ in 0..2 {
        cx.update_window(window.into(), |_, window, cx| {
            window.click("copy-link-1", cx);
        })
        .expect("open window");
        cx.run_until_parked();
        cx.executor().advance_clock(Duration::from_secs(1));
        cx.run_until_parked();
        check(cx, super::copy::COPIED);
    }
    cx.executor().advance_clock(Duration::from_secs(1));
    cx.run_until_parked();
    check(cx, super::copy::COPY_LINK);
}

#[gpui_kit::test]
async fn add_footer_fits_an_840_point_window(cx: &mut TestAppContext) {
    let height = px(840.);
    cx.update(|cx| {
        gpui_kit::init(cx);
        cx.set_reduce_motion(true);
    });
    let window = cx.open_window(size(px(WINDOW.0), height), |window, cx| {
        let backend = Rc::new(FakeSources::new(two_sources()));
        Root::new(cx.new(|cx| SourcesPanel::new(backend, cx)), window, cx)
    });
    cx.update_window(window.into(), |_, window, cx| window.click("add-map-1", cx))
        .expect("open window");
    wait_for_dialog(cx, window).await;
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        assert!(window.find("add-footer").bounds().bottom() <= height);
    })
    .expect("open window");
}

#[gpui_kit::test]
async fn invalid_xyz_shows_the_full_error(cx: &mut TestAppContext) {
    let (window, _, _) = open(cx, FakeSources::new(two_sources()));
    cx.update_window(window.into(), |_, window, cx| window.click("add-map-1", cx))
        .expect("open window");
    wait_for_dialog(cx, window).await;
    cx.update_window(window.into(), |_, window, cx| {
        window.click("choice-xyz", cx);
        window.click("link-input", cx);
        window.input("https://basemaps.cartocdn.com/light_all", cx);
        window.click("link-submit", cx);
        window.render_frame(cx);
        assert!(window.find("add-error").bounds().size.height > px(30.));
        assert_eq!(
            window.find("link-input").label(),
            Some(super::copy::CHOICE_XYZ)
        );
    })
    .expect("open window");
}

#[gpui_kit::test]
async fn an_empty_city_search_explains_the_empty_list(cx: &mut TestAppContext) {
    let fake = FakeSources::new(two_sources()).with_cities(vec![CartoMetroCity {
        name: "Paris".into(),
        tile_url: CARTOMETRO_PARIS.into(),
    }]);
    let (window, _, _) = open(cx, fake);
    cx.update_window(window.into(), |_, window, cx| window.click("add-map-1", cx))
        .expect("open window");
    wait_for_dialog(cx, window).await;
    cx.update_window(window.into(), |_, window, cx| {
        window.click("choice-cartometro", cx);
    })
    .expect("open window");
    cx.run_until_parked();
    cx.update_window(window.into(), |_, window, cx| {
        window.click("city-filter", cx);
        window.input("Oslo", cx);
        window.render_frame(cx);
        assert!(window.try_find("city-0").is_none());
        assert!(window.try_find("no-cities").is_some());
        assert_eq!(
            window.find("city-filter").label(),
            Some(super::copy::FILTER_CITIES)
        );
    })
    .expect("open window");
}

#[gpui_kit::test]
async fn add_a_map_targets_its_own_card(cx: &mut TestAppContext) {
    let fake = FakeSources::new(two_sources()).with_cities(vec![CartoMetroCity {
        name: "Paris".into(),
        tile_url: CARTOMETRO_PARIS.into(),
    }]);
    let (window, panel, fake) = open(cx, fake);

    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click("add-map-2", cx);
    })
    .expect("the window is open");
    wait_for_dialog(cx, window).await;
    cx.update_window(window.into(), |_, window, cx| {
        window.within("dialog").click("choice-cartometro", cx);
    })
    .expect("the window is open");
    cx.wait_for(window.into(), WAIT, |window, _| {
        window.try_find("city-0").is_some()
    })
    .await;
    cx.update_window(window.into(), |_, window, cx| {
        window.within("dialog").click("city-0", cx);
    })
    .expect("the window is open");
    cx.run_until_parked();

    assert_eq!(
        adds(&fake),
        vec![(
            2,
            NewLayer::Xyz {
                url_template: CARTOMETRO_PARIS.into(),
                name: "CartoMetro Paris".into(),
            }
        )]
    );
    cx.update(|cx| {
        let snapshot = &panel.read(cx).snapshot;
        assert_eq!(snapshot.source(2).map(|s| s.layers.len()), Some(1));
        assert_eq!(snapshot.source(1).map(|s| s.layers.len()), Some(1));
    });
    cx.update_window(window.into(), |_, window, _| {
        assert!(
            window.try_find("dialog").is_none(),
            "the dialog closes after adding"
        );
    })
    .expect("the window is open");
}

#[gpui_kit::test]
async fn a_picked_file_is_validated_and_added_to_its_card(cx: &mut TestAppContext) {
    let dir = std::env::temp_dir().join(format!("turnout-sources-ui-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("temp dir");
    let kmz = dir.join("survey.kmz");
    std::fs::write(&kmz, b"PK").expect("write kmz");
    let pdf = dir.join("plan.pdf");
    std::fs::write(&pdf, b"%PDF").expect("write pdf");
    let (window, _, fake) = open(cx, FakeSources::new(two_sources()));

    for picked in [pdf.clone(), kmz.clone()] {
        cx.update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            if window.try_find("dialog").is_none() {
                window.click("add-map-1", cx);
            }
        })
        .expect("the window is open");
        wait_for_dialog(cx, window).await;
        cx.update_window(window.into(), |_, window, cx| {
            window.within("dialog").click("choice-file", cx);
        })
        .expect("the window is open");
        cx.run_until_parked();
        assert!(cx.did_prompt_for_paths(), "the file picker opened");
        cx.simulate_path_prompt_response(|_| Some(vec![picked.clone()]));
        cx.run_until_parked();
        if picked == pdf {
            cx.update_window(window.into(), |_, window, cx| {
                window.render_frame(cx);
                let error = window.find("add-error").label().map(str::to_owned);
                assert!(
                    error.is_some_and(|e| e.contains("plan.pdf")),
                    "the dialog says why"
                );
            })
            .expect("the window is open");
        }
    }

    assert_eq!(adds(&fake), vec![(1, NewLayer::File { path: kmz })]);
    std::fs::remove_dir_all(&dir).expect("clean up");
}

#[gpui_kit::test]
async fn delete_asks_first(cx: &mut TestAppContext) {
    let (window, panel, fake) = open(cx, FakeSources::new(two_sources()));
    let deletes = |fake: &FakeSources| {
        fake.calls()
            .into_iter()
            .filter(|c| matches!(c, Call::DeleteSource(_)))
            .count()
    };

    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click("source-more-1", cx);
        window.within("popup-menu").click(4_usize, cx);
    })
    .expect("the window is open");
    wait_for_dialog(cx, window).await;
    assert_eq!(deletes(&fake), 0, "nothing is deleted before the answer");
    cx.update_window(window.into(), |_, window, cx| {
        window.within("dialog").click("cancel", cx);
    })
    .expect("the window is open");
    cx.wait_for(window.into(), WAIT, |window, _| {
        window.try_find("dialog").is_none()
    })
    .await;
    assert_eq!(deletes(&fake), 0, "cancel keeps the source");

    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click("source-more-1", cx);
        window.within("popup-menu").click(4_usize, cx);
    })
    .expect("the window is open");
    wait_for_dialog(cx, window).await;
    cx.update_window(window.into(), |_, window, cx| {
        window.within("dialog").click("ok", cx);
    })
    .expect("the window is open");
    cx.run_until_parked();

    assert_eq!(fake.calls().last(), Some(&Call::DeleteSource(1)));
    cx.update(|cx| assert!(panel.read(cx).snapshot.source(1).is_none()));
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("source-1").is_none());
        assert!(window.try_find("source-2").is_some());
    })
    .expect("the window is open");
}

#[gpui_kit::test]
fn a_broken_layer_shows_its_reason(cx: &mut TestAppContext) {
    let mut snapshot = two_sources();
    snapshot.sources[0].layers = vec![
        layer(
            0,
            "1920s survey",
            LayerKind::Kmz,
            Some(LayerProblem::FileMissing(PathBuf::from("/maps/survey.kmz"))),
        ),
        layer(
            1,
            "County tiles",
            LayerKind::Xyz,
            Some(LayerProblem::Network {
                host: "tiles.example.com".into(),
            }),
        ),
    ];
    let (window, _, fake) = open(cx, FakeSources::new(snapshot));

    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(
            window.find("layer-problem-text-1-0").label(),
            Some("File not found: survey.kmz")
        );
        assert_eq!(
            window.find("layer-problem-text-1-1").label(),
            Some("Can't reach tiles.example.com.")
        );
        assert!(
            window.try_find("problem-remove-1-0").is_none(),
            "the row keeps its height: the fix is in the inspector"
        );
    })
    .expect("the window is open");

    assert_eq!(fake.calls(), Vec::new());
}

#[gpui_kit::test]
fn an_unreadable_store_entry_shows_and_is_kept(cx: &mut TestAppContext) {
    let mut snapshot = two_sources();
    let held_layer = HeldEntry {
        summary: "Layer kind \"vectorTiles\" is from a newer Turnout".into(),
    };
    let held_source = HeldEntry {
        summary: "Map source \"Old plans\" could not be read".into(),
    };
    snapshot.sources[0].held_layers = vec![held_layer.clone()];
    snapshot.held_sources = vec![held_source.clone()];
    let (window, panel, fake) = open(cx, FakeSources::new(snapshot));

    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(
            window.find("held-layers-1-message").label(),
            Some("1 map couldn't be loaded. Turnout kept it so nothing is lost.")
        );
        assert!(window.find("held-sources-message").visible());
        // Other changes leave the kept entries alone.
        window.click("layer-visible-1-0", cx);
        window.click("held-sources-details", cx);
    })
    .expect("the window is open");
    cx.run_until_parked();

    assert_eq!(fake.calls(), vec![Call::SetLayerVisible(1, 0, false)]);
    cx.update(|cx| {
        let snapshot = &panel.read(cx).snapshot;
        assert_eq!(snapshot.sources[0].held_layers, vec![held_layer]);
        assert_eq!(snapshot.held_sources, vec![held_source]);
    });
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        assert!(window.find("held-layers-1-message").visible());
    })
    .expect("the window is open");
}

#[gpui_kit::test]
fn the_sidebar_section_shows_the_installed_panel(cx: &mut TestAppContext) {
    cx.update(|cx| {
        gpui_kit::init(cx);
        super::install(Rc::new(FakeSources::new(two_sources())), cx);
    });
    let window = cx.open_window(size(px(WINDOW.0), px(WINDOW.1)), |window, cx| {
        let view = cx.new(|_| Sidebar);
        Root::new(view, window, cx)
    });
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        assert!(window.find("source-1").visible());
        assert!(window.find("add-map-2").visible());
    })
    .expect("the window is open");
}

/// The main window's sidebar slot, as `window::main` fills it.
struct Sidebar;

impl gpui_kit::Render for Sidebar {
    fn render(
        &mut self,
        _: &mut gpui_kit::Window,
        _: &mut gpui_kit::Context<Self>,
    ) -> impl gpui_kit::IntoElement {
        super::SourcesSection
    }
}

#[gpui_kit::test]
fn the_demo_shows_every_problem_in_words(cx: &mut TestAppContext) {
    let (window, _, _) = open(cx, super::fake::demo());
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        for (source, layer) in DEMO_PROBLEMS {
            let element =
                gpui_kit::SharedString::from(format!("layer-problem-text-{source}-{layer}"));
            let text = window.find(element.clone());
            assert!(text.label().is_some_and(|l| !l.is_empty()), "{element}");
        }
    })
    .expect("the window is open");
}

#[gpui_kit::test]
fn without_servers_changes_fail_with_a_reason(cx: &mut TestAppContext) {
    let (window, panel) = open_over(cx, Rc::new(NoSources));
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click("add-first-map", cx);
    })
    .expect("the window is open");
    cx.run_until_parked();
    cx.update(|cx| assert_eq!(panel.read(cx).snapshot.sources, Vec::new()));
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        assert!(window.find("sources-error").visible());
    })
    .expect("the window is open");
}

#[gpui_kit::test]
async fn a_pending_add_blocks_resubmission_and_back(cx: &mut TestAppContext) {
    let mut fake = FakeSources::new(two_sources()).with_cities(vec![CartoMetroCity {
        name: "Paris".into(),
        tile_url: CARTOMETRO_PARIS.into(),
    }]);
    fake.delay_add = true;
    let (window, _, fake) = open(cx, fake);
    let click = |cx: &mut TestAppContext, id: &'static str| {
        cx.update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            window.click(id, cx);
        })
        .expect("the window is open");
        cx.run_until_parked();
    };
    click(cx, "add-map-2");
    wait_for_dialog(cx, window).await;
    click(cx, "choice-cartometro");
    click(cx, "city-0");
    click(cx, "city-0");
    assert_eq!(adds(&fake).len(), 1);
    click(cx, "add-back");
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("city-0").is_some());
    })
    .expect("the window is open");
}

#[gpui_kit::test]
async fn delete_warns_about_unreadable_maps(cx: &mut TestAppContext) {
    let mut snapshot = two_sources();
    snapshot.sources[1].held_layers.push(HeldEntry {
        summary: "Unrecognized saved map".into(),
    });
    let (window, _, _) = open(cx, FakeSources::new(snapshot));
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click("source-more-2", cx);
        window.within("popup-menu").click(4_usize, cx);
    })
    .expect("open");
    wait_for_dialog(cx, window).await;
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("delete-held-warning").is_some());
    })
    .expect("open");
}

#[gpui_kit::test]
async fn wms_back_keeps_the_link_and_filter_selects_the_requested_layer(cx: &mut TestAppContext) {
    use super::backend::ServiceMap;

    let fake = FakeSources::new(two_sources()).with_service_maps(vec![
        ServiceMap {
            id: "roads".into(),
            title: "Roads".into(),
        },
        ServiceMap {
            id: "rail".into(),
            title: "Stations".into(),
        },
    ]);
    let (window, _, fake) = open(cx, fake);
    let click = |cx: &mut TestAppContext, id: &'static str, text: Option<&str>| {
        cx.update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            window.click(id, cx);
            if let Some(text) = text {
                window.input(text, cx);
            }
        })
        .expect("open dialog");
        cx.run_until_parked();
    };
    click(cx, "add-map-2", None);
    wait_for_dialog(cx, window).await;
    click(cx, "choice-wms", None);
    click(cx, "link-input", Some("https://wms.geonorge.no"));
    click(cx, "link-submit", None);
    click(cx, "add-back", None);
    click(cx, "link-submit", None);
    click(cx, "map-filter", Some("sta"));
    click(cx, "service-map-0", None);
    assert_eq!(
        adds(&fake),
        vec![(
            2,
            NewLayer::Wms {
                url: "https://wms.geonorge.no".into(),
                layer_name: "rail".into(),
                name: "Stations".into(),
            }
        )]
    );
}

#[gpui_kit::test]
fn busy_source_keeps_edit_controls_without_a_copy_link(cx: &mut TestAppContext) {
    let mut snapshot = two_sources();
    snapshot.sources[0].nimby = NimbyActivity::WaitingForPort(17853);
    let (window, _, _) = open(cx, FakeSources::new(snapshot));
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        assert!(window.find("source-waiting-1").visible());
        assert!(window.find("add-map-1").visible());
        assert!(window.try_find("copy-link-1").is_none());
        assert!(window.find("copy-link-2").visible());
    })
    .expect("source cards");
}
