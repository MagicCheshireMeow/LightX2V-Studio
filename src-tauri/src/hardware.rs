//! 2.9.0 硬件监控：NVIDIA GPU / VRAM 实时读数 + 本机 CPU / RAM 使用率。
//!
//! 参考 Tela-H3-Studio 的 `/api/hw` 实现，改为 Tauri 命令 `hwSnapshot` 供左侧导航栏硬件监控卡片轮询：
//! - GPU：`nvidia-smi --query-gpu=utilization.gpu,memory.used,memory.total,temperature.gpu,power.draw,power.limit`
//!   （4 秒超时、700ms 缓存；无 nvidia-smi / 非 NVIDIA 后端返回 `ok=false`，界面显示 N/A，不影响 CPU / RAM）
//! - CPU：Windows `GetSystemTimes` 两次采样差值（首次调用阻塞约 80ms 取第二次样本，后续复用上次样本）
//! - RAM：Windows `GlobalMemoryStatusEx` 物理内存总量 / 可用量

use std::time::{Duration, Instant};

use serde::Serialize;

use crate::process::run_capture;

const GPU_CACHE_TTL: Duration = Duration::from_millis(700);
const GPU_QUERY_TIMEOUT: Duration = Duration::from_secs(4);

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

static GPU_CACHE: std::sync::Mutex<Option<(Instant, u32, HwGpu)>> = std::sync::Mutex::new(None);
#[cfg(windows)]
static CPU_LAST: std::sync::Mutex<Option<(u64, u64, u64)>> = std::sync::Mutex::new(None);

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

#[cfg(windows)]
mod win {
    use std::mem::size_of;

    use windows_sys::Win32::Foundation::FILETIME;
    use windows_sys::Win32::System::SystemInformation::{
        GlobalMemoryStatusEx, MEMORYSTATUSEX,
    };
    use windows_sys::Win32::System::Threading::GetSystemTimes;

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

async fn gpu_live(device: u32) -> HwGpu {
    {
        let guard = GPU_CACHE
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some((at, dev, ref cached)) = *guard {
            if dev == device && at.elapsed() < GPU_CACHE_TTL {
                return cached.clone();
            }
        }
    }
    let args: Vec<String> = vec![
        "-i".to_string(),
        device.to_string(),
        "--query-gpu=utilization.gpu,memory.used,memory.total,temperature.gpu,power.draw,power.limit".to_string(),
        "--format=csv,noheader,nounits".to_string(),
    ];
    let gpu = match run_capture("nvidia-smi", &args, None, &[], GPU_QUERY_TIMEOUT).await {
        Ok(out) if out.code == 0 => {
            parse_nvidia_smi_output(&out.stdout, device).unwrap_or_else(|| HwGpu::unavailable(device))
        }
        _ => HwGpu::unavailable(device),
    };
    {
        let mut guard = GPU_CACHE
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        *guard = Some((Instant::now(), device, gpu.clone()));
    }
    gpu
}

/// 采集一次硬件快照。`device` 为 `None` 时跳过 NVIDIA 查询（非 CUDA 后端场景）。
pub async fn snapshot(device: Option<u32>) -> HwSnapshot {
    let gpu_fut = async {
        match device {
            Some(dev) => gpu_live(dev).await,
            None => HwGpu::unavailable(0),
        }
    };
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
    fn snapshot_without_gpu_still_reports_ram_and_cpu_shape() {
        let snap = tauri::async_runtime::block_on(snapshot(None));
        assert!(snap.ok);
        assert!(!snap.gpu.ok);
        assert_eq!(snap.gpu.device, 0);
        assert!(snap.ram.total_gb >= 0.0);
    }
}
