//! The settings window's list of pages: a search field, a fixed icon column,
//! left-aligned names, and a light accent fill on the page on show. The app's settings
//! window and the settings example both draw it.

use std::rc::Rc;

use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::{ActiveTheme, Icon, Selectable, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    App, FontWeight, InteractiveElement, IntoElement, ParentElement, Styled, Window, div, px,
};

use super::SettingsCategory;
use crate::ui::style;

/// The navigation column's width.
pub const NAVIGATION_WIDTH: f32 = 220.0;
/// Element id of each page's entry, with its index in [`SettingsCategory::ALL`].
pub const CATEGORY_ID: &str = "settings-category";
/// Element id of the search field.
pub const SEARCH_ID: &str = "settings-search";
/// The search field's hint.
pub const SEARCH_PLACEHOLDER: &str = "Search settings";

/// The list of pages under `search` (the window's search field), with
/// `selected` marked. Only the pages `query` finds are listed. `on_select`
/// hears the page picked. The second element replaces the page if no results match.
pub fn navigation<S: IntoElement, F: Fn(SettingsCategory, &mut Window, &mut App) + 'static>(
    selected: SettingsCategory,
    search: S,
    query: &str,
    on_select: F,
    cx: &App,
) -> (impl IntoElement + use<S, F>, Option<gpui_kit::AnyElement>) {
    let on_select = Rc::new(on_select);
    let found: Vec<(usize, SettingsCategory)> = SettingsCategory::ALL
        .into_iter()
        .enumerate()
        .filter(|(_, category)| category.matches(query))
        .collect();
    let nothing = found.is_empty().then(|| {
        use gpui_kit::component::empty::{Empty, EmptyHeader, EmptyTitle};
        Empty::new()
            .header(
                EmptyHeader::new()
                    .title(EmptyTitle::new().child(format!("No settings match “{query}”"))),
            )
            .into_any_element()
    });
    let navigation = v_flex()
        .id("settings-navigation")
        .w(px(NAVIGATION_WIDTH))
        .h_full()
        .flex_shrink_0()
        .p(px(style::SPACE_MD))
        .gap(px(style::SPACE_XS / 2.0))
        .bg(style::panel(cx))
        .border_r_1()
        .border_color(style::hairline(cx))
        .child(div().pb(px(style::SPACE_SM)).child(search))
        .children(found.into_iter().map(|(index, category)| {
            let on_select = Rc::clone(&on_select);
            entry(index, category, category == selected, cx)
                .on_click(move |_, window, cx| on_select(category, window, cx))
        }));
    (navigation, nothing)
}

fn entry(index: usize, category: SettingsCategory, selected: bool, cx: &App) -> Button {
    let theme = cx.theme();
    let colour = if selected {
        theme.foreground
    } else {
        style::muted_text(cx)
    };
    Button::new((CATEGORY_ID, index))
        .ghost()
        .w_full()
        .h(px(style::ROW_HEIGHT + style::SPACE_XS))
        .px(px(style::SPACE_MD))
        .accessibility_label(category.title())
        .selected(selected)
        .when(selected, |button| button.bg(style::selected_fill(cx)))
        .child(
            h_flex()
                .w_full()
                .gap(px(style::SPACE_MD))
                .child(
                    Icon::new(category.icon())
                        .size(px(style::ICON))
                        .text_color(colour),
                )
                .child(
                    div()
                        .text_size(px(style::TEXT_BODY))
                        .text_color(theme.foreground)
                        .when(selected, |label| label.font_weight(FontWeight::MEDIUM))
                        .child(category.title()),
                ),
        )
}
