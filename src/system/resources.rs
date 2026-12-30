//! Lightweight, on-demand Linux system resource telemetry (CPU, RAM/Swap, GPU, Storage,
//! temperature, uptime, and launcher RSS) designed for low-power laptops and ARM SBCs.
//!
//! Never spawns background loops: [`collect_snapshot`] is called strictly on demand while the
//! user has `Settings -> System -> Resource Monitor` open.

use std::collections::HashSet;
use std::path::Path;
#[cfg(target_os = "linux")]
use std::time::Duration;

#[cfg(target_os = "linux")]
use crate::system::run_linux_command_timeout;

#[cfg(target_os = "linux")]
const DF_TIMEOUT: Duration = Duration::from_secs(3);
#[cfg(target_os = "linux")]
const INITIAL_CPU_DELTA_DELAY: Duration = Duration::from_millis(250);
#[cfg(target_os = "linux")]
const DEFAULT_LINUX_PAGE_SIZE: u64 = 4096;

/// Raw aggregate CPU jiffies snapshot parsed from `/proc/stat`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CpuSample {
    /// Total CPU ticks across all states.
    pub total: u64,
    /// Idle + iowait ticks.
    pub idle: u64,
}

/// Disk capacity summary for a single mounted filesystem.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StorageMountInfo {
    /// Mount point (e.g. `"/"`, `"/home"`).
    pub mount_point: String,
    /// Used bytes on this filesystem.
    pub used_bytes: u64,
    /// Total bytes on this filesystem.
    pub total_bytes: u64,
    /// Available bytes for non-root users.
    pub avail_bytes: u64,
}

impl StorageMountInfo {
    /// Used storage percentage in `0.0..=100.0`.
    #[must_use]
    pub fn used_percent(&self) -> f32 {
        ratio_percent(self.used_bytes, self.total_bytes)
    }
}

/// Best-effort GPU metrics read directly from Linux `drm` and `devfreq` sysfs nodes (supports
/// AMD `amdgpu`, Intel `i915`/`xe`, and ARM SBC GPUs such as Mali/Panfrost/V3D/VC4/Adreno).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct GpuResourceInfo {
    /// Kernel DRM driver name (e.g. `"i915"`, `"amdgpu"`, `"panfrost"`, `"v3d"`).
    pub driver: Option<String>,
    /// Reported GPU busy percentage (`0.0..=100.0`), when exposed by the kernel driver.
    pub busy_percent: Option<f32>,
    /// Current GPU clock frequency in MHz, when exposed.
    pub freq_mhz: Option<u32>,
    /// Maximum GPU clock frequency in MHz, when exposed.
    pub max_freq_mhz: Option<u32>,
    /// Dedicated VRAM currently used in bytes (discrete/AMD GPUs).
    pub vram_used_bytes: Option<u64>,
    /// Total dedicated VRAM in bytes (discrete/AMD GPUs).
    pub vram_total_bytes: Option<u64>,
    /// GPU temperature in degrees Celsius, when exposed via `hwmon`.
    pub temp_celsius: Option<f32>,
}

/// Complete foreground snapshot displayed in `Settings -> System -> Resource Monitor`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SystemResourcesSnapshot {
    /// Aggregate CPU utilization percentage (`0.0..=100.0`), once two `/proc/stat` samples exist.
    pub cpu_usage_percent: Option<f32>,
    /// Number of logical CPU cores detected.
    pub cpu_cores: usize,
    /// Current CPU frequency in MHz (from `cpu0/cpufreq`), if available.
    pub cpu_freq_mhz: Option<u32>,
    /// CPU / `SoC` package temperature in degrees Celsius, if available.
    pub cpu_temp_celsius: Option<f32>,
    /// Linux 1m / 5m / 15m load averages.
    pub load_avg: Option<(f32, f32, f32)>,
    /// Used system RAM in bytes (`MemTotal - MemAvailable`).
    pub ram_used_bytes: u64,
    /// Total physical RAM in bytes.
    pub ram_total_bytes: u64,
    /// Used swap in bytes.
    pub swap_used_bytes: u64,
    /// Total swap in bytes.
    pub swap_total_bytes: u64,
    /// GPU telemetry discovered from `drm` / `devfreq` sysfs.
    pub gpu: GpuResourceInfo,
    /// Mounted filesystem usage (`/` and separate `/home` when applicable).
    pub storage: Vec<StorageMountInfo>,
    /// System uptime in whole seconds.
    pub uptime_secs: Option<u64>,
    /// Linux kernel release string (e.g. `"6.12.22-amd64"`).
    pub kernel_release: Option<String>,
    /// Docked process resident memory (RSS) in bytes.
    pub app_rss_bytes: Option<u64>,
}

