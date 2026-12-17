//! This process's memory use, for the telemetry gauges.
//!
//! - Resident memory on every platform, through `sysinfo`.
//! - The physical footprint on macOS, the figure Activity Monitor shows. On Apple
//!   silicon it includes the GPU memory Metal allocates.
//! - GPU memory on Linux, from the DRM `fdinfo` of the process's GPU file
//!   descriptors (amdgpu, i915 and xe report it, the NVIDIA driver does not).

/// One reading. A field is `None` where the platform can't report it.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Sample {
    pub resident: Option<u64>,
    pub footprint: Option<u64>,
    pub gpu: Option<u64>,
}

pub(crate) struct Sampler {
    system: sysinfo::System,
    pid: Option<sysinfo::Pid>,
}

impl Sampler {
    pub(crate) fn new() -> Self {
        Self {
            system: sysinfo::System::new(),
            pid: sysinfo::get_current_pid().ok(),
        }
    }

    pub(crate) fn sample(&mut self) -> Sample {
        Sample {
            resident: self.resident(),
            footprint: footprint(),
            gpu: gpu_memory(),
        }
    }

    fn resident(&mut self) -> Option<u64> {
        let pid = self.pid?;
        self.system.refresh_processes_specifics(
            sysinfo::ProcessesToUpdate::Some(&[pid]),
            true,
            sysinfo::ProcessRefreshKind::nothing().with_memory(),
        );
        self.system.process(pid).map(sysinfo::Process::memory)
    }
}

#[cfg(target_os = "macos")]
fn footprint() -> Option<u64> {
    /// `RUSAGE_INFO_V2` from `<sys/resource.h>`.
    const RUSAGE_INFO_V2: i32 = 2;
    /// Index of `ri_phys_footprint` in `rusage_info_v2` read as `u64`s: a 16-byte
    /// UUID, then `user_time`, `system_time`, `pkg_idle_wkups`, `interrupt_wkups`,
    /// `pageins`, `wired_size`, `resident_size`.
    const PHYS_FOOTPRINT: usize = 9;
    /// Larger than any `rusage_info` version.
    const BUFFER_WORDS: usize = 64;

    unsafe extern "C" {
        fn proc_pid_rusage(pid: i32, flavor: i32, buffer: *mut std::ffi::c_void) -> i32;
    }

    let mut buffer = [0u64; BUFFER_WORDS];
    let pid = std::process::id() as i32;
    // SAFETY: the buffer is larger than `rusage_info_v2`, which is all the kernel
    // writes for that flavor, and lives for the call.
    let status = unsafe { proc_pid_rusage(pid, RUSAGE_INFO_V2, buffer.as_mut_ptr().cast()) };
    (status == 0).then_some(buffer[PHYS_FOOTPRINT])
}

#[cfg(not(target_os = "macos"))]
fn footprint() -> Option<u64> {
    None
}

#[cfg(target_os = "linux")]
fn gpu_memory() -> Option<u64> {
    let mut clients = std::collections::HashMap::<String, u64>::new();
    for entry in std::fs::read_dir("/proc/self/fdinfo").ok()?.flatten() {
        let Ok(text) = std::fs::read_to_string(entry.path()) else {
            continue;
        };
        if let Some((client, bytes)) = parse_drm_fdinfo(&text) {
            // Several descriptors can share one DRM client; count it once.
            clients.insert(client, bytes);
        }
    }
    (!clients.is_empty()).then(|| clients.values().sum())
}

#[cfg(not(target_os = "linux"))]
fn gpu_memory() -> Option<u64> {
    None
}

/// The DRM client id and its device-local memory in bytes, from one `fdinfo`
/// file, or `None` for a descriptor that isn't a GPU client reporting memory.
/// Reads `drm-total-<region>` (current kernels) or `drm-memory-<region>` (older
/// amdgpu) for device-local regions (`vram`, `local`).
#[cfg(any(target_os = "linux", test))]
fn parse_drm_fdinfo(text: &str) -> Option<(String, u64)> {
    let mut client = None;
    let mut total = None::<u64>;
    let mut legacy = None::<u64>;
    for line in text.lines() {
        let Some((key, value)) = line.split_once(':') else {
            continue;
        };
        let value = value.trim();
        if key == "drm-client-id" {
            client = Some(value.to_owned());
            continue;
        }
        let device_local = |region: &str| region.starts_with("vram") || region.starts_with("local");
        if let Some(region) = key.strip_prefix("drm-total-")
            && device_local(region)
        {
            *total.get_or_insert(0) += parse_size(value)?;
        } else if let Some(region) = key.strip_prefix("drm-memory-")
            && device_local(region)
        {
            *legacy.get_or_insert(0) += parse_size(value)?;
        }
    }
    Some((client?, total.or(legacy)?))
}

/// `123 KiB` (the fdinfo format) as bytes.
#[cfg(any(target_os = "linux", test))]
fn parse_size(value: &str) -> Option<u64> {
    let mut parts = value.split_whitespace();
    let number: u64 = parts.next()?.parse().ok()?;
    let scale = match parts.next() {
        None => 1,
        Some("KiB") => 1 << 10,
        Some("MiB") => 1 << 20,
        Some("GiB") => 1 << 30,
        Some(_) => return None,
    };
    Some(number * scale)
}

#[cfg(test)]
mod tests {
    use super::parse_drm_fdinfo;

    #[test]
    fn amdgpu_legacy_vram_is_read() {
        let text = "pos:\t0\nflags:\t02100002\ndrm-driver:\tamdgpu\ndrm-client-id:\t42\ndrm-memory-vram:\t1024 KiB\ndrm-memory-gtt:\t2048 KiB\n";
        assert_eq!(parse_drm_fdinfo(text), Some(("42".to_owned(), 1024 * 1024)));
    }

    #[test]
    fn current_total_keys_win_over_legacy() {
        let text = "drm-driver:\txe\ndrm-client-id:\t7\ndrm-total-vram0:\t3 MiB\ndrm-total-system:\t9 MiB\ndrm-memory-vram:\t1 KiB\n";
        assert_eq!(parse_drm_fdinfo(text), Some(("7".to_owned(), 3 << 20)));
    }

    #[test]
    fn non_gpu_descriptors_are_skipped() {
        assert_eq!(parse_drm_fdinfo("pos:\t0\nflags:\t02\nmnt_id:\t25\n"), None);
        // A GPU client with no device-local memory reported (the NVIDIA driver).
        assert_eq!(
            parse_drm_fdinfo("drm-driver:\tnvidia\ndrm-client-id:\t3\n"),
            None
        );
    }
}
