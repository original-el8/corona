//! Runtime-loaded NVML telemetry via `dlopen("libnvidia-ml.so.1")`.
//!
//! No compile-time CUDA or NVML headers are required; on hosts without NVIDIA
//! drivers, `NvmlReader::new()` degrades gracefully to zero GPUs.

use std::collections::HashMap;
use std::ffi::{CStr, CString, c_char, c_int, c_uint, c_ulonglong, c_void};
use std::fs;
use std::mem::size_of;

#[repr(C)]
#[derive(Default)]
struct NvmlUtilization {
    gpu: c_uint,
    memory: c_uint,
}

#[repr(C)]
#[derive(Default)]
struct NvmlMemoryV1 {
    total: c_ulonglong,
    free: c_ulonglong,
    used: c_ulonglong,
}

#[repr(C)]
#[derive(Default)]
struct NvmlMemoryV2 {
    version: c_uint,
    total: c_ulonglong,
    reserved: c_ulonglong,
    free: c_ulonglong,
    used: c_ulonglong,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct NvmlProcessInfoV2 {
    pid: c_uint,
    used_gpu_memory: c_ulonglong,
    gpu_instance_id: c_uint,
    compute_instance_id: c_uint,
}

type FnInit = unsafe extern "C" fn() -> c_int;
type FnShutdown = unsafe extern "C" fn() -> c_int;
type FnGetCount = unsafe extern "C" fn(*mut c_uint) -> c_int;
type FnGetHandle = unsafe extern "C" fn(c_uint, *mut *mut c_void) -> c_int;
type FnGetName = unsafe extern "C" fn(*mut c_void, *mut c_char, c_uint) -> c_int;
type FnGetUtil = unsafe extern "C" fn(*mut c_void, *mut NvmlUtilization) -> c_int;
type FnGetMemV1 = unsafe extern "C" fn(*mut c_void, *mut NvmlMemoryV1) -> c_int;
type FnGetMemV2 = unsafe extern "C" fn(*mut c_void, *mut NvmlMemoryV2) -> c_int;
type FnGetTemp = unsafe extern "C" fn(*mut c_void, c_uint, *mut c_uint) -> c_int;
type FnGetUint = unsafe extern "C" fn(*mut c_void, *mut c_uint) -> c_int;
type FnGetClock = unsafe extern "C" fn(*mut c_void, c_uint, *mut c_uint) -> c_int;
type FnGetPcie = unsafe extern "C" fn(*mut c_void, c_uint, *mut c_uint) -> c_int;
type FnGetThrottle = unsafe extern "C" fn(*mut c_void, *mut c_ulonglong) -> c_int;
type FnGetProcsV3 =
    unsafe extern "C" fn(*mut c_void, *mut c_uint, *mut NvmlProcessInfoV2) -> c_int;

const THROTTLE_BITS: &[(u64, &str)] = &[
    (0x0000_0040, "SW-THERM"),
    (0x0000_0020, "HW-THERM"),
    (0x0000_0008, "HW-SLOW"),
    (0x0000_0004, "PWR-CAP"),
    (0x0000_0080, "PWR-BRK"),
    (0x0000_0010, "SYNC"),
];

#[derive(Clone, Debug)]
pub struct GpuProcess {
    pub pid: u32,
    pub name: String,
    pub used_bytes: u64,
}

#[derive(Clone, Debug)]
pub struct GpuSample {
    pub index: usize,
    pub name: String,
    pub short: String,
    pub util_gpu: Option<f32>,
    pub util_mem_bw: Option<f32>,
    pub mem_used: Option<u64>,
    pub mem_total: Option<u64>,
    pub temp_c: Option<u32>,
    pub power_w: Option<f32>,
    pub power_limit_w: Option<f32>,
    pub sm_clk_mhz: Option<u32>,
    pub sm_max_mhz: Option<u32>,
    pub mem_clk_mhz: Option<u32>,
    pub mem_max_mhz: Option<u32>,
    pub pstate: Option<String>,
    pub fan_pct: Option<u32>,
    pub pcie_tx_kbs: Option<u32>,
    pub pcie_rx_kbs: Option<u32>,
    pub throttle: Vec<&'static str>,
    pub procs: Vec<GpuProcess>,
}

struct NvmlSyms {
    shutdown: FnShutdown,
    get_util: FnGetUtil,
    get_mem_v1: FnGetMemV1,
    get_mem_v2: Option<FnGetMemV2>,
    get_temp: FnGetTemp,
    get_power: FnGetUint,
    get_power_limit: Option<FnGetUint>,
    get_clock: Option<FnGetClock>,
    get_max_clock: Option<FnGetClock>,
    get_pstate: Option<FnGetUint>,
    get_fan: Option<FnGetUint>,
    get_pcie: Option<FnGetPcie>,
    get_throttle: Option<FnGetThrottle>,
    get_procs_v3: Option<FnGetProcsV3>,
}

struct DeviceEntry {
    index: usize,
    handle: *mut c_void,
    name: String,
    short: String,
}

pub struct NvmlReader {
    lib_handle: *mut c_void,
    syms: Option<NvmlSyms>,
    devices: Vec<DeviceEntry>,
}

unsafe fn load_sym<T: Copy>(lib: *mut c_void, name: &str) -> Option<T> {
    let cname = CString::new(name).ok()?;
    let ptr = unsafe { libc::dlsym(lib, cname.as_ptr()) };
    if ptr.is_null() {
        return None;
    }
    Some(unsafe { std::mem::transmute_copy(&ptr) })
}

impl NvmlReader {
    pub fn new() -> Self {
        let mut lib_handle = std::ptr::null_mut();
        for lib_name in ["libnvidia-ml.so.1", "libnvidia-ml.so"] {
            if let Ok(cname) = CString::new(lib_name) {
                let h = unsafe { libc::dlopen(cname.as_ptr(), libc::RTLD_LAZY) };
                if !h.is_null() {
                    lib_handle = h;
                    break;
                }
            }
        }
        if lib_handle.is_null() {
            return Self {
                lib_handle,
                syms: None,
                devices: Vec::new(),
            };
        }

        let init_result = unsafe {
            let init: Option<FnInit> = load_sym(lib_handle, "nvmlInit_v2");
            let shutdown: Option<FnShutdown> = load_sym(lib_handle, "nvmlShutdown");
            let get_count: Option<FnGetCount> = load_sym(lib_handle, "nvmlDeviceGetCount_v2");
            let get_handle: Option<FnGetHandle> =
                load_sym(lib_handle, "nvmlDeviceGetHandleByIndex_v2");
            let get_name: Option<FnGetName> = load_sym(lib_handle, "nvmlDeviceGetName");
            let get_util: Option<FnGetUtil> =
                load_sym(lib_handle, "nvmlDeviceGetUtilizationRates");
            let get_mem_v1: Option<FnGetMemV1> = load_sym(lib_handle, "nvmlDeviceGetMemoryInfo");
            let get_temp: Option<FnGetTemp> = load_sym(lib_handle, "nvmlDeviceGetTemperature");
            let get_power: Option<FnGetUint> = load_sym(lib_handle, "nvmlDeviceGetPowerUsage");

            match (
                init, shutdown, get_count, get_handle, get_name, get_util, get_mem_v1, get_temp,
                get_power,
            ) {
                (
                    Some(init),
                    Some(shutdown),
                    Some(get_count),
                    Some(get_handle),
                    Some(get_name),
                    Some(get_util),
                    Some(get_mem_v1),
                    Some(get_temp),
                    Some(get_power),
                ) => {
                    if init() != 0 {
                        None
                    } else {
                        let syms = NvmlSyms {
                            shutdown,
                            get_util,
                            get_mem_v1,
                            get_mem_v2: load_sym(lib_handle, "nvmlDeviceGetMemoryInfo_v2"),
                            get_temp,
                            get_power,
                            get_power_limit: load_sym(
                                lib_handle,
                                "nvmlDeviceGetEnforcedPowerLimit",
                            ),
                            get_clock: load_sym(lib_handle, "nvmlDeviceGetClockInfo"),
                            get_max_clock: load_sym(lib_handle, "nvmlDeviceGetMaxClockInfo"),
                            get_pstate: load_sym(lib_handle, "nvmlDeviceGetPerformanceState"),
                            get_fan: load_sym(lib_handle, "nvmlDeviceGetFanSpeed"),
                            get_pcie: load_sym(lib_handle, "nvmlDeviceGetPcieThroughput"),
                            get_throttle: load_sym(
                                lib_handle,
                                "nvmlDeviceGetCurrentClocksThrottleReasons",
                            ),
                            get_procs_v3: load_sym(
                                lib_handle,
                                "nvmlDeviceGetComputeRunningProcesses_v3",
                            ),
                        };

                        let mut count: c_uint = 0;
                        let mut raw_devices = Vec::new();
                        if get_count(&mut count) == 0 {
                            for i in 0..count.min(8) {
                                let mut h = std::ptr::null_mut();
                                if get_handle(i, &mut h) != 0 {
                                    continue;
                                }
                                let mut nbuf = [0 as c_char; 96];
                                let name = if get_name(h, nbuf.as_mut_ptr(), 96) == 0 {
                                    CStr::from_ptr(nbuf.as_ptr())
                                        .to_string_lossy()
                                        .into_owned()
                                } else {
                                    format!("GPU{}", i)
                                };
                                let short = short_gpu_name(&name, i as usize);
                                raw_devices.push((i as usize, h, name, short));
                            }
                        }
                        let mut counts: HashMap<String, usize> = HashMap::new();
                        for (_, _, _, s) in &raw_devices {
                            *counts.entry(s.clone()).or_insert(0) += 1;
                        }
                        let devices = raw_devices
                            .into_iter()
                            .map(|(index, handle, name, s)| {
                                let short = if counts.get(&s).copied().unwrap_or(0) > 1 {
                                    format!("{}:{}", s, index)
                                } else {
                                    s
                                };
                                DeviceEntry {
                                    index,
                                    handle,
                                    name,
                                    short,
                                }
                            })
                            .collect();
                        Some((syms, devices))
                    }
                }
                _ => None,
            }
        };

        match init_result {
            Some((syms, devices)) => Self {
                lib_handle,
                syms: Some(syms),
                devices,
            },
            None => {
                unsafe {
                    libc::dlclose(lib_handle);
                }
                Self {
                    lib_handle: std::ptr::null_mut(),
                    syms: None,
                    devices: Vec::new(),
                }
            }
        }
    }