impl SystemResourcesSnapshot {
    /// System RAM usage percentage in `0.0..=100.0`.
    #[must_use]
    pub fn ram_used_percent(&self) -> f32 {
        ratio_percent(self.ram_used_bytes, self.ram_total_bytes)
    }

    /// Swap usage percentage in `0.0..=100.0`.
    #[must_use]
    pub fn swap_used_percent(&self) -> f32 {
        ratio_percent(self.swap_used_bytes, self.swap_total_bytes)
    }
}

#[expect(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    reason = "percentage ratio displayed as human-readable UI meter"
)]
fn ratio_percent(used: u64, total: u64) -> f32 {
    if total == 0 {
        return 0.0;
    }
    ((used as f64 / total as f64) * 100.0).clamp(0.0, 100.0) as f32
}

/// Parses aggregate CPU ticks and logical core count from `/proc/stat`.
#[must_use]
pub fn parse_proc_stat_cpu(raw: &str) -> Option<(CpuSample, usize)> {
    let mut aggregate: Option<CpuSample> = None;
    let mut cores = 0_usize;

    for line in raw.lines() {
        let mut parts = line.split_whitespace();
        let Some(label) = parts.next() else {
            continue;
        };
        if label == "cpu" {
            let nums: Vec<u64> = parts.filter_map(|p| p.parse::<u64>().ok()).collect();
            if nums.len() >= 4 {
                let total: u64 = nums.iter().copied().sum();
                let idle = nums[3].saturating_add(nums.get(4).copied().unwrap_or(0));
                aggregate = Some(CpuSample { total, idle });
            }
        } else if let Some(rest) = label.strip_prefix("cpu")
            && !rest.is_empty()
            && rest.bytes().all(|b| b.is_ascii_digit())
        {
            cores += 1;
        }
    }

    aggregate.map(|sample| (sample, cores.max(1)))
}

/// Computes CPU busy percentage (`0.0..=100.0`) from two consecutive `/proc/stat` snapshots.
#[must_use]
#[expect(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    reason = "CPU utilization percentage for diagnostic display"
)]
pub fn cpu_usage_percent(prev: CpuSample, curr: CpuSample) -> Option<f32> {
    let total_delta = curr.total.checked_sub(prev.total)?;
    if total_delta == 0 {
        return None;
    }
    let idle_delta = curr.idle.saturating_sub(prev.idle).min(total_delta);
    let busy_delta = total_delta.saturating_sub(idle_delta);
    Some(((busy_delta as f64 / total_delta as f64) * 100.0).clamp(0.0, 100.0) as f32)
}

/// Parses `(ram_used_bytes, ram_total_bytes, swap_used_bytes, swap_total_bytes)` from `/proc/meminfo`.
#[must_use]
pub fn parse_proc_meminfo(raw: &str) -> Option<(u64, u64, u64, u64)> {
    let mut mem_total_kib: Option<u64> = None;
    let mut mem_avail_kib: Option<u64> = None;
    let mut mem_free_kib: u64 = 0;
    let mut buffers_kib: u64 = 0;
    let mut cached_kib: u64 = 0;
    let mut swap_total_kib: u64 = 0;
    let mut swap_free_kib: u64 = 0;

    for line in raw.lines() {
        let Some((key, rest)) = line.split_once(':') else {
            continue;
        };
        let Some(val) = rest
            .split_whitespace()
            .next()
            .and_then(|s| s.parse::<u64>().ok())
        else {
            continue;
        };
        match key.trim() {
            "MemTotal" => mem_total_kib = Some(val),
            "MemAvailable" => mem_avail_kib = Some(val),
            "MemFree" => mem_free_kib = val,
            "Buffers" => buffers_kib = val,
            "Cached" => cached_kib = val,
            "SwapTotal" => swap_total_kib = val,
            "SwapFree" => swap_free_kib = val,
            _ => {}
        }
    }

    let total_kib = mem_total_kib?;
    let avail_kib = mem_avail_kib.unwrap_or_else(|| {
        mem_free_kib
            .saturating_add(buffers_kib)
            .saturating_add(cached_kib)
            .min(total_kib)
    });
    let used_kib = total_kib.saturating_sub(avail_kib);
    let swap_used_kib = swap_total_kib.saturating_sub(swap_free_kib);

    Some((
        used_kib.saturating_mul(1024),
        total_kib.saturating_mul(1024),
        swap_used_kib.saturating_mul(1024),
        swap_total_kib.saturating_mul(1024),
    ))
}

