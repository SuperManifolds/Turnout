//! Editing the source and layer shown in the Map sources inspector.

use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::{WindowExt as _, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::{App, Context, Entity, Window, px};

use super::super::add_dialog::pick_map_file;
use super::super::backend::NewLayer;
use super::{SourcesPanel, copy, id, layer_of, style};
use crate::ui::style::ButtonRole;

const LIST_HEIGHT: f32 = 320.;

pub(super) fn rename_dialog(
    panel: &Entity<SourcesPanel>,
    source: u32,
    layer: Option<u32>,
    window: &mut Window,
    cx: &mut App,
) {
    let title = if layer.is_some() {
        copy::RENAME_LAYER
    } else {
        copy::RENAME_SOURCE
    };
    let snapshot = &panel.read(cx).snapshot;
    let name = match layer {
        Some(lid) => layer_of(snapshot, source, lid).map(|l| l.name.clone()),
        None => snapshot.source(source).map(|s| s.name.clone()),
    };
    let Some(name) = name else { return };
    let input = cx.new(|cx| InputState::new(window, cx).default_value(name));
    let panel = panel.downgrade();
    window.open_alert_dialog(cx, move |dialog, _, cx| {
        let panel = panel.clone();
        let input = input.clone();
        dialog
            .title(title)
            .show_cancel(true)
            .ok_text(copy::RENAME)
            .child(Input::new(&input).id("rename-input").aria_label(title))
            .when(input.read(cx).value().trim().is_empty(), |dialog| {
                dialog.child(crate::ui::settings::layout::problem(
                    "rename-required",
                    "Enter a name.",
                    cx,
                ))
            })
            .on_ok(move |_, _, cx| {
                let name = input.read(cx).value().trim().to_owned();
                if name.is_empty() {
                    return false;
                }
                let _ = panel.update(cx, |panel, cx| {
                    panel.change(cx, |backend| match layer {
                        Some(lid) => backend.rename_layer(source, lid, name),
                        None => backend.rename_source(source, name),
                    });
                });
                true
            })
    });
}

pub(super) fn move_dialog(
    panel: &Entity<SourcesPanel>,
    source: u32,
    layer: u32,
    window: &mut Window,
    cx: &mut App,
) {
    let panel = panel.clone();
    window.open_dialog(cx, move |dialog, _, cx| {
        let targets = panel
            .read(cx)
            .snapshot
            .sources
            .iter()
            .filter(|s| s.id != source)
            .map(|s| {
                let dest = s.id;
                let panel = panel.clone();
                style::button(
                    id("move-to", dest),
                    ButtonRole::Secondary,
                    s.name.clone(),
                    cx,
                )
                .accessibility_label(s.name.clone())
                .tooltip(s.tilejson_url.clone())
                .on_click(move |_, window, cx| {
                    window.close_dialog(cx);
                    panel.update(cx, |panel, cx| {
                        panel.transfer(source, layer, dest, window, cx);
                    });
                })
            });
        dialog.title(copy::MOVE_TITLE).child(
            v_flex()
                .id("move-targets")
                .gap(px(style::SPACE_SM))
                .max_h(px(LIST_HEIGHT))
                .overflow_y_scroll()
                .children(targets),
        )
    });
}

impl SourcesPanel {
    fn transfer(
        &mut self,
        source: u32,
        layer: u32,
        dest: u32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let reply = self.backend.transfer_layer(source, layer, dest);
        cx.spawn_in(window, async move |this, cx| {
            let result = reply.await;
            let _ = this.update_in(cx, |panel, window, cx| {
                let selected = panel.selected == Some((source, layer));
                panel.refresh(cx);
                match result {
                    Ok(snapshot) => {
                        if selected
                            && let Some(moved) = snapshot.source(dest).and_then(|s| s.layers.last())
                        {
                            panel.select_layer(dest, moved.id, window, cx);
                        }
                    }
                    Err(error) => panel.show_error(error, cx),
                }
            });
        })
        .detach();
    }

    pub(super) fn locate(&self, source: u32, layer: u32, cx: &mut Context<Self>) {
        let picked = pick_map_file(copy::LOCATE, cx);
        let backend = self.backend.clone();
        cx.spawn(async move |this, cx| {
            let result = match picked.await {
                Ok(Some(NewLayer::File { path })) => backend.relink_file(source, layer, path).await,
                Ok(_) => return,
                Err(error) => Err(error),
            };
            let _ = this.update(cx, |panel, cx| match result {
                Ok(_) => {
                    panel.locate_error = None;
                    panel.apply(backend.snapshot(), cx);
                }
                Err(error) if panel.selected == Some((source, layer)) => {
                    panel.locate_error = Some(error);
                    cx.notify();
                }
                Err(error) => panel.show_error(error, cx),
            });
        })
        .detach();
    }
}