    pub fn sample(&self) -> Vec<GpuSample> {
        let Some(syms) = &self.syms else {
            return Vec::new();
        };

        let mut out = Vec::with_capacity(self.devices.len());
        for dev in &self.devices {
            let h = dev.handle;

            let mut util = NvmlUtilization::default();
            let (util_gpu, util_mem_bw) = if unsafe { (syms.get_util)(h, &mut util) } == 0 {
                (Some(util.gpu as f32), Some(util.memory as f32))
            } else {
                (None, None)
            };

            let (mut mem_used, mut mem_total) = (None, None);
            if let Some(f) = syms.get_mem_v2 {
                let mut m2 = NvmlMemoryV2 {
                    version: (2u32 << 24) | (size_of::<NvmlMemoryV2>() as u32),
                    ..Default::default()
                };
                if unsafe { f(h, &mut m2) } == 0 && m2.total > 0 {
                    mem_used = Some(m2.used);
                    mem_total = Some(m2.total);
                }
            }
            if mem_total.is_none() {
                let mut m1 = NvmlMemoryV1::default();
                if unsafe { (syms.get_mem_v1)(h, &mut m1) } == 0 && m1.total > 0 {
                    mem_used = Some(m1.used);
                    mem_total = Some(m1.total);
                }
            }

            let mut tv: c_uint = 0;
            let temp_c = if unsafe { (syms.get_temp)(h, 0, &mut tv) } == 0 {
                Some(tv)
            } else {
                None
            };

            let mut pv: c_uint = 0;
            let power_w = if unsafe { (syms.get_power)(h, &mut pv) } == 0 {
                Some(pv as f32 / 1000.0)
            } else {
                None
            };

            let power_limit_w = syms.get_power_limit.and_then(|f| {
                let mut v: c_uint = 0;
                if unsafe { f(h, &mut v) } == 0 && v > 0 {
                    Some(v as f32 / 1000.0)
                } else {
                    None
                }
            });

            let sm_clk_mhz = syms.get_clock.and_then(|f| {
                let mut v: c_uint = 0;
                (unsafe { f(h, 0, &mut v) } == 0).then_some(v)
            });
            let sm_max_mhz = syms.get_max_clock.and_then(|f| {
                let mut v: c_uint = 0;
                (unsafe { f(h, 0, &mut v) } == 0).then_some(v)
            });
            let mem_clk_mhz = syms.get_clock.and_then(|f| {
                let mut v: c_uint = 0;
                (unsafe { f(h, 2, &mut v) } == 0).then_some(v)
            });
            let mem_max_mhz = syms.get_max_clock.and_then(|f| {
                let mut v: c_uint = 0;
                (unsafe { f(h, 2, &mut v) } == 0).then_some(v)
            });

            let pstate = syms.get_pstate.and_then(|f| {
                let mut v: c_uint = 0;
                (unsafe { f(h, &mut v) } == 0 && v <= 15).then(|| format!("P{}", v))
            });

            let fan_pct = syms.get_fan.and_then(|f| {
                let mut v: c_uint = 0;
                (unsafe { f(h, &mut v) } == 0).then_some(v)
            });

            let pcie_tx_kbs = syms.get_pcie.and_then(|f| {
                let mut v: c_uint = 0;
                (unsafe { f(h, 0, &mut v) } == 0).then_some(v)
            });
            let pcie_rx_kbs = syms.get_pcie.and_then(|f| {
                let mut v: c_uint = 0;
                (unsafe { f(h, 1, &mut v) } == 0).then_some(v)
            });

            let mut throttle = Vec::new();
            if let Some(f) = syms.get_throttle {
                let mut bits: c_ulonglong = 0;
                if unsafe { f(h, &mut bits) } == 0 {
                    for &(mask, label) in THROTTLE_BITS {
                        if (bits & mask) != 0 {
                            throttle.push(label);
                        }
                    }
                }
            }

            let mut procs = Vec::new();
            if let Some(f) = syms.get_procs_v3 {
                let mut count: c_uint = 16;
                let mut arr = [NvmlProcessInfoV2::default(); 16];
                if unsafe { f(h, &mut count, arr.as_mut_ptr()) } == 0 {
                    for item in arr.iter().take((count as usize).min(16)) {
                        let used = if item.used_gpu_memory > (1u64 << 60) {
                            0
                        } else {
                            item.used_gpu_memory
                        };
                        procs.push(GpuProcess {
                            pid: item.pid,
                            name: proc_comm(item.pid),
                            used_bytes: used,
                        });
                    }
                    procs.sort_by(|a, b| b.used_bytes.cmp(&a.used_bytes));
                }
            }

            out.push(GpuSample {
                index: dev.index,
                name: dev.name.clone(),
                short: dev.short.clone(),
                util_gpu,
                util_mem_bw,
                mem_used,
                mem_total,
                temp_c,
                power_w,
                power_limit_w,
                sm_clk_mhz,
                sm_max_mhz,
                mem_clk_mhz,
                mem_max_mhz,
                pstate,
                fan_pct,
                pcie_tx_kbs,
                pcie_rx_kbs,
                throttle,
                procs,
            });
        }
        out
    }
}

impl Drop for NvmlReader {
    fn drop(&mut self) {
        if let Some(syms) = &self.syms {
            unsafe {
                let _ = (syms.shutdown)();
            }
        }
        if !self.lib_handle.is_null() {
            unsafe {
                libc::dlclose(self.lib_handle);
            }
        }
    }
}

fn proc_comm(pid: u32) -> String {
    fs::read_to_string(format!("/proc/{}/comm", pid))
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| format!("pid:{}", pid))
}