/// Parses Linux 1m / 5m / 15m load averages from `/proc/loadavg`.
#[must_use]
pub fn parse_proc_loadavg(raw: &str) -> Option<(f32, f32, f32)> {
    let mut parts = raw.split_whitespace();
    let one = parts.next()?.parse::<f32>().ok()?;
    let five = parts.next()?.parse::<f32>().ok()?;
    let fifteen = parts.next()?.parse::<f32>().ok()?;
    Some((one, five, fifteen))
}

/// Parses whole uptime seconds from `/proc/uptime`.
#[must_use]
#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "uptime is a non-negative number of seconds"
)]
pub fn parse_proc_uptime(raw: &str) -> Option<u64> {
    let first = raw.split_whitespace().next()?;
    let secs = first.parse::<f64>().ok()?;
    if secs < 0.0 || !secs.is_finite() {
        return None;
    }
    Some(secs.floor() as u64)
}

/// Parses POSIX `df -kP` output into deduplicated [`StorageMountInfo`] entries.
#[must_use]
pub fn parse_df_kp_output(stdout: &str) -> Vec<StorageMountInfo> {
    let mut seen_sources = HashSet::new();
    let mut seen_mounts = HashSet::new();
    let mut mounts = Vec::new();

    for line in stdout.lines().skip(1) {
        let cols: Vec<&str> = line.split_whitespace().collect();
        if cols.len() < 6 {
            continue;
        }
        let source = cols[0];
        let Ok(total_kib) = cols[1].parse::<u64>() else {
            continue;
        };
        let Ok(used_kib) = cols[2].parse::<u64>() else {
            continue;
        };
        let Ok(avail_kib) = cols[3].parse::<u64>() else {
            continue;
        };
        let mount_point = cols[5..].join(" ");
        if total_kib == 0
            || !seen_sources.insert(source.to_owned())
            || !seen_mounts.insert(mount_point.clone())
        {
            continue;
        }
        mounts.push(StorageMountInfo {
            mount_point,
            used_bytes: used_kib.saturating_mul(1024),
            total_bytes: total_kib.saturating_mul(1024),
            avail_bytes: avail_kib.saturating_mul(1024),
        });
    }

    mounts
}

/// Selects the most relevant CPU/SoC temperature in °C from `(zone_type, temp_c)` pairs.
#[must_use]
pub fn select_cpu_thermal_temp(zones: &[(String, f32)]) -> Option<f32> {
    let sane = |t: f32| t.is_finite() && (5.0..=125.0).contains(&t);
    let priority = [
        "x86_pkg_temp",
        "cpu-thermal",
        "cpu_thermal",
        "soc-thermal",
        "soc_thermal",
        "coretemp",
        "k10temp",
        "zenpower",
        "acpitz",
    ];
    for needle in priority {
        if let Some((_, temp)) = zones
            .iter()
            .find(|(kind, temp)| sane(*temp) && kind.to_ascii_lowercase().contains(needle))
        {
            return Some(*temp);
        }
    }
    zones.iter().find(|(_, t)| sane(*t)).map(|(_, t)| *t)
}

/// Discovers GPU utilization, clock frequency, VRAM, driver, and temperature from `drm` and
/// `devfreq` sysfs directories without spawning any subprocesses.
#[must_use]
pub fn discover_gpu_info_in_dirs(drm_dir: &Path, devfreq_dir: &Path) -> GpuResourceInfo {
    let mut info = GpuResourceInfo::default();
    collect_drm_gpu_info(drm_dir, &mut info);
    if info.busy_percent.is_none() || info.freq_mhz.is_none() {
        collect_devfreq_gpu_info(devfreq_dir, &mut info);
    }
    info
}

