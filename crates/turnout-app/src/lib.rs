//! Turnout's desktop app as a library, so examples and integration tests
//! reach its modules.

pub mod assets;
pub mod map;
#[cfg(feature = "test-support")]
pub mod screens;
pub mod theme;
pub mod ui;
