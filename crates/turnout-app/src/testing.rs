//! Shared setup for the GPUI tests.

use std::rc::Rc;

use gpui_kit::TestAppContext;

use crate::backend::{self, fake::FakeBackend};
use crate::{lifecycle, menu, theme, window};

/// Initializes the app as `main` does, with a fake backend and no tray icon.
pub fn init_app(cx: &mut TestAppContext) -> Rc<FakeBackend> {
    let fake = FakeBackend::new();
    let installed = Rc::clone(&fake);
    cx.update(|cx| {
        gpui_kit::init(cx);
        theme::init(cx);
        backend::install_backend(installed, cx);
        lifecycle::init(None, cx);
        window::init(cx);
        menu::init(cx);
    });
    fake
}
