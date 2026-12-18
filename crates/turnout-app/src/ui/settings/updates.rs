//! The updater and the offline example supply the same controls with different actions.

#[cfg(feature = "test-support")]
use gpui_kit::IntoElement;
use gpui_kit::component::h_flex;
use gpui_kit::component::switch::Switch;
use gpui_kit::{App, ClickEvent, Div, ParentElement, Styled, Window, px};

use super::layout;
use crate::ui::style::{self, ButtonRole};

pub const TOGGLE_ID: &str = "check-for-updates";
pub const CHECK_NOW_ID: &str = "check-for-updates-now";
const TOGGLE_LABEL: &str = "Check for updates";

pub fn controls(
    version: &str,
    enabled: bool,
    checking: bool,
    toggle: impl Fn(bool, &mut App) + 'static,
    check: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    cx: &App,
) -> Div {
    let switch = Switch::new(TOGGLE_ID)
        .accessibility_label(TOGGLE_LABEL)
        .checked(enabled)
        .on_click(move |on, _, cx| toggle(*on, cx));
    let check = style::button(CHECK_NOW_ID, ButtonRole::Secondary, "Check now", cx)
        .loading(checking)
        .on_click(check);
    layout::row(
        TOGGLE_LABEL,
        format!("This is Turnout {version}."),
        h_flex().gap(px(style::SPACE_LG)).child(check).child(switch),
        cx,
    )
}

#[cfg(feature = "test-support")]
pub struct ExampleUpdates {
    pub enabled: bool,
    pub checked: bool,
}

#[cfg(feature = "test-support")]
impl gpui_kit::Render for ExampleUpdates {
    fn render(&mut self, _: &mut Window, cx: &mut gpui_kit::Context<Self>) -> impl IntoElement {
        let example = cx.entity();
        gpui_kit::component::v_flex()
            .child(controls(
                env!("CARGO_PKG_VERSION"),
                self.enabled,
                false,
                move |on, cx| {
                    example.update(cx, |example, cx| {
                        example.enabled = on;
                        cx.notify();
                    });
                },
                cx.listener(|this, _, _, cx| {
                    this.checked = true;
                    cx.notify();
                }),
                cx,
            ))
            .children(self.checked.then(|| {
                layout::confirmation("up-to-date", "You're running the latest version.", cx)
            }))
    }
}
