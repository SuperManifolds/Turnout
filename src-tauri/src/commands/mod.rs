//! The `#[tauri::command]` wrappers the frontend invokes. Each one finds the
//! managed state it needs and calls into `turnout_backend`.

pub mod apple;
pub mod cartometro;
pub mod orm;
pub mod overlay;

use turnout_backend::error::{CommandError, CommandResult};
use turnout_backend::gpu::{self, GpuInfo};
use turnout_backend::log_tail;
use turnout_backend::nimby_launch::{self, NimbyLaunchSetup, WORKSHOP_MOD_URL};

/// Lists the available GPUs for the settings picker, best-hardware-first.
#[tauri::command]
pub fn list_gpu_adapters() -> Vec<GpuInfo> {
    gpu::list_gpus()
}

/// The tail, for the problem report form to attach.
#[tauri::command]
pub fn recent_log() -> String {
    log_tail::contents()
}

#[tauri::command]
pub fn nimby_launch_setup() -> NimbyLaunchSetup {
    nimby_launch::nimby_launch_setup()
}

/// Open the companion styling mod's Steam Workshop page in the default browser.
#[tauri::command]
pub fn open_workshop_mod() -> CommandResult<()> {
    tauri_plugin_opener::open_url(WORKSHOP_MOD_URL, None::<&str>)
        .map_err(|e| CommandError::Other(format!("Failed to open Workshop page: {e}")))
}
