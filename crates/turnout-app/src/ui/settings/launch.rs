//! The Steam launch options that start Turnout whenever NIMBY Rails starts.
//! Shown on the "Start with NIMBY Rails" settings page and in Get started.

use gpui_kit::component::button::Button;
use gpui_kit::component::{ActiveTheme, IconName, h_flex, v_flex};
use gpui_kit::{
    ClipboardItem, Context, FontWeight, InteractiveElement, IntoElement, ParentElement, Render,
    SharedString, Styled, TestSupportExt, Window, div, px,
};

use super::layout;
use super::model::{LaunchOs, LaunchSetup};

const STEPS_TITLE: &str = "Set it up in Steam";
const STEP_PROPERTIES: &str =
    "1. In your Steam library, right-click NIMBY Rails and choose Properties.";
const STEP_PASTE: &str = "2. Under General, paste this into Launch Options:";
const AFTER_PASTE: &str =
    "Steam then opens Turnout every time you press Play, so NIMBY Rails always has its maps.";
const MOVED_NOTE: &str =
    "If you move Turnout to another folder, copy this again and replace it in Steam.";
const NIMBY_FOUND: &str = "NIMBY Rails is installed in Steam on this computer.";
const NIMBY_NOT_FOUND: &str = "Turnout couldn't find NIMBY Rails in your Steam libraries. The launch options still work if it's installed somewhere Turnout didn't look.";
const MAC_NOTE: &str = "Steam can't open Turnout for you on a Mac. Open Turnout before you start NIMBY Rails, and keep it running while you play.";
const UNKNOWN_PATH: &str = "Turnout couldn't work out where it's installed, so it can't make launch options. Open Turnout before you start NIMBY Rails instead.";
const COPY_LABEL: &str = "Copy";
const COPIED: &str = "Copied";

const CARD_GAP: f32 = 8.0;
const CARD_MAX_WIDTH: f32 = 600.0;
const OPTIONS_PADDING: f32 = 8.0;

/// The launch options with a Copy button and the steps around them.
pub struct LaunchOptionsCard {
    setup: Option<LaunchSetup>,
    copied: bool,
}

impl LaunchOptionsCard {
    #[must_use]
    pub fn load(setup: super::BoxFuture<LaunchSetup>, cx: &mut Context<Self>) -> Self {
        cx.spawn(async move |this, cx| {
            let setup = setup.await;
            let _ = this.update(cx, |card, cx| card.set_setup(setup, cx));
        })
        .detach();
        Self {
            setup: None,
            copied: false,
        }
    }

    /// Replaces what the card shows, such as after Turnout re-reads its path.
    pub fn set_setup(&mut self, setup: LaunchSetup, cx: &mut Context<Self>) {
        self.setup = Some(setup);
        self.copied = false;
        cx.notify();
    }

    fn copy(&mut self, cx: &mut Context<Self>) {
        let Some(options) = self
            .setup
            .as_ref()
            .and_then(|setup| setup.launch_options.clone())
        else {
            return;
        };
        cx.write_to_clipboard(ClipboardItem::new_string(options));
        self.copied = true;
        cx.notify();
    }

    fn render_options(&self, options: &str, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        v_flex()
            .w_full()
            .gap(px(CARD_GAP))
            .child(
                div()
                    .text_sm()
                    .font_weight(FontWeight::MEDIUM)
                    .child(STEPS_TITLE),
            )
            .child(div().text_sm().child(STEP_PROPERTIES))
            .child(div().text_sm().child(STEP_PASTE))
            .child(
                h_flex()
                    .w_full()
                    .gap(px(CARD_GAP))
                    .child(
                        div()
                            .id("launch-options")
                            .flex_1()
                            .min_w_0()
                            .p(px(OPTIONS_PADDING))
                            .rounded_md()
                            .border_1()
                            .border_color(theme.border)
                            .bg(theme.secondary)
                            .font_family(theme.mono_font_family.clone())
                            .text_xs()
                            .child(SharedString::from(options.to_owned()))
                            .test_support(),
                    )
                    .child(
                        Button::new("copy-launch-options")
                            .icon(IconName::Copy)
                            .label(COPY_LABEL)
                            .outline()
                            .on_click(cx.listener(|this, _, _, cx| this.copy(cx))),
                    ),
            )
            .children(
                self.copied
                    .then(|| layout::confirmation("launch-options-copied", COPIED, cx)),
            )
            .child(div().text_sm().child(AFTER_PASTE))
            .child(layout::muted(MOVED_NOTE, cx))
    }
}

impl Render for LaunchOptionsCard {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let card = v_flex()
            .id("launch-options-card")
            .w_full()
            .max_w(px(CARD_MAX_WIDTH))
            .gap(px(CARD_GAP));
        let Some(setup) = &self.setup else {
            return card.child(div().text_sm().child("Checking Steam…"));
        };
        if setup.os == LaunchOs::MacOs {
            return card.child(div().text_sm().child(MAC_NOTE));
        }
        let Some(options) = setup.launch_options.clone() else {
            return card.child(div().text_sm().child(UNKNOWN_PATH));
        };
        let found = if setup.nimby_detected {
            layout::status("nimby-detected", NIMBY_FOUND, cx).into_any_element()
        } else {
            layout::status("nimby-not-detected", NIMBY_NOT_FOUND, cx).into_any_element()
        };
        card.child(found).child(self.render_options(&options, cx))
    }
}
