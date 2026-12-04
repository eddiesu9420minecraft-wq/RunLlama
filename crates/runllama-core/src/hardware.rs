//! Hardware monitoring. Every number comes from an OS or vendor API:
//!
//! * CPU / RAM / process RSS: `sysinfo`
//! * GPU utilisation, temperature, power: NVML (NVIDIA only)
//! * Dedicated vs shared GPU memory (per adapter and per process): Windows
//!   performance counters (`GPU Adapter Memory`, `GPU Process Memory`), with
//!   adapter names and capacities from DXGI.
//!
//! A value that cannot be read is reported as `None`, never guessed.

use nvml_wrapper::enum_wrappers::device::TemperatureSensor;
use nvml_wrapper::Nvml;
use serde::{Deserialize, Serialize};
use sysinfo::{Pid, ProcessesToUpdate, System};

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct GpuInfo {
    pub name: String,
    pub vendor: String,
    /// Physical (dedicated) video memory in bytes.
    pub dedicated_total: u64,
    /// System RAM the OS allows the adapter to borrow. This is *not* VRAM.
    pub shared_total: u64,
    pub dedicated_used: Option<u64>,
    pub shared_used: Option<u64>,
    /// Memory in use / total as the GPU driver reports it (NVML). This is what
    /// CUDA sees as available and can differ from the OS counters above.
    pub driver_used: Option<u64>,
    pub driver_total: Option<u64>,
    pub util_percent: Option<f32>,
    pub temp_c: Option<f32>,
    pub power_w: Option<f32>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ProcUsage {
    pub pid: u32,
    pub rss: u64,
    /// Percent of total CPU capacity (all cores = 100).
    pub cpu_percent: f32,
    pub gpu_dedicated: Option<u64>,
    pub gpu_shared: Option<u64>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Snapshot {
    pub ts_ms: u64,
    pub cpu_name: String,
    pub cpu_threads: usize,
    pub cpu_percent: f32,
    pub ram_total: u64,
    pub ram_used: u64,
    pub ram_available: u64,
    pub gpus: Vec<GpuInfo>,
    pub process: Option<ProcUsage>,
}

impl Snapshot {
    /// The adapter inference most likely runs on: the one with the most dedicated memory.
    pub fn primary_gpu(&self) -> Option<&GpuInfo> {
        self.gpus.iter().max_by_key(|g| g.dedicated_total)
    }
}

pub struct Monitor {
    sys: System,
    nvml: Option<Nvml>,
    #[cfg(windows)]
    win: Option<win::GpuCounters>,
}

impl Default for Monitor {
    fn default() -> Self {
        Self::new()
    }
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

impl Monitor {
    pub fn new() -> Self {
        let mut sys = System::new();
        sys.refresh_cpu_all();
        sys.refresh_memory();
        Self {
            sys,
            nvml: Nvml::init().ok(),
            #[cfg(windows)]
            win: win::GpuCounters::new(),
        }
    }

    pub fn snapshot(&mut self, pid: Option<u32>) -> Snapshot {
        self.sys.refresh_cpu_usage();
        self.sys.refresh_memory();
        let threads = self.sys.cpus().len().max(1);
        let mut snap = Snapshot {
            ts_ms: now_ms(),
            cpu_name: self
                .sys
                .cpus()
                .first()
                .map(|c| c.brand().trim().to_string())
                .unwrap_or_default(),
            cpu_threads: threads,
            cpu_percent: self.sys.global_cpu_usage(),
            ram_total: self.sys.total_memory(),
            ram_used: self.sys.used_memory(),
            ram_available: self.sys.available_memory(),
            gpus: Vec::new(),
            process: None,
        };

        #[cfg(windows)]
        let mut proc_gpu: (Option<u64>, Option<u64>) = (None, None);
        #[cfg(not(windows))]
        let proc_gpu: (Option<u64>, Option<u64>) = (None, None);

        #[cfg(windows)]
        if let Some(w) = self.win.as_mut() {
            let (gpus, pg) = w.read(pid);
            snap.gpus = gpus;
            proc_gpu = pg;
        }

        // NVML: utilisation / temperature / power, and memory when the OS
        // counters are unavailable (e.g. Linux).
        if let Some(nvml) = &self.nvml {
            let count = nvml.device_count().unwrap_or(0);
            for i in 0..count {
                let Ok(dev) = nvml.device_by_index(i) else { continue };
                let name = dev.name().unwrap_or_default();
                let util = dev.utilization_rates().ok().map(|u| u.gpu as f32);
                let temp = dev.temperature(TemperatureSensor::Gpu).ok().map(|t| t as f32);
                let power = dev.power_usage().ok().map(|mw| mw as f32 / 1000.0);
                let mem = dev.memory_info().ok();
                let slot = snap
                    .gpus
                    .iter_mut()
                    .find(|g| g.vendor == "NVIDIA" && (g.name == name || g.util_percent.is_none()));
                match slot {
                    Some(g) => {
                        g.util_percent = util;
                        g.temp_c = temp;
                        g.power_w = power;
                        g.driver_used = mem.as_ref().map(|m| m.used);
                        g.driver_total = mem.as_ref().map(|m| m.total);
                        if g.dedicated_used.is_none() {
                            g.dedicated_used = mem.as_ref().map(|m| m.used);
                        }
                    }
                    None => snap.gpus.push(GpuInfo {
                        name,
                        vendor: "NVIDIA".into(),
                        dedicated_total: mem.as_ref().map(|m| m.total).unwrap_or(0),
                        shared_total: 0,
                        dedicated_used: mem.as_ref().map(|m| m.used),
                        shared_used: None,
                        driver_used: mem.as_ref().map(|m| m.used),
                        driver_total: mem.as_ref().map(|m| m.total),
                        util_percent: util,
                        temp_c: temp,
                        power_w: power,
                    }),
                }
            }
        }

        if let Some(pid) = pid {
            let spid = Pid::from_u32(pid);
            self.sys.refresh_processes(ProcessesToUpdate::Some(&[spid]), true);
            if let Some(p) = self.sys.process(spid) {
                snap.process = Some(ProcUsage {
                    pid,
                    rss: p.memory(),
                    cpu_percent: p.cpu_usage() / threads as f32,
                    gpu_dedicated: proc_gpu.0,
                    gpu_shared: proc_gpu.1,
                });
            }
        }
        snap
    }

    /// Kills `pid` only if its process name contains `expected_name`.
    /// Returns true when a process was killed.
    pub fn kill_if_named(&mut self, pid: u32, expected_name: &str) -> bool {
        let spid = Pid::from_u32(pid);
        self.sys.refresh_processes(ProcessesToUpdate::Some(&[spid]), true);
        match self.sys.process(spid) {
            Some(p) if p.name().to_string_lossy().to_lowercase().contains(expected_name) => p.kill(),
            _ => false,
        }
    }

    /// Name of a running process, used to verify a stale PID before killing it.
    pub fn process_name(&mut self, pid: u32) -> Option<String> {
        let spid = Pid::from_u32(pid);
        self.sys.refresh_processes(ProcessesToUpdate::Some(&[spid]), true);
        self.sys.process(spid).map(|p| p.name().to_string_lossy().into_owned())
    }
}

#[cfg(windows)]
mod win {
    use super::GpuInfo;
    use std::ffi::c_void;
    use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory1, IDXGIFactory1};

    type Handle = *mut c_void;
    const PDH_FMT_LARGE: u32 = 0x0000_0400;
    const PDH_MORE_DATA: u32 = 0x8000_07D2;

    #[link(name = "pdh")]
    extern "system" {
        fn PdhOpenQueryW(source: *const u16, user: usize, query: *mut Handle) -> u32;
        fn PdhAddEnglishCounterW(query: Handle, path: *const u16, user: usize, counter: *mut Handle) -> u32;
        fn PdhCollectQueryData(query: Handle) -> u32;
        fn PdhGetFormattedCounterArrayW(counter: Handle, format: u32, size: *mut u32, count: *mut u32, items: *mut Item) -> u32;
        fn PdhCloseQuery(query: Handle) -> u32;
    }

    #[repr(C)]
    struct Value {
        status: u32,
        large: i64,
    }

    #[repr(C)]
    struct Item {
        name: *const u16,
        value: Value,
    }

    struct Adapter {
        /// `luid_0xHHHHHHHH_0xLLLLLLLL` as used in counter instance names.
        luid_key: String,
        name: String,
        vendor: String,
        dedicated_total: u64,
        shared_total: u64,
    }

    pub struct GpuCounters {
        query: Handle,
        adapter_dedicated: Handle,
        adapter_shared: Handle,
        process_dedicated: Handle,
        process_shared: Handle,
        adapters: Vec<Adapter>,
    }

    // The PDH handles are only used behind `&mut self`.
    unsafe impl Send for GpuCounters {}

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    fn enum_adapters() -> Vec<Adapter> {
        let mut out: Vec<Adapter> = Vec::new();
        unsafe {
            let Ok(factory) = CreateDXGIFactory1::<IDXGIFactory1>() else { return out };
            let mut i = 0;
            while let Ok(adapter) = factory.EnumAdapters1(i) {
                i += 1;
                let Ok(desc) = adapter.GetDesc1() else { continue };
                const SOFTWARE: u32 = 2;
                if desc.Flags & SOFTWARE != 0 {
                    continue;
                }
                let len = desc.Description.iter().position(|&c| c == 0).unwrap_or(desc.Description.len());
                let name = String::from_utf16_lossy(&desc.Description[..len]);
                let luid_key = format!(
                    "luid_0x{:08x}_0x{:08x}",
                    desc.AdapterLuid.HighPart as u32, desc.AdapterLuid.LowPart
                );
                if out.iter().any(|a| a.luid_key == luid_key) {
                    continue;
                }
                let vendor = match desc.VendorId {
                    0x10DE => "NVIDIA",
                    0x1002 | 0x1022 => "AMD",
                    0x8086 => "Intel",
                    _ => "Other",
                };
                out.push(Adapter {
                    luid_key,
                    name,
                    vendor: vendor.to_string(),
                    dedicated_total: desc.DedicatedVideoMemory as u64,
                    shared_total: desc.SharedSystemMemory as u64,
                });
            }
        }
        out
    }

    impl GpuCounters {
        pub fn new() -> Option<Self> {
            let adapters = enum_adapters();
            unsafe {
                let mut query: Handle = std::ptr::null_mut();
                if PdhOpenQueryW(std::ptr::null(), 0, &mut query) != 0 {
                    return None;
                }
                let add = |path: &str| -> Handle {
                    let mut h: Handle = std::ptr::null_mut();
                    let w = wide(path);
                    if PdhAddEnglishCounterW(query, w.as_ptr(), 0, &mut h) != 0 {
                        return std::ptr::null_mut();
                    }
                    h
                };
                let me = Self {
                    query,
                    adapter_dedicated: add("\\GPU Adapter Memory(*)\\Dedicated Usage"),
                    adapter_shared: add("\\GPU Adapter Memory(*)\\Shared Usage"),
                    process_dedicated: add("\\GPU Process Memory(*)\\Dedicated Usage"),
                    process_shared: add("\\GPU Process Memory(*)\\Shared Usage"),
                    adapters,
                };
                PdhCollectQueryData(me.query);
                Some(me)
            }
        }

        fn read_counter(counter: Handle) -> Vec<(String, u64)> {
            let mut out = Vec::new();
            if counter.is_null() {
                return out;
            }
            unsafe {
                let mut size: u32 = 0;
                let mut count: u32 = 0;
                let st = PdhGetFormattedCounterArrayW(counter, PDH_FMT_LARGE, &mut size, &mut count, std::ptr::null_mut());
                if st != PDH_MORE_DATA || size == 0 {
                    return out;
                }
                // u64 backing store keeps the buffer aligned for `Item`.
                let mut buf = vec![0u64; size as usize / 8 + 2];
                let items = buf.as_mut_ptr() as *mut Item;
                let mut size2 = (buf.len() * 8) as u32;
                if PdhGetFormattedCounterArrayW(counter, PDH_FMT_LARGE, &mut size2, &mut count, items) != 0 {
                    return out;
                }
                for i in 0..count as usize {
                    let item = &*items.add(i);
                    if item.name.is_null() {
                        continue;
                    }
                    let mut len = 0usize;
                    while *item.name.add(len) != 0 {
                        len += 1;
                    }
                    let name = String::from_utf16_lossy(std::slice::from_raw_parts(item.name, len)).to_lowercase();
                    out.push((name, item.value.large.max(0) as u64));
                }
            }
            out
        }

        /// Returns per-adapter info and `(dedicated, shared)` bytes used by `pid`.
        pub fn read(&mut self, pid: Option<u32>) -> (Vec<GpuInfo>, (Option<u64>, Option<u64>)) {
            unsafe {
                PdhCollectQueryData(self.query);
            }
            let ad = Self::read_counter(self.adapter_dedicated);
            let ash = Self::read_counter(self.adapter_shared);
            let sum = |rows: &[(String, u64)], key: &str| -> Option<u64> {
                let mut found = false;
                let mut total = 0u64;
                for (n, v) in rows {
                    if n.starts_with(key) {
                        found = true;
                        total += v;
                    }
                }
                found.then_some(total)
            };
            let gpus = self
                .adapters
                .iter()
                .map(|a| GpuInfo {
                    name: a.name.clone(),
                    vendor: a.vendor.clone(),
                    dedicated_total: a.dedicated_total,
                    shared_total: a.shared_total,
                    dedicated_used: sum(&ad, &a.luid_key),
                    shared_used: sum(&ash, &a.luid_key),
                    driver_used: None,
                    driver_total: None,
                    util_percent: None,
                    temp_c: None,
                    power_w: None,
                })
                .collect();

            let mut proc = (None, None);
            if let Some(pid) = pid {
                let key = format!("pid_{pid}_");
                proc.0 = sum(&Self::read_counter(self.process_dedicated), &key);
                proc.1 = sum(&Self::read_counter(self.process_shared), &key);
            }
            (gpus, proc)
        }
    }

    impl Drop for GpuCounters {
        fn drop(&mut self) {
            unsafe {
                PdhCloseQuery(self.query);
            }
        }
    }
}
