//! The updater's setting on the facade, and its start.

use std::io;
use std::rc::Rc;

use gpui_kit::{App, AppContext as _};

use super::Facade;
use crate::updater::{self, AutoUpdater, CHECK_FOR_UPDATES_KEY, SettingsStore};

impl SettingsStore for Facade {
    fn bool(&self, key: &str) -> Option<bool> {
        (key == CHECK_FOR_UPDATES_KEY).then(|| self.check_for_updates())
    }

    fn set_bool(&self, key: &str, value: bool) -> io::Result<()> {
        if key != CHECK_FOR_UPDATES_KEY {
            return Err(io::Error::other(format!(
                "the updater has no setting {key}"
            )));
        }
        self.set_check_for_updates(value).map_err(io::Error::other)
    }
}

/// Creates the app's updater on the backend's runtime and routes the updater
/// actions to it. Its first check runs shortly after startup.
pub(super) fn start(facade: &Facade, cx: &mut App) {
    let runtime = facade.handle();
    let settings: Rc<dyn SettingsStore> = Rc::new(facade.clone());
    let entity = cx.new(|cx| AutoUpdater::production(runtime, settings, cx));
    updater::init(entity, cx);
}
