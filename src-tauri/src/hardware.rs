//! 硬件监控：Windows 原生 GPU 指标（PDH + DXGI，适配 NVIDIA / AMD / Intel 等 WDDM 显卡）
//! + 本机 CPU / RAM 使用率。
//!
//! 设计要点（2.9.1 起替代原「只依赖 nvidia-smi」的方案）：
//! - GPU 利用率：Windows 性能计数器 `\GPU Engine(*)\Utilization Percentage`（PDH，经
//!   `PdhAddEnglishCounterW` + `PdhGetFormattedCounterArrayW` 读取；按进程实例求和到各引擎后取最大引擎，
//!   与任务管理器展示口径一致）；不依赖厂商命令行工具。
//! - 显存：`\GPU Adapter Memory(*)\Dedicated Usage`（系统级已用显存）+ DXGI `IDXGIAdapter1::GetDesc1`
//!   的 `DedicatedVideoMemory`（总显存）；DXGI 同时给出厂商 ID 与 LUID，用于把 PDH 实例精确对齐到所选显卡。
//! - 温度 / 功耗：Windows 没有跨厂商的统一标准接口，仅在所选显卡为 NVIDIA 且 `nvidia-smi` 可用时作为
//!   附加信息补充；`nvidia-smi` 不可用或非 NVIDIA 显卡完全不影响 GPU 利用率 / 显存读数。
//! - CPU：Windows `GetSystemTimes` 两次采样差值（首次调用阻塞约 80ms 取第二次样本，后续复用上次样本）。
//! - RAM：Windows `GlobalMemoryStatusEx` 物理内存总量 / 可用量。

use std::time::{Duration, Instant};

use serde::Serialize;

use crate::process::run_capture;

const GPU_CACHE_TTL: Duration = Duration::from_millis(700);
const NVIDIA_QUERY_TIMEOUT: Duration = Duration::from_secs(4);
/// 2.9.2 追加优化：nvidia-smi 只补充温度 / 功耗，独立缓存 12 秒，避免前端 3 秒轮询反复启动子进程。
const NVIDIA_EXTRA_CACHE_TTL: Duration = Duration::from_secs(12);
const VENDOR_NVIDIA: u32 = 0x10DE;
const VENDOR_INTEL: u32 = 0x8086;
const VENDOR_AMD: u32 = 0x1002;

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HwGpu {
    pub ok: bool,
    pub device: u32,
    pub util: Option<f64>,
    pub mem_used_gb: Option<f64>,
    pub mem_total_gb: Option<f64>,
    pub temp: Option<f64>,
    pub power: Option<f64>,
    pub power_limit: Option<f64>,
}