/// Condense verbose NVIDIA product strings into a 4-6 character callsign.
pub fn short_gpu_name(raw: &str, index: usize) -> String {
    let upper = raw.trim().to_ascii_uppercase();
    let tokens: Vec<&str> = upper.split_whitespace().collect();

    // Datacenter / Grace-Blackwell / Hopper / Ampere model codes
    for &tok in &tokens {
        let is_dc = matches!(tok, "L40S" | "L40" | "L4" | "T4" | "V100")
            || (tok.starts_with("GB") && tok.len() >= 4 && tok[2..].chars().all(|c| c.is_ascii_digit()))
            || ((tok.starts_with('B') || tok.starts_with('H') || tok.starts_with('A'))
                && tok.len() == 4
                && tok[1..].chars().all(|c| c.is_ascii_digit()));
        if is_dc {
            return tok.to_string();
        }
    }

    // RTX PRO 6000 / 5000 / 4000 -> PRO6K
    for w in tokens.windows(3) {
        if w[0] == "RTX"
            && w[1] == "PRO"
            && w[2].len() == 4
            && w[2].ends_with("000")
            && let Some(d) = w[2].chars().next().filter(|c| c.is_ascii_digit())
        {
            return format!("PRO{}K", d);
        }
    }

    // RTX A6000 -> A6K, RTX 6000 -> RTX6K, RTX 4090 / 5090 [Ti/SUPER] -> 4090 / 4090Ti
    for i in 0..tokens.len() {
        if (tokens[i] == "RTX" || tokens[i] == "GTX") && i + 1 < tokens.len() {
            let next = tokens[i + 1];
            if next.starts_with('A')
                && next.len() == 5
                && next.ends_with("000")
                && let Some(d) = next.chars().nth(1).filter(|c| c.is_ascii_digit())
            {
                return format!("A{}K", d);
            }
            if next.len() == 4 && next.ends_with("000") && next.chars().all(|c| c.is_ascii_digit())
            {
                return format!("RTX{}K", &next[..1]);
            }
            if next.len() == 4 && next.chars().all(|c| c.is_ascii_digit()) {
                let suffix = match tokens.get(i + 2).copied() {
                    Some("TI") => "Ti",
                    Some("SUPER") => "S",
                    _ => "",
                };
                return format!("{}{}", next, suffix);
            }
        }
    }

    let ignore = [
        "NVIDIA",
        "GEFORCE",
        "TESLA",
        "QUADRO",
        "WORKSTATION",
        "EDITION",
        "BLACKWELL",
        "MAX-Q",
        "LAPTOP",
        "GPU",
    ];
    for &tok in &tokens {
        if !ignore.contains(&tok) {
            return tok.chars().take(6).collect();
        }
    }
    format!("GPU{}", index)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gpu_callsigns_cover_workstation_datacenter_and_consumer() {
        assert_eq!(
            short_gpu_name("NVIDIA RTX PRO 6000 Blackwell Max-Q Workstation Edition", 0),
            "PRO6K"
        );
        assert_eq!(short_gpu_name("NVIDIA GB300", 1), "GB300");
        assert_eq!(short_gpu_name("NVIDIA GB10", 0), "GB10");
        assert_eq!(short_gpu_name("NVIDIA H100 80GB HBM3", 0), "H100");
        assert_eq!(short_gpu_name("NVIDIA GeForce RTX 4090", 0), "4090");
        assert_eq!(short_gpu_name("NVIDIA GeForce RTX 3090 Ti", 0), "3090Ti");
    }
}