fn collect_drm_gpu_info(drm_dir: &Path, info: &mut GpuResourceInfo) {
    let Ok(entries) = std::fs::read_dir(drm_dir) else {
        return;
    };
    let mut cards: Vec<_> = entries
        .flatten()
        .filter(|e| {
            let name = e.file_name();
            let s = name.to_string_lossy();
            s.starts_with("card") && !s.contains('-') && s[4..].bytes().all(|b| b.is_ascii_digit())
        })
        .collect();
    cards.sort_by_key(std::fs::DirEntry::file_name);

    for card in cards {
        let card_path = card.path();
        let dev_path = card_path.join("device");

        let driver = read_trimmed(&dev_path.join("uevent")).and_then(|uevent| {
            uevent
                .lines()
                .find_map(|l| l.strip_prefix("DRIVER="))
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty())
        });
        if info.driver.is_none() && driver.is_some() {
            info.driver = driver;
        }

        // AMD `amdgpu` busy percent + VRAM + hwmon temp.
        if info.busy_percent.is_none()
            && let Some(pct) =
                read_trimmed(&dev_path.join("gpu_busy_percent")).and_then(|s| s.parse::<f32>().ok())
        {
            info.busy_percent = Some(pct.clamp(0.0, 100.0));
        }
        if info.vram_total_bytes.is_none()
            && let (Some(used), Some(total)) = (
                read_trimmed(&dev_path.join("mem_info_vram_used"))
                    .and_then(|s| s.parse::<u64>().ok()),
                read_trimmed(&dev_path.join("mem_info_vram_total"))
                    .and_then(|s| s.parse::<u64>().ok()),
            )
            && total > 0
        {
            info.vram_used_bytes = Some(used);
            info.vram_total_bytes = Some(total);
        }

        // Intel `i915` / `xe` GT frequencies (MHz).
        if info.freq_mhz.is_none() {
            info.freq_mhz = read_u32(&card_path.join("gt_cur_freq_mhz"))
                .or_else(|| read_u32(&card_path.join("gt/gt0/rps_cur_freq_mhz")));
        }
        if info.max_freq_mhz.is_none() {
            info.max_freq_mhz = read_u32(&card_path.join("gt_max_freq_mhz"))
                .or_else(|| read_u32(&card_path.join("gt/gt0/rps_max_freq_mhz")));
        }

        // GPU hwmon temperature (millidegrees C).
        if info.temp_celsius.is_none()
            && let Ok(hwmons) = std::fs::read_dir(dev_path.join("hwmon"))
        {
            for hw in hwmons.flatten() {
                if let Some(milli) =
                    read_trimmed(&hw.path().join("temp1_input")).and_then(|s| s.parse::<f32>().ok())
                {
                    let c = milli / 1000.0;
                    if (5.0..=125.0).contains(&c) {
                        info.temp_celsius = Some(c);
                        break;
                    }
                }
            }
        }
    }
}

fn collect_devfreq_gpu_info(devfreq_dir: &Path, info: &mut GpuResourceInfo) {
    // ARM SBC GPUs (Panfrost / Mali / V3D / VC4 / Adreno) often expose load & freq in `/sys/class/devfreq`.
    let Ok(entries) = std::fs::read_dir(devfreq_dir) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
        let is_gpu = name.contains("gpu")
            || name.contains("mali")
            || name.contains("panfrost")
            || name.contains("v3d")
            || name.contains("vc4")
            || name.contains("kgsl")
            || name.contains("adreno");
        if !is_gpu {
            continue;
        }
        let p = entry.path();
        if info.busy_percent.is_none()
            && let Some(load_raw) = read_trimmed(&p.join("load"))
            && let Some(pct) = load_raw
                .split(['@', '%', ' '])
                .next()
                .and_then(|s| s.parse::<f32>().ok())
        {
            info.busy_percent = Some(pct.clamp(0.0, 100.0));
        }
        if info.freq_mhz.is_none()
            && let Some(hz) = read_trimmed(&p.join("cur_freq")).and_then(|s| s.parse::<u64>().ok())
            && hz > 0
        {
            info.freq_mhz = u32::try_from(hz / 1_000_000).ok().filter(|&m| m > 0);
        }
        if info.max_freq_mhz.is_none()
            && let Some(hz) = read_trimmed(&p.join("max_freq")).and_then(|s| s.parse::<u64>().ok())
            && hz > 0
        {
            info.max_freq_mhz = u32::try_from(hz / 1_000_000).ok().filter(|&m| m > 0);
        }
    }
}