impl HwGpu {
    fn unavailable(device: u32) -> Self {
        Self {
            ok: false,
            device,
            util: None,
            mem_used_gb: None,
            mem_total_gb: None,
            temp: None,
            power: None,
            power_limit: None,
        }
    }
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HwCpu {
    pub pct: Option<f64>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HwRam {
    pub used_gb: f64,
    pub total_gb: f64,
    pub pct: f64,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HwSnapshot {
    pub ok: bool,
    pub gpu: HwGpu,
    pub cpu: HwCpu,
    pub ram: HwRam,
}

// 缓存键：设备索引 + 后端类别（0 auto / 1 cuda / 2 xpu / 3 rocm / 4 other / 5 cpu）
static GPU_CACHE: std::sync::Mutex<Option<(Instant, u32, u8, HwGpu)>> = std::sync::Mutex::new(None);
/// nvidia-smi 补充指标（温度 / 功耗）独立缓存：与 700ms 的原生 GPU 缓存分离，避免每 3 秒轮询都启动 nvidia-smi。
static NVIDIA_EXTRA_CACHE: std::sync::Mutex<Option<(Instant, u32, u8, HwGpu)>> = std::sync::Mutex::new(None);
/// nvidia-smi 查询失败后的短冷却（同设备 / 同后端 12 秒内不重复冷启动子进程，避免每个轮询周期都阻塞到超时）。
static NVIDIA_EXTRA_FAIL: std::sync::Mutex<Option<(Instant, u32, u8)>> = std::sync::Mutex::new(None);
#[cfg(windows)]
static CPU_LAST: std::sync::Mutex<Option<(u64, u64, u64)>> = std::sync::Mutex::new(None);
#[cfg(windows)]
static NATIVE_GPU: std::sync::Mutex<Option<win::NativeGpu>> = std::sync::Mutex::new(None);

fn round1(v: f64) -> f64 {
    (v * 10.0).round() / 10.0
}

fn round2(v: f64) -> f64 {
    (v * 100.0).round() / 100.0
}

fn parse_metric(s: &str) -> Option<f64> {
    let v = s.trim().parse::<f64>().ok()?;
    if v.is_finite() {
        Some(v)
    } else {
        None
    }
}

/// 解析 `nvidia-smi --format=csv,noheader,nounits` 的首行输出。
/// 字段顺序：utilization.gpu, memory.used(MiB), memory.total(MiB), temperature.gpu, power.draw, power.limit。
pub fn parse_nvidia_smi_output(stdout: &str, device: u32) -> Option<HwGpu> {
    let line = stdout.lines().map(str::trim).find(|l| !l.is_empty())?;
    let parts: Vec<&str> = line.split(',').map(str::trim).collect();
    if parts.len() < 4 {
        return None;
    }
    let util = parse_metric(parts[0]);
    let mem_used_mib = parse_metric(parts[1]);
    let mem_total_mib = parse_metric(parts[2]);
    let temp = parse_metric(parts[3]);
    let power = parts.get(4).and_then(|s| parse_metric(s));
    let power_limit = parts.get(5).and_then(|s| parse_metric(s));
    if util.is_none() && mem_used_mib.is_none() && mem_total_mib.is_none() {
        return None;
    }
    Some(HwGpu {
        ok: true,
        device,
        util,
        mem_used_gb: mem_used_mib.map(|m| round2(m / 1024.0)),
        mem_total_gb: mem_total_mib.map(|m| round1(m / 1024.0)),
        temp,
        power,
        power_limit,
    })
}

/// 由两次 `GetSystemTimes` 采样（idle, kernel, user）计算 CPU 使用率百分比。
/// Windows 的 kernel time 包含 idle time，因此总时间为 kernel + user。
pub fn cpu_pct_from_times(prev: (u64, u64, u64), cur: (u64, u64, u64)) -> Option<f64> {
    let idle_d = cur.0.saturating_sub(prev.0);
    let kern_d = cur.1.saturating_sub(prev.1);
    let user_d = cur.2.saturating_sub(prev.2);
    let total = kern_d.saturating_add(user_d);
    if total == 0 {
        return Some(0.0);
    }
    let busy = total.saturating_sub(idle_d);
    Some(round1((busy as f64 * 100.0 / total as f64).clamp(0.0, 100.0)))
}

/// 由字节数计算已用 / 总量（GB，保留 1 位小数）与使用率（保留 1 位小数）。
pub fn ram_from_bytes(total_bytes: u64, avail_bytes: u64) -> HwRam {
    if total_bytes == 0 {
        return HwRam {
            used_gb: 0.0,
            total_gb: 0.0,
            pct: 0.0,
        };
    }
    let total_gb = round1(total_bytes as f64 / 1024.0 / 1024.0 / 1024.0);
    let avail_gb = round1(avail_bytes.min(total_bytes) as f64 / 1024.0 / 1024.0 / 1024.0);
    let used_gb = round1((total_gb - avail_gb).max(0.0));
    let pct = round1((used_gb * 100.0 / total_gb).clamp(0.0, 100.0));
    HwRam {
        used_gb,
        total_gb,
        pct,
    }
}

/// 计算某块适配器（LUID 前缀）的 GPU 利用率：
/// `\GPU Engine(*)\Utilization Percentage` 的每个实例对应「进程 × 引擎」，先把同一引擎（`_phys_..._eng_...`
/// 之后的实例后缀）下各进程的值相加，再取所有引擎中的最大值（上限 100），与 Windows 任务管理器口径一致。
pub fn aggregate_gpu_util(items: &[(String, f64)], luid_tag: &str) -> Option<f64> {
    let needle = format!("{}_", luid_tag.to_ascii_lowercase());
    let mut by_engine: std::collections::HashMap<String, f64> = std::collections::HashMap::new();
    let mut any = false;
    for (name, value) in items {
        let lower = name.to_ascii_lowercase();
        if !lower.contains(&needle) || !value.is_finite() {
            continue;
        }
        any = true;
        let key = match lower.find("_phys_") {
            Some(pos) => lower[pos..].to_string(),
            None => lower.clone(),
        };
        *by_engine.entry(key).or_insert(0.0) += value.max(0.0);
    }
    if !any {
        return None;
    }
    let max_v = by_engine
        .values()
        .cloned()
        .fold(0.0_f64, f64::max)
        .clamp(0.0, 100.0);
    Some(round1(max_v))
}

/// 从 `\GPU Adapter Memory(*)\Dedicated Usage` 中取出指定适配器（LUID）的已用专用显存（字节）。
pub fn adapter_dedicated_usage_bytes(items: &[(String, f64)], luid_tag: &str) -> Option<u64> {
    let needle = format!("{}_", luid_tag.to_ascii_lowercase());
    for (name, value) in items {
        if name.to_ascii_lowercase().contains(&needle) && value.is_finite() && *value >= 0.0 {
            return Some(*value as u64);
        }
    }
    None
}

/// 由后端选择同厂商显卡的优先级（NVIDIA / Intel / AMD），未知后端返回 None（按显存最大选择）。
pub fn preferred_vendor(backend: Option<&str>) -> Option<u32> {
    match backend.map(|s| s.trim().to_ascii_lowercase()).as_deref() {
        Some("cuda") => Some(VENDOR_NVIDIA),
        Some("xpu") => Some(VENDOR_INTEL),
        Some("rocm") => Some(VENDOR_AMD),
        _ => None,
    }
}

fn backend_cache_key(backend: Option<&str>) -> u8 {
    match backend.map(|s| s.trim().to_ascii_lowercase()).as_deref() {
        Some("cuda") => 1,
        Some("xpu") => 2,
        Some("rocm") => 3,
        Some("other") => 4,
        Some("cpu") => 5,
        _ => 0,
    }
}

fn allows_nvidia_smi(backend: Option<&str>) -> bool {
    !matches!(
        backend.map(|s| s.trim().to_ascii_lowercase()).as_deref(),
        Some("xpu") | Some("rocm") | Some("other") | Some("cpu")
    )
}

#[cfg(windows)]
mod win {
    use std::mem::size_of;

    use windows::Win32::Graphics::Dxgi::{
        CreateDXGIFactory1, IDXGIFactory1, DXGI_ADAPTER_FLAG_SOFTWARE,
    };
    use windows_sys::Win32::Foundation::FILETIME;
    use windows_sys::Win32::System::Performance::{
        PdhAddEnglishCounterW, PdhCloseQuery, PdhCollectQueryData, PdhGetFormattedCounterArrayW,
        PdhOpenQueryW, PDH_CSTATUS_NEW_DATA, PDH_CSTATUS_VALID_DATA, PDH_FMT_COUNTERVALUE_ITEM_W,
        PDH_FMT_DOUBLE, PDH_MORE_DATA,
    };
    use windows_sys::Win32::System::SystemInformation::{
        GlobalMemoryStatusEx, MEMORYSTATUSEX,
    };
    use windows_sys::Win32::System::Threading::GetSystemTimes;

    use super::{preferred_vendor, HwGpu};

    const GPU_UTIL_COUNTER: &str = "\\GPU Engine(*)\\Utilization Percentage";
    const GPU_MEM_COUNTER: &str = "\\GPU Adapter Memory(*)\\Dedicated Usage";

    fn filetime_to_u64(ft: FILETIME) -> u64 {
        ((ft.dwHighDateTime as u64) << 32) | (ft.dwLowDateTime as u64)
    }

    pub fn system_times() -> Option<(u64, u64, u64)> {
        let mut idle = FILETIME {
            dwLowDateTime: 0,
            dwHighDateTime: 0,
        };
        let mut kernel = FILETIME {
            dwLowDateTime: 0,
            dwHighDateTime: 0,
        };
        let mut user = FILETIME {
            dwLowDateTime: 0,
            dwHighDateTime: 0,
        };
        let ok = unsafe { GetSystemTimes(&mut idle, &mut kernel, &mut user) };
        if ok == 0 {
            return None;
        }
        Some((
            filetime_to_u64(idle),
            filetime_to_u64(kernel),
            filetime_to_u64(user),
        ))
    }

    pub fn memory_status() -> Option<(u64, u64)> {
        let mut status: MEMORYSTATUSEX = unsafe { std::mem::zeroed() };
        status.dwLength = size_of::<MEMORYSTATUSEX>() as u32;
        let ok = unsafe { GlobalMemoryStatusEx(&mut status) };
        if ok == 0 {
            return None;
        }
        Some((status.ullTotalPhys, status.ullAvailPhys))
    }

    #[derive(Clone, Debug)]
    pub struct AdapterInfo {
        pub vendor_id: u32,
        pub vram_bytes: u64,
        pub luid_tag: String,
    }

    pub struct PdhGpu {
        query: isize,
        util_counter: isize,
        mem_counter: isize,
    }

    impl Drop for PdhGpu {
        fn drop(&mut self) {
            unsafe {
                PdhCloseQuery(self.query);
            }
        }
    }

    pub struct NativeGpu {
        pub adapters: Vec<AdapterInfo>,
        pub pdh: Option<PdhGpu>,
        pub primed: bool,
    }

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    unsafe fn pdh_open_counter(query: isize, path: &str) -> Option<isize> {
        let w = wide(path);
        let mut counter: isize = 0;
        let status = PdhAddEnglishCounterW(query, w.as_ptr(), 0, &mut counter);
        if status == 0 && counter != 0 {
            Some(counter)
        } else {
            None
        }
    }

    unsafe fn pdh_read_array(counter: isize) -> Vec<(String, f64)> {
        if counter == 0 {
            return Vec::new();
        }
        for _attempt in 0..2 {
            let mut size: u32 = 0;
            let mut count: u32 = 0;
            let status = PdhGetFormattedCounterArrayW(
                counter,
                PDH_FMT_DOUBLE,
                &mut size,
                &mut count,
                std::ptr::null_mut(),
            );
            if status != PDH_MORE_DATA && status != 0 {
                return Vec::new();
            }
            if size == 0 || count == 0 {
                return Vec::new();
            }
            let words = (size as usize).div_ceil(8).max(1);
            let mut buf: Vec<u64> = vec![0; words];
            let mut size2 = size;
            let mut count2 = count;
            let status2 = PdhGetFormattedCounterArrayW(
                counter,
                PDH_FMT_DOUBLE,
                &mut size2,
                &mut count2,
                buf.as_mut_ptr() as *mut PDH_FMT_COUNTERVALUE_ITEM_W,
            );
            if status2 == PDH_MORE_DATA {
                continue;
            }
            if status2 != 0 {
                return Vec::new();
            }
            let mut out = Vec::with_capacity(count2 as usize);
            let items = buf.as_ptr() as *const PDH_FMT_COUNTERVALUE_ITEM_W;
            for i in 0..count2 as usize {
                let item = &*items.add(i);
                if item.FmtValue.CStatus != PDH_CSTATUS_VALID_DATA
                    && item.FmtValue.CStatus != PDH_CSTATUS_NEW_DATA
                {
                    continue;
                }
                let value = item.FmtValue.Anonymous.doubleValue;
                if !value.is_finite() {
                    continue;
                }
                let mut len = 0usize;
                if !item.szName.is_null() {
                    while len < 1024 && *item.szName.add(len) != 0 {
                        len += 1;
                    }
                    let name = String::from_utf16_lossy(std::slice::from_raw_parts(
                        item.szName,
                        len,
                    ));
                    out.push((name, value));
                }
            }
            return out;
        }
        Vec::new()
    }

    unsafe fn enumerate_adapters() -> Vec<AdapterInfo> {
        let factory: IDXGIFactory1 = match CreateDXGIFactory1() {
            Ok(f) => f,
            Err(_) => return Vec::new(),
        };
        let mut out = Vec::new();
        let mut index = 0u32;
        loop {
            let adapter = match factory.EnumAdapters1(index) {
                Ok(a) => a,
                Err(_) => break,
            };
            index += 1;
            if index > 64 {
                break;
            }
            let desc = match adapter.GetDesc1() {
                Ok(d) => d,
                Err(_) => continue,
            };
            if (desc.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32) != 0 {
                continue;
            }
            let luid_tag = format!(
                "luid_0x{:08x}_0x{:08x}",
                desc.AdapterLuid.HighPart as u32, desc.AdapterLuid.LowPart
            );
            out.push(AdapterInfo {
                vendor_id: desc.VendorId,
                vram_bytes: desc.DedicatedVideoMemory as u64,
                luid_tag,
            });
        }
        // 按专用显存从大到小排序：默认 device 0 即显存最大的主显卡（双显卡笔记本优先独显）。
        out.sort_by(|a, b| b.vram_bytes.cmp(&a.vram_bytes));
        out
    }

    pub fn init_native_gpu() -> Option<NativeGpu> {
        let adapters = unsafe { enumerate_adapters() };
        if adapters.is_empty() {
            return None;
        }
        let pdh = unsafe {
            let mut query: isize = 0;
            if PdhOpenQueryW(std::ptr::null(), 0, &mut query) != 0 || query == 0 {
                None
            } else {
                let util = pdh_open_counter(query, GPU_UTIL_COUNTER);
                let mem = pdh_open_counter(query, GPU_MEM_COUNTER);
                match (util, mem) {
                    (Some(util_counter), Some(mem_counter)) => Some(PdhGpu {
                        query,
                        util_counter,
                        mem_counter,
                    }),
                    _ => {
                        PdhCloseQuery(query);
                        None
                    }
                }
            }
        };
        Some(NativeGpu {
            adapters,
            pdh,
            primed: false,
        })
    }

    fn select_adapter<'a>(
        adapters: &'a [AdapterInfo],
        device: Option<u32>,
        backend: Option<&str>,
    ) -> Option<&'a AdapterInfo> {
        if adapters.is_empty() {
            return None;
        }
        let pref = preferred_vendor(backend);
        let mut candidates: Vec<&AdapterInfo> = match pref {
            Some(v) => {
                let matched: Vec<&AdapterInfo> =
                    adapters.iter().filter(|a| a.vendor_id == v).collect();
                if matched.is_empty() {
                    adapters.iter().collect()
                } else {
                    matched
                }
            }
            None => adapters.iter().collect(),
        };
        candidates.sort_by(|a, b| b.vram_bytes.cmp(&a.vram_bytes));
        let idx = device.unwrap_or(0) as usize;
        candidates.get(idx).copied().or_else(|| candidates.first().copied())
    }

    fn mem_gb(bytes: u64) -> f64 {
        (bytes as f64 / 1024.0 / 1024.0 / 1024.0 * 100.0).round() / 100.0
    }

    /// 采样一次原生 GPU 指标，返回 (HwGpu, 厂商 ID)。
    pub fn sample_native_gpu(
        device: Option<u32>,
        backend: Option<&str>,
    ) -> Option<(HwGpu, u32)> {
        let mut guard = super::NATIVE_GPU
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if guard.is_none() {
            *guard = init_native_gpu();
        }
        let state = guard.as_mut()?;
        let adapter = select_adapter(&state.adapters, device, backend)?.clone();
        let dev_index = device.unwrap_or(0);

        let mut util = None;
        let mut mem_used_bytes = None;
        if let Some(pdh) = &state.pdh {
            unsafe {
                if !state.primed {
                    PdhCollectQueryData(pdh.query);
                    // 首次采样先建立基线，等待约 120ms 再收一次，避免首屏一直是 0%。
                    std::thread::sleep(std::time::Duration::from_millis(120));
                    PdhCollectQueryData(pdh.query);
                    state.primed = true;
                } else {
                    PdhCollectQueryData(pdh.query);
                }
        let util_items = pdh_read_array(pdh.util_counter);
        if let Some(v) = super::aggregate_gpu_util(&util_items, &adapter.luid_tag) {
            util = Some(v);
        }
        let mem_items = pdh_read_array(pdh.mem_counter);
        if let Some(bytes) =
            super::adapter_dedicated_usage_bytes(&mem_items, &adapter.luid_tag)
        {
            mem_used_bytes = Some(bytes);
        }
            }
        }
        let total_gb = round_gb(adapter.vram_bytes);
        let gpu = HwGpu {
            ok: true,
            device: dev_index,
            util,
            mem_used_gb: mem_used_bytes.map(mem_gb),
            mem_total_gb: if total_gb > 0.0 { Some(total_gb) } else { None },
            temp: None,
            power: None,
            power_limit: None,
        };
        Some((gpu, adapter.vendor_id))
    }

    fn round_gb(bytes: u64) -> f64 {
        (bytes as f64 / 1024.0 / 1024.0 / 1024.0 * 10.0).round() / 10.0
    }
}

#[cfg(windows)]
fn cpu_percent() -> Option<f64> {
    let first = win::system_times()?;
    let prev_opt = {
        let mut guard = CPU_LAST
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let prev = *guard;
        *guard = Some(first);
        prev
    };
    let cur = if prev_opt.is_some() {
        first
    } else {
        // 首次调用没有历史样本：短暂等待后取第二次样本，避免界面首次显示 --。
        std::thread::sleep(Duration::from_millis(80));
        let second = win::system_times()?;
        let mut guard = CPU_LAST
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        *guard = Some(second);
        second
    };
    cpu_pct_from_times(prev_opt.unwrap_or(first), cur)
}

#[cfg(not(windows))]
fn cpu_percent() -> Option<f64> {
    None
}

fn ram_usage() -> HwRam {
    #[cfg(windows)]
    {
        if let Some((total, avail)) = win::memory_status() {
            return ram_from_bytes(total, avail);
        }
    }
    ram_from_bytes(0, 0)
}

async fn nvidia_smi_query(device: u32) -> Option<HwGpu> {
    let args: Vec<String> = vec![
        "-i".to_string(),
        device.to_string(),
        "--query-gpu=utilization.gpu,memory.used,memory.total,temperature.gpu,power.draw,power.limit".to_string(),
        "--format=csv,noheader,nounits".to_string(),
    ];
    match run_capture("nvidia-smi", &args, None, &[], NVIDIA_QUERY_TIMEOUT).await {
        Ok(out) if out.code == 0 => parse_nvidia_smi_output(&out.stdout, device),
        _ => None,
    }
}

/// 带 12 秒缓存的 nvidia-smi 补充查询；查询失败时可回落上一次成功值（`allow_stale` 仅用于原生指标已有时）。
async fn nvidia_smi_cached(device: u32, key: u8, allow_stale: bool) -> Option<HwGpu> {
    let (fresh, last) = {
        let guard = NVIDIA_EXTRA_CACHE
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        match *guard {
            Some((at, cached_dev, cached_key, ref cached)) if cached_dev == device && cached_key == key => {
                (at.elapsed() < NVIDIA_EXTRA_CACHE_TTL, Some(cached.clone()))
            }
            _ => (false, None),
        }
    };
    if fresh {
        return last;
    }
    let recent_fail = {
        let guard = NVIDIA_EXTRA_FAIL
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        matches!(*guard, Some((at, dev, k)) if dev == device && k == key && at.elapsed() < NVIDIA_EXTRA_CACHE_TTL)
    };
    if recent_fail {
        return if allow_stale { last } else { None };
    }
    match nvidia_smi_query(device).await {
        Some(extra) => {
            let mut guard = NVIDIA_EXTRA_CACHE
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            *guard = Some((Instant::now(), device, key, extra.clone()));
            let mut fail_guard = NVIDIA_EXTRA_FAIL
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            *fail_guard = None;
            Some(extra)
        }
        None => {
            let mut fail_guard = NVIDIA_EXTRA_FAIL
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            *fail_guard = Some((Instant::now(), device, key));
            if allow_stale { last } else { None }
        }
    }
}

fn gpu_native_blocking(device: u32, backend: Option<String>) -> Option<(HwGpu, u32)> {
    #[cfg(windows)]
    {
        win::sample_native_gpu(Some(device), backend.as_deref())
    }
    #[cfg(not(windows))]
    {
        let _ = (device, backend);
        None
    }
}

async fn gpu_live(device: Option<u32>, backend: Option<&str>) -> HwGpu {
    let dev = device.unwrap_or(0);
    let key = backend_cache_key(backend);
    {
        let guard = GPU_CACHE
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some((at, cached_dev, cached_key, ref cached)) = *guard {
            if cached_dev == dev && cached_key == key && at.elapsed() < GPU_CACHE_TTL {
                return cached.clone();
            }
        }
    }
    let backend_owned = backend.map(|s| s.to_string());
    let native = tokio::task::spawn_blocking(move || gpu_native_blocking(dev, backend_owned))
        .await
        .ok()
        .flatten();

    let gpu = if let Some((mut gpu, vendor)) = native {
        // 仅 NVIDIA 显卡在允许的后端下用 nvidia-smi 补充温度 / 功耗；基础指标始终来自系统原生接口。
        if vendor == VENDOR_NVIDIA && allows_nvidia_smi(backend) {
            if let Some(extra) = nvidia_smi_cached(dev, key, true).await {
                if gpu.util.is_none() {
                    gpu.util = extra.util;
                }
                if gpu.mem_used_gb.is_none() {
                    gpu.mem_used_gb = extra.mem_used_gb;
                }
                if gpu.mem_total_gb.is_none() {
                    gpu.mem_total_gb = extra.mem_total_gb;
                }
                gpu.temp = extra.temp;
                gpu.power = extra.power;
                gpu.power_limit = extra.power_limit;
            }
        }
        gpu
    } else if allows_nvidia_smi(backend) {
        // DXGI / PDH 完全不可用时的兜底（极老系统）：仍尝试 NVIDIA CLI（可复用 12 秒缓存）。
        nvidia_smi_cached(dev, key, false)
            .await
            .unwrap_or_else(|| HwGpu::unavailable(dev))
    } else {
        HwGpu::unavailable(dev)
    };
    {
        let mut guard = GPU_CACHE
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        *guard = Some((Instant::now(), dev, key, gpu.clone()));
    }
    gpu
}

/// 采集一次硬件快照。`device` 为所选设备索引（None 视为 0）；`backend` 为计算后端（auto / cuda / xpu /
/// rocm / other / cpu），用于优先匹配同厂商显卡并决定是否补充 NVIDIA 温度 / 功耗。
pub async fn snapshot(device: Option<u32>, backend: Option<&str>) -> HwSnapshot {
    let gpu_fut = gpu_live(device, backend);
    let cpu_fut = tokio::task::spawn_blocking(cpu_percent);
    let (gpu, cpu_res) = tokio::join!(gpu_fut, cpu_fut);
    let cpu_pct = cpu_res.ok().flatten();
    let ram = ram_usage();
    HwSnapshot {
        ok: true,
        gpu,
        cpu: HwCpu { pct: cpu_pct },
        ram,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_nvidia_smi_line_with_metrics_and_na() {
        let gpu = parse_nvidia_smi_output(" 3, 1597, 8151, 45.22, 15.34, 145.00\n", 0).unwrap();
        assert!(gpu.ok);
        assert_eq!(gpu.device, 0);
        assert_eq!(gpu.util, Some(3.0));
        assert_eq!(gpu.mem_used_gb, Some(1.56));
        assert_eq!(gpu.mem_total_gb, Some(8.0));
        assert_eq!(gpu.temp, Some(45.22));
        assert_eq!(gpu.power, Some(15.34));
        assert_eq!(gpu.power_limit, Some(145.0));

        let na = parse_nvidia_smi_output("12, 512, 8192, 50, [N/A], [Not Supported]\n", 1).unwrap();
        assert!(na.ok);
        assert_eq!(na.device, 1);
        assert_eq!(na.util, Some(12.0));
        assert_eq!(na.power, None);
        assert_eq!(na.power_limit, None);

        assert!(parse_nvidia_smi_output("", 0).is_none());
        assert!(parse_nvidia_smi_output("No devices were found\n", 0).is_none());
        assert!(parse_nvidia_smi_output("N/A, N/A, N/A, N/A\n", 0).is_none());
    }

    #[test]
    fn aggregates_gpu_util_by_engine_for_selected_adapter() {
        let items = vec![
            (
                "pid_1620_luid_0x00000000_0x0000de71_phys_0_eng_0_engtype_3d".to_string(),
                2.4,
            ),
            (
                "pid_25096_luid_0x00000000_0x0000de71_phys_0_eng_0_engtype_3d".to_string(),
                1.9,
            ),
            (
                "pid_25544_luid_0x00000000_0x0000de71_phys_0_eng_0_engtype_3d".to_string(),
                0.6,
            ),
            (
                "pid_4_luid_0x00000000_0x0000de71_phys_0_eng_9_engtype_copy".to_string(),
                0.2,
            ),
            (
                "pid_7_luid_0x00000000_0x00001111_phys_0_eng_0_engtype_3d".to_string(),
                95.0,
            ),
        ];
        // 3D 引擎 2.4+1.9+0.6=4.9；copy 0.2；取最大引擎 4.9（其他适配器的 95 不计入）
        assert_eq!(
            aggregate_gpu_util(&items, "luid_0x00000000_0x0000de71"),
            Some(4.9)
        );
        assert_eq!(
            aggregate_gpu_util(&items, "luid_0x00000000_0x0000ffff"),
            None
        );
        let cap = vec![(
            "pid_1_luid_0x00000000_0x0000de71_phys_0_eng_0_engtype_3d".to_string(),
            76.0,
        )];
        assert_eq!(
            aggregate_gpu_util(&cap, "luid_0x00000000_0x0000de71"),
            Some(76.0)
        );
    }

    #[test]
    fn reads_dedicated_memory_usage_for_selected_adapter() {
        let items = vec![
            (
                "luid_0x00000000_0x00011d4c_phys_0".to_string(),
                1024.0,
            ),
            (
                "luid_0x00000000_0x0000de71_phys_0".to_string(),
                2048.0 * 1024.0 * 1024.0,
            ),
        ];
        assert_eq!(
            adapter_dedicated_usage_bytes(&items, "luid_0x00000000_0x0000de71"),
            Some(2147483648)
        );
        assert_eq!(
            adapter_dedicated_usage_bytes(&items, "luid_0x00000000_0x00000000"),
            None
        );
    }

    #[test]
    fn maps_backend_to_vendor_preference() {
        assert_eq!(preferred_vendor(Some("cuda")), Some(VENDOR_NVIDIA));
        assert_eq!(preferred_vendor(Some("XPU")), Some(VENDOR_INTEL));
        assert_eq!(preferred_vendor(Some("rocm")), Some(VENDOR_AMD));
        assert_eq!(preferred_vendor(Some("auto")), None);
        assert_eq!(preferred_vendor(None), None);
        assert!(allows_nvidia_smi(Some("auto")));
        assert!(allows_nvidia_smi(Some("cuda")));
        assert!(!allows_nvidia_smi(Some("xpu")));
        assert!(!allows_nvidia_smi(Some("rocm")));
        assert!(!allows_nvidia_smi(Some("cpu")));
    }

    #[test]
    fn computes_cpu_percent_from_system_times_delta() {
        // Δidle=100, Δkernel=300 (含 idle), Δuser=600 → total=900, busy=800 → 88.9%
        assert_eq!(
            cpu_pct_from_times((1000, 2000, 1000), (1100, 2300, 1600)),
            Some(88.9)
        );
        assert_eq!(
            cpu_pct_from_times((1000, 2000, 1000), (1000, 2000, 1000)),
            Some(0.0)
        );
        // idle 增量大于总时间（异常输入）时夹到 0
        assert_eq!(
            cpu_pct_from_times((0, 0, 0), (500, 100, 100)),
            Some(0.0)
        );
    }

    #[test]
    fn computes_ram_usage_and_handles_missing_values() {
        let total = 32u64 * 1024 * 1024 * 1024;
        let avail = 20u64 * 1024 * 1024 * 1024;
        let ram = ram_from_bytes(total, avail);
        assert_eq!(ram.total_gb, 32.0);
        assert_eq!(ram.used_gb, 12.0);
        assert_eq!(ram.pct, 37.5);

        let empty = ram_from_bytes(0, 0);
        assert_eq!(empty.total_gb, 0.0);
        assert_eq!(empty.pct, 0.0);
    }

    #[test]
    fn snapshot_reports_cpu_and_ram_and_keeps_gpu_shape() {
        let snap = tauri::async_runtime::block_on(snapshot(Some(0), Some("auto")));
        assert!(snap.ok);
        assert!(snap.ram.total_gb >= 0.0);
        if snap.gpu.ok {
            assert_eq!(snap.gpu.device, 0);
        }
    }
}
