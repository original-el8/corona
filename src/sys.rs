//! Host telemetry collected directly from Linux `/proc` and `/sys/class/hwmon`.

use std::fs;
use std::path::Path;

#[derive(Clone, Copy, Debug, Default)]
pub struct CpuTicks {
    pub idle: u64,
    pub total: u64,
}

#[derive(Clone, Debug, Default)]
pub struct HostSample {
    pub cpu_pct: f32,
    pub mem_used_bytes: u64,
    pub mem_total_bytes: u64,
    pub cpu_temp_c: Option<f32>,
    pub host_power_w: Option<f32>,
}

pub struct HostReader {
    prev_ticks: Option<CpuTicks>,
}

impl HostReader {
    pub fn new() -> Self {
        Self {
            prev_ticks: read_proc_stat(),
        }
    }

    pub fn sample(&mut self) -> HostSample {
        let now_ticks = read_proc_stat();
        let mut cpu_pct = 0.0f32;
        if let (Some(prev), Some(curr)) = (self.prev_ticks, now_ticks) {
            let d_idle = curr.idle.saturating_sub(prev.idle);
            let d_total = curr.total.saturating_sub(prev.total);
            if d_total > 0 {
                cpu_pct = (100.0 * (1.0 - (d_idle as f64 / d_total as f64)))
                    .clamp(0.0, 100.0) as f32;
            }
        }
        self.prev_ticks = now_ticks;

        let (mem_used_bytes, mem_total_bytes) = read_meminfo();
        let (cpu_temp_c, host_power_w) = read_hwmon_sensors();

        HostSample {
            cpu_pct,
            mem_used_bytes,
            mem_total_bytes,
            cpu_temp_c,
            host_power_w,
        }
    }
}

pub fn hostname_short() -> String {
    if let Ok(s) = fs::read_to_string("/proc/sys/kernel/hostname") {
        let trimmed = s.trim();
        if !trimmed.is_empty() {
            return trimmed.split('.').next().unwrap_or(trimmed).to_string();
        }
    }
    let mut buf = [0u8; 128];
    let rc = unsafe { libc::gethostname(buf.as_mut_ptr().cast(), buf.len()) };
    if rc == 0 {
        let len = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
        let s = String::from_utf8_lossy(&buf[..len]);
        return s.split('.').next().unwrap_or("localhost").to_string();
    }
    "localhost".to_string()
}

pub fn read_proc_stat() -> Option<CpuTicks> {
    let text = fs::read_to_string("/proc/stat").ok()?;
    let line = text.lines().next()?;
    if !line.starts_with("cpu ") {
        return None;
    }
    let nums: Vec<u64> = line
        .split_whitespace()
        .skip(1)
        .filter_map(|s| s.parse::<u64>().ok())
        .collect();
    if nums.len() < 4 {
        return None;
    }
    let idle = nums[3] + nums.get(4).copied().unwrap_or(0);
    let total = nums.iter().copied().sum();
    Some(CpuTicks { idle, total })
}

fn read_meminfo() -> (u64, u64) {
    let Ok(text) = fs::read_to_string("/proc/meminfo") else {
        return (0, 0);
    };
    let mut total = 0u64;
    let mut avail: Option<u64> = None;
    let mut free = 0u64;
    let mut buffers = 0u64;
    let mut cached = 0u64;

    for line in text.lines() {
        let mut parts = line.split_whitespace();
        let Some(key) = parts.next() else { continue };
        let Some(val) = parts.next().and_then(|v| v.parse::<u64>().ok()) else {
            continue;
        };
        let bytes = val.saturating_mul(1024);
        match key {
            "MemTotal:" => total = bytes,
            "MemAvailable:" => avail = Some(bytes),
            "MemFree:" => free = bytes,
            "Buffers:" => buffers = bytes,
            "Cached:" => cached = bytes,
            _ => {}
        }
    }
    if total == 0 {
        return (0, 0);
    }
    let available = avail.unwrap_or_else(|| free.saturating_add(buffers).saturating_add(cached));
    (total.saturating_sub(available), total)
}

fn read_trimmed(path: &Path) -> Option<String> {
    fs::read_to_string(path).ok().map(|s| s.trim().to_string())
}

fn read_hwmon_sensors() -> (Option<f32>, Option<f32>) {
    let root = Path::new("/sys/class/hwmon");
    let Ok(entries) = fs::read_dir(root) else {
        return (None, None);
    };

    let mut preferred_temp: Option<(u8, f32)> = None;
    let mut acpi_max_temp: Option<f32> = None;
    let mut grace_socket_w: Option<f32> = None;
    let mut cpu_io_w = 0.0f32;
    let mut saw_cpu_io = false;

    for entry in entries.flatten() {
        let dir = entry.path();
        let Some(drv) = read_trimmed(&dir.join("name")).map(|s| s.to_ascii_lowercase()) else {
            continue;
        };

        let prio = match drv.as_str() {
            "coretemp" | "k10temp" | "zenpower" => Some(3),
            "cpu_thermal" | "soc_thermal" => Some(2),
            _ => None,
        };

        if let Some(p) = prio {
            if let Some(mc) = read_trimmed(&dir.join("temp1_input"))
                .and_then(|s| s.parse::<i64>().ok())
                .filter(|&v| v > 0 && v < 150_000)
            {
                let c = mc as f32 / 1000.0;
                if preferred_temp.is_none_or(|(bp, _)| p > bp) {
                    preferred_temp = Some((p, c));
                }
            }
        } else if drv.starts_with("acpitz") {
            if let Some(mc) = read_trimmed(&dir.join("temp1_input"))
                .and_then(|s| s.parse::<i64>().ok())
                .filter(|&v| v > 0 && v < 150_000)
            {
                let c = mc as f32 / 1000.0;
                acpi_max_temp = Some(acpi_max_temp.map_or(c, |m| m.max(c)));
            }
        } else if drv == "power_meter"
            && let Some(uw) = read_trimmed(&dir.join("power1_average"))
                .and_then(|s| s.parse::<u64>().ok())
        {
            let watts = uw as f32 / 1_000_000.0;
            let oem = read_trimmed(&dir.join("power1_oem_info"))
                .map(|s| s.to_ascii_lowercase())
                .unwrap_or_default();
            if oem.contains("grace")
                || (oem.contains("socket") && !oem.contains("cpu") && !oem.contains("sysio"))
            {
                grace_socket_w = Some(grace_socket_w.unwrap_or(0.0) + watts);
            } else if oem.contains("cpu") || oem.contains("sysio") {
                cpu_io_w += watts;
                saw_cpu_io = true;
            }
        }
    }

    let cpu_temp = preferred_temp.map(|(_, c)| c).or(acpi_max_temp);
    let host_power = grace_socket_w.or(if saw_cpu_io { Some(cpu_io_w) } else { None });
    (cpu_temp, host_power)
}