/// Formats a byte count cleanly in binary units (`MiB` / `GiB` / `TiB`).
#[must_use]
#[expect(
    clippy::cast_precision_loss,
    reason = "human-readable storage/memory formatting"
)]
pub fn format_bytes_binary(bytes: u64) -> String {
    const MIB: f64 = 1024.0 * 1024.0;
    const GIB: f64 = MIB * 1024.0;
    const TIB: f64 = GIB * 1024.0;
    let b = bytes as f64;
    if b >= TIB {
        format!("{:.2} TiB", b / TIB)
    } else if b >= GIB {
        format!("{:.2} GiB", b / GIB)
    } else {
        format!("{:.0} MiB", (b / MIB).max(0.0))
    }
}

/// Formats a clock frequency in MHz (`>= 1000 MHz` shown as `X.XX GHz`).
#[must_use]
pub fn format_freq_mhz(mhz: u32) -> String {
    if mhz >= 1000 {
        format!("{:.2} GHz", f64::from(mhz) / 1000.0)
    } else {
        format!("{mhz} MHz")
    }
}

/// Formats uptime seconds into a concise string (e.g. `"2d 4h 15m"`, `"3h 12m"`, `"18m"`).
#[must_use]
pub fn format_uptime(secs: u64) -> String {
    let days = secs / 86_400;
    let hours = (secs % 86_400) / 3600;
    let mins = (secs % 3600) / 60;
    if days > 0 {
        format!("{days}d {hours}h {mins}m")
    } else if hours > 0 {
        format!("{hours}h {mins}m")
    } else {
        format!("{mins}m")
    }
}

/// Collects a foreground [`SystemResourcesSnapshot`] asynchronously off the UI thread.
///
/// When `prev_cpu` is `None` on Linux, takes two `/proc/stat` samples separated by 250 ms so the
/// first render immediately shows live CPU utilization. Runs `df -kP / /home` only when
/// `include_storage` is `true` or `prev_storage` is empty.
#[cfg_attr(
    not(target_os = "linux"),
    expect(
        clippy::unused_async,
        reason = "performs async /proc, /sys, and df reads on Linux"
    )
)]
pub async fn collect_snapshot(
    prev_cpu: Option<CpuSample>,
    prev_storage: Vec<StorageMountInfo>,
    include_storage: bool,
) -> (SystemResourcesSnapshot, Option<CpuSample>) {
    #[cfg(target_os = "linux")]
    {
        let first_cpu = match prev_cpu {
            Some(prev) => Some(prev),
            None => {
                let sample = tokio::task::spawn_blocking(read_linux_cpu_sample)
                    .await
                    .ok()
                    .flatten()
                    .map(|(s, _)| s);
                if sample.is_some() {
                    tokio::time::sleep(INITIAL_CPU_DELTA_DELAY).await;
                }
                sample
            }
        };

        let storage = if include_storage || prev_storage.is_empty() {
            match run_linux_command_timeout("df", &["-kP", "/", "/home"], DF_TIMEOUT).await {
                Ok(out) => parse_df_kp_output(&out),
                Err(_) => match run_linux_command_timeout("df", &["-kP", "/"], DF_TIMEOUT).await {
                    Ok(out) => parse_df_kp_output(&out),
                    Err(_) => prev_storage,
                },
            }
        } else {
            prev_storage
        };

        let (mut snapshot, next_cpu) = tokio::task::spawn_blocking(move || {
            let mut snap = SystemResourcesSnapshot::default();
            let curr_cpu = read_linux_cpu_sample();
            if let Some((curr, cores)) = curr_cpu {
                snap.cpu_cores = cores;
                if let Some(prev) = first_cpu {
                    snap.cpu_usage_percent = cpu_usage_percent(prev, curr);
                }
            }
            snap.cpu_freq_mhz = read_linux_cpu_freq_mhz();
            snap.cpu_temp_celsius = read_linux_cpu_temp_celsius();
            snap.load_avg = std::fs::read_to_string("/proc/loadavg")
                .ok()
                .and_then(|s| parse_proc_loadavg(&s));
            if let Some((used, total, swap_used, swap_total)) =
                std::fs::read_to_string("/proc/meminfo")
                    .ok()
                    .and_then(|s| parse_proc_meminfo(&s))
            {
                snap.ram_used_bytes = used;
                snap.ram_total_bytes = total;
                snap.swap_used_bytes = swap_used;
                snap.swap_total_bytes = swap_total;
            }
            snap.gpu = discover_gpu_info_in_dirs(
                Path::new("/sys/class/drm"),
                Path::new("/sys/class/devfreq"),
            );
            snap.uptime_secs = std::fs::read_to_string("/proc/uptime")
                .ok()
                .and_then(|s| parse_proc_uptime(&s));
            snap.kernel_release = read_trimmed(Path::new("/proc/sys/kernel/osrelease"));
            snap.app_rss_bytes = read_linux_self_rss_bytes();
            (snap, curr_cpu.map(|(s, _)| s))
        })
        .await
        .unwrap_or_else(|_| (SystemResourcesSnapshot::default(), first_cpu));

        snapshot.storage = storage;
        (snapshot, next_cpu)
    }

    #[cfg(not(target_os = "linux"))]
    {
        let _ = (prev_cpu, include_storage);
        let mut snap = SystemResourcesSnapshot {
            cpu_cores: std::thread::available_parallelism().map_or(1, std::num::NonZeroUsize::get),
            storage: prev_storage,
            ..SystemResourcesSnapshot::default()
        };
        snap.kernel_release = Some(std::env::consts::OS.to_owned());
        (snap, None)
    }
}

#[cfg(target_os = "linux")]
fn read_linux_cpu_sample() -> Option<(CpuSample, usize)> {
    let raw = std::fs::read_to_string("/proc/stat").ok()?;
    parse_proc_stat_cpu(&raw)
}

#[cfg(target_os = "linux")]
fn read_linux_cpu_freq_mhz() -> Option<u32> {
    let khz = read_trimmed(Path::new(
        "/sys/devices/system/cpu/cpu0/cpufreq/scaling_cur_freq",
    ))
    .or_else(|| {
        read_trimmed(Path::new(
            "/sys/devices/system/cpu/cpu0/cpufreq/cpuinfo_cur_freq",
        ))
    })
    .and_then(|s| s.parse::<u64>().ok())?;
    u32::try_from(khz / 1000).ok().filter(|&m| m > 0)
}

#[cfg(target_os = "linux")]
fn read_linux_cpu_temp_celsius() -> Option<f32> {
    let mut zones = Vec::new();
    let entries = std::fs::read_dir("/sys/class/thermal").ok()?;
    for entry in entries.flatten() {
        let name = entry.file_name();
        if !name.to_string_lossy().starts_with("thermal_zone") {
            continue;
        }
        let p = entry.path();
        let kind = read_trimmed(&p.join("type")).unwrap_or_default();
        if let Some(milli) = read_trimmed(&p.join("temp")).and_then(|s| s.parse::<f32>().ok()) {
            zones.push((kind, milli / 1000.0));
        }
    }
    select_cpu_thermal_temp(&zones)
}

#[cfg(target_os = "linux")]
fn read_linux_self_rss_bytes() -> Option<u64> {
    let raw = std::fs::read_to_string("/proc/self/statm").ok()?;
    let rss_pages = raw.split_whitespace().nth(1)?.parse::<u64>().ok()?;
    Some(rss_pages.saturating_mul(DEFAULT_LINUX_PAGE_SIZE))
}

fn read_trimmed(path: &Path) -> Option<String> {
    let s = std::fs::read_to_string(path).ok()?;
    let t = s.trim();
    if t.is_empty() {
        None
    } else {
        Some(t.to_owned())
    }
}

fn read_u32(path: &Path) -> Option<u32> {
    read_trimmed(path)?.parse::<u32>().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_proc_stat_cpu_and_delta_compute_percentage_and_core_count() {
        let s1 = "\
cpu  100 0 50 850 0 0 0 0 0 0
cpu0 25 0 12 212 0 0 0 0 0 0
cpu1 25 0 13 212 0 0 0 0 0 0
cpu2 25 0 12 213 0 0 0 0 0 0
cpu3 25 0 13 213 0 0 0 0 0 0
intr 12345
";
        let s2 = "\
cpu  160 0 90 950 0 0 0 0 0 0
cpu0 40 0 22 237 0 0 0 0 0 0
cpu1 40 0 23 237 0 0 0 0 0 0
cpu2 40 0 22 238 0 0 0 0 0 0
cpu3 40 0 23 238 0 0 0 0 0 0
";
        let (c1, cores1) = parse_proc_stat_cpu(s1).unwrap();
        let (c2, cores2) = parse_proc_stat_cpu(s2).unwrap();
        assert_eq!(cores1, 4);
        assert_eq!(cores2, 4);
        // Delta total = 200, idle delta = 100 -> 50.0% busy.
        let pct = cpu_usage_percent(c1, c2).unwrap();
        assert!((pct - 50.0).abs() < 0.01);
        assert_eq!(cpu_usage_percent(c2, c2), None);
    }

    #[test]
    fn parse_proc_meminfo_extracts_ram_and_swap() {
        let raw = "\
MemTotal:        8192000 kB
MemFree:         1024000 kB
MemAvailable:    4096000 kB
SwapTotal:       2048000 kB
SwapFree:        1536000 kB
";
        let (used, total, swap_used, swap_total) = parse_proc_meminfo(raw).unwrap();
        assert_eq!(total, 8_192_000 * 1024);
        assert_eq!(used, 4_096_000 * 1024);
        assert_eq!(swap_total, 2_048_000 * 1024);
        assert_eq!(swap_used, 512_000 * 1024);
    }

    #[test]
    fn parse_df_kp_deduplicates_shared_root_and_home_mounts() {
        let raw = "\
Filesystem     1024-blocks      Used Available Capacity Mounted on
/dev/mmcblk0p2    60000000  15000000  42000000      27% /
/dev/mmcblk0p2    60000000  15000000  42000000      27% /home
/dev/nvme0n1p1   200000000  50000000 140000000      27% /home/games
";
        let mounts = parse_df_kp_output(raw);
        assert_eq!(mounts.len(), 2);
        assert_eq!(mounts[0].mount_point, "/");
        assert_eq!(mounts[0].used_bytes, 15_000_000 * 1024);
        assert_eq!(mounts[1].mount_point, "/home/games");
    }

    #[test]
    fn select_cpu_thermal_temp_prefers_package_and_sbc_cpu_zones() {
        let zones = vec![
            ("iwlwifi_1".to_owned(), 41.0),
            ("cpu-thermal".to_owned(), 54.5),
            ("acpitz".to_owned(), 48.0),
        ];
        assert_eq!(select_cpu_thermal_temp(&zones), Some(54.5));
    }

    #[test]
    fn discover_gpu_info_reads_amd_and_sbc_devfreq_sysfs() {
        let unique = format!(
            "docked-gpu-res-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        );
        let root = std::env::temp_dir().join(unique);
        let drm = root.join("drm");
        let devfreq = root.join("devfreq");

        let card0_dev = drm.join("card0/device");
        std::fs::create_dir_all(card0_dev.join("hwmon/hwmon0")).unwrap();
        std::fs::write(card0_dev.join("uevent"), "DRIVER=panfrost\n").unwrap();
        std::fs::write(card0_dev.join("hwmon/hwmon0/temp1_input"), "51200\n").unwrap();

        let mali = devfreq.join("fb000000.gpu");
        std::fs::create_dir_all(&mali).unwrap();
        std::fs::write(mali.join("load"), "37@600000000\n").unwrap();
        std::fs::write(mali.join("cur_freq"), "600000000\n").unwrap();
        std::fs::write(mali.join("max_freq"), "800000000\n").unwrap();

        let gpu = discover_gpu_info_in_dirs(&drm, &devfreq);
        assert_eq!(gpu.driver.as_deref(), Some("panfrost"));
        assert_eq!(gpu.busy_percent, Some(37.0));
        assert_eq!(gpu.freq_mhz, Some(600));
        assert_eq!(gpu.max_freq_mhz, Some(800));
        assert_eq!(gpu.temp_celsius, Some(51.2));

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn formatters_render_clean_units_and_uptime() {
        assert_eq!(format_bytes_binary(512 * 1024 * 1024), "512 MiB");
        assert_eq!(format_bytes_binary(4 * 1024 * 1024 * 1024), "4.00 GiB");
        assert_eq!(format_freq_mhz(800), "800 MHz");
        assert_eq!(format_freq_mhz(2450), "2.45 GHz");
        assert_eq!(format_uptime(90_061), "1d 1h 1m");
        assert_eq!(format_uptime(7_500), "2h 5m");
        assert_eq!(format_uptime(420), "7m");
        assert_eq!(
            parse_proc_loadavg("0.42 0.31 0.25 1/240 999"),
            Some((0.42, 0.31, 0.25))
        );
        assert_eq!(parse_proc_uptime("12345.67 45678.90"), Some(12345));
    }
}
