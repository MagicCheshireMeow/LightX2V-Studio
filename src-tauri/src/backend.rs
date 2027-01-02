//! 计算后端适配：NVIDIA CUDA / Intel XPU / AMD ROCm / 其他加速卡 / CPU。
//!
//! 负责后端归一化、自动判定、PyTorch 目标解析、下载索引、设备环境变量与 oneAPI 检测。
//! 只做纯逻辑与路径探测，实际硬件枚举在 `engine.rs`。

use std::path::PathBuf;

use crate::engine::GpuInfo;

pub const AUTO: &str = "auto";
pub const CUDA: &str = "cuda";
pub const XPU: &str = "xpu";
pub const ROCM: &str = "rocm";
pub const OTHER: &str = "other";
pub const CPU: &str = "cpu";
pub const MANUAL: &str = "manual";

pub const CUDA_TARGETS: [&str; 4] = ["cu124", "cu126", "cu128", "cu130"];

/// 规范化设置值：auto | cuda | xpu | rocm | other | cpu。
pub fn normalize_device_backend(raw: &str) -> String {
    match raw.trim().to_ascii_lowercase().as_str() {
        CUDA => CUDA.to_string(),
        XPU => XPU.to_string(),
        ROCM => ROCM.to_string(),
        OTHER => OTHER.to_string(),
        CPU => CPU.to_string(),
        _ => AUTO.to_string(),
    }
}

/// 规范化安装选项中的 PyTorch 设置：auto | cu124/126/128/130 | xpu | cpu。
pub fn normalize_torch_setting(raw: &str) -> String {
    let s = raw.trim().to_ascii_lowercase();
    if s == "auto" || s.is_empty() {
        return AUTO.to_string();
    }
    if CUDA_TARGETS.contains(&s.as_str()) || s == XPU || s == CPU || s == MANUAL {
        return s;
    }
    AUTO.to_string()
}

pub fn backend_label(backend: &str) -> &'static str {
    match backend {
        CUDA => "NVIDIA CUDA",
        XPU => "Intel XPU",
        ROCM => "AMD ROCm",
        OTHER => "其他加速卡",
        CPU => "CPU",
        _ => "自动",
    }
}


/// 根据设置与检测到的设备解析实际生效的后端。
/// 显式选择（cuda/xpu/rocm/other/cpu）优先；auto 时按 cuda → xpu → rocm → other → cpu 顺序判定。
pub fn resolve_backend(setting: &str, gpus: &[GpuInfo]) -> String {
    let s = normalize_device_backend(setting);
    if s != AUTO {
        return s;
    }
    for want in [CUDA, XPU, ROCM, OTHER] {
        if gpus.iter().any(|g| g.backend.eq_ignore_ascii_case(want)) {
            return want.to_string();
        }
    }
    CPU.to_string()
}

/// 给定后端时推荐的 PyTorch 安装目标。
/// NVIDIA CUDA → cu128；Intel XPU → xpu；AMD ROCm / 其他 → manual（不自动装）；CPU → cpu。
pub fn recommended_torch_cuda(backend: &str) -> String {
    match normalize_device_backend(backend).as_str() {
        CUDA => "cu128".to_string(),
        XPU => XPU.to_string(),
        ROCM | OTHER => MANUAL.to_string(),
        _ => CPU.to_string(),
    }
}

/// 解析最终 PyTorch 目标：auto 跟随后端；显式 cu*/xpu/cpu 尊重用户选择。
pub fn resolve_torch_cuda(setting: &str, backend: &str) -> String {
    let s = normalize_torch_setting(setting);
    if s == AUTO {
        recommended_torch_cuda(backend)
    } else {
        s
    }
}

/// 用户显式指定 PyTorch 目标时，推断应同步保存的计算后端。
pub fn backend_for_torch_setting(setting: &str) -> Option<&'static str> {
    let s = setting.trim().to_ascii_lowercase();
    if CUDA_TARGETS.contains(&s.as_str()) {
        Some(CUDA)
    } else if s == XPU {
        Some(XPU)
    } else if s == CPU {
        Some(CPU)
    } else {
        None
    }
}

/// PyTorch 下载索引（PEP 503 index，可直接给 pip --index-url）。
/// Intel XPU 仅使用 PyTorch 官方 XPU 索引（国内镜像通常不提供 xpu wheel）；其余走所选镜像。
pub fn torch_index_url(target: &str, mirror: &str) -> Result<String, String> {
    let t = target.trim().to_ascii_lowercase();
    if t == XPU {
        return Ok("https://download.pytorch.org/whl/xpu".to_string());
    }
    if !(CUDA_TARGETS.contains(&t.as_str()) || t == CPU) {
        return Err(format!(
            "不支持的 PyTorch 目标：{}（可选 auto / cu128 / cu130 / cu126 / cu124 / xpu / cpu）",
            target
        ));
    }
    let base = match mirror.trim() {
        "sjtu" => "https://mirror.sjtu.edu.cn/pytorch-wheels",
        "official" => "https://download.pytorch.org/whl",
        _ => "https://mirror.nju.edu.cn/pytorch/whl",
    };
    Ok(format!("{}/{}", base.trim_end_matches('/'), t))
}

/// 已安装的 PyTorch 是否匹配目标：CUDA 看 torch.version.cuda，XPU 看 torch.version.xpu，CPU 两者皆空。
pub fn torch_target_matches(torch_cuda: &str, torch_xpu: &str, wanted: &str) -> bool {
    let wanted = wanted.trim().to_ascii_lowercase();
    if wanted == CPU {
        return torch_cuda.trim().is_empty() && torch_xpu.trim().is_empty();
    }
    if wanted == XPU {
        return !torch_xpu.trim().is_empty();
    }
    if !wanted.starts_with("cu") {
        return false;
    }
    let digits = wanted.trim_start_matches("cu");
    if digits.len() < 3 {
        return false;
    }
    let expect = format!("{}.{}", &digits[..digits.len() - 1], &digits[digits.len() - 1..]);
    torch_cuda.trim().starts_with(&expect)
}

/// LightX2V 引擎通过 `PLATFORM` 环境变量选择平台实现；缺省会回退到 `cuda`，
/// 导致 Intel XPU / AMD ROCm 环境下引擎初始化直接失败。
pub fn platform_env_value(backend: &str) -> Option<&'static str> {
    match normalize_device_backend(backend).as_str() {
        CUDA => Some("cuda"),
        XPU => Some("intel_xpu"),
        ROCM => Some("amd_rocm"),
        _ => None,
    }
}

/// 根据后端生成引擎运行环境变量。
/// CUDA → PLATFORM=cuda + CUDA_VISIBLE_DEVICES；Intel XPU → PLATFORM=intel_xpu +
/// ONEAPI_DEVICE_SELECTOR=level_zero:<dev>；ROCm → PLATFORM=amd_rocm + HIP_VISIBLE_DEVICES；
/// CPU / 其他不注入平台或设备变量。
pub fn device_env_vars(backend: &str, device: &str) -> Vec<(&'static str, String)> {
    let mut out = Vec::new();
    if let Some(platform) = platform_env_value(backend) {
        out.push(("PLATFORM", platform.to_string()));
    }
    let d = device.trim();
    if d.is_empty() || d.eq_ignore_ascii_case("auto") {
        return out;
    }
    match normalize_device_backend(backend).as_str() {
        CUDA => out.push(("CUDA_VISIBLE_DEVICES", d.to_string())),
        XPU => {
            let lower = d.to_ascii_lowercase();
            let val = if lower.starts_with("level_zero:") {
                d.to_string()
            } else {
                format!("level_zero:{}", d)
            };
            out.push(("ONEAPI_DEVICE_SELECTOR", val));
        }
        ROCM => out.push(("HIP_VISIBLE_DEVICES", d.to_string())),
        _ => {}
    }
    out
}

/// 分配器环境变量：仅 CUDA 注入，避免把 CUDA 专用变量带给 XPU/其他后端。
pub fn alloc_env_vars(backend: &str) -> Vec<(&'static str, &'static str)> {
    if normalize_device_backend(backend) == CUDA {
        vec![
            ("PYTORCH_CUDA_ALLOC_CONF", "expandable_segments:True"),
            ("PYTORCH_ALLOC_CONF", "expandable_segments:True"),
        ]
    } else {
        Vec::new()
    }
}

/// 常见的 Intel oneAPI 安装根目录。
pub fn oneapi_root_candidates() -> Vec<PathBuf> {
    let mut out = Vec::new();
    if let Some(root) = std::env::var_os("ONEAPI_ROOT") {
        let p = PathBuf::from(root);
        if !p.as_os_str().is_empty() {
            out.push(p);
        }
    }
    out.push(PathBuf::from(r"C:\Program Files (x86)\Intel\oneAPI"));
    out.push(PathBuf::from(r"C:\Program Files\Intel\oneAPI"));
    out
}

/// 定位 oneAPI 的 setvars.bat；找到即认为本机具备 oneAPI 基础环境。
pub fn oneapi_setvars() -> Option<PathBuf> {
    for root in oneapi_root_candidates() {
        let bat = root.join("setvars.bat");
        if bat.is_file() {
            return Some(bat);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn gpu(backend: &str) -> GpuInfo {
        GpuInfo {
            index: 0,
            name: format!("test-{}", backend),
            memory_mib: 0,
            backend: backend.to_string(),
        }
    }

    #[test]
    fn normalize_and_resolve_backend() {
        assert_eq!(normalize_device_backend(""), AUTO);
        assert_eq!(normalize_device_backend(" CUDA "), CUDA);
        assert_eq!(normalize_device_backend("xpu"), XPU);
        assert_eq!(normalize_device_backend("bogus"), AUTO);
        assert_eq!(resolve_backend("auto", &[]), CPU);
        assert_eq!(resolve_backend("auto", &[gpu(XPU)]), XPU);
        assert_eq!(resolve_backend("auto", &[gpu(XPU), gpu(CUDA)]), CUDA);
        assert_eq!(resolve_backend("auto", &[gpu(ROCM)]), ROCM);
        assert_eq!(resolve_backend("xpu", &[gpu(CUDA)]), XPU);
        assert_eq!(resolve_backend("rocm", &[]), ROCM);
        assert_eq!(backend_for_torch_setting("cu128"), Some(CUDA));
        assert_eq!(backend_for_torch_setting("xpu"), Some(XPU));
        assert_eq!(backend_for_torch_setting("cpu"), Some(CPU));
        assert_eq!(backend_for_torch_setting("auto"), None);
    }

    #[test]
    fn torch_target_resolution() {
        assert_eq!(recommended_torch_cuda(CUDA), "cu128");
        assert_eq!(recommended_torch_cuda(XPU), "xpu");
        assert_eq!(recommended_torch_cuda(ROCM), "manual");
        assert_eq!(recommended_torch_cuda(OTHER), "manual");
        assert_eq!(recommended_torch_cuda(CPU), "cpu");
        assert_eq!(resolve_torch_cuda("auto", XPU), "xpu");
        assert_eq!(resolve_torch_cuda("", XPU), "xpu");
        assert_eq!(resolve_torch_cuda("cu124", XPU), "cu124");
        assert_eq!(resolve_torch_cuda("cpu", CUDA), "cpu");
        assert_eq!(resolve_torch_cuda("cu999", CUDA), "cu128");
        assert_eq!(resolve_torch_cuda("auto", ROCM), "manual");
        assert_eq!(normalize_torch_setting(" XPU "), "xpu");
    }

    #[test]
    fn torch_index_supports_xpu_and_mirrors() {
        assert_eq!(
            torch_index_url("xpu", "nju").unwrap(),
            "https://download.pytorch.org/whl/xpu"
        );
        assert_eq!(
            torch_index_url("xpu", "sjtu").unwrap(),
            "https://download.pytorch.org/whl/xpu"
        );
        assert_eq!(
            torch_index_url("cu128", "nju").unwrap(),
            "https://mirror.nju.edu.cn/pytorch/whl/cu128"
        );
        assert_eq!(
            torch_index_url("cpu", "official").unwrap(),
            "https://download.pytorch.org/whl/cpu"
        );
        assert!(torch_index_url("manual", "nju").is_err());
        assert!(torch_index_url("rocm", "nju").is_err());
    }

    #[test]
    fn torch_target_matching_handles_xpu_cuda_cpu() {
        assert!(torch_target_matches("12.8", "", "cu128"));
        assert!(!torch_target_matches("12.6", "", "cu128"));
        assert!(torch_target_matches("", "1.2.0", "xpu"));
        assert!(!torch_target_matches("", "", "xpu"));
        assert!(torch_target_matches("", "", "cpu"));
        assert!(!torch_target_matches("", "1.2.0", "cpu"));
        assert!(!torch_target_matches("12.8", "1.2.0", "cpu"));
    }

    #[test]
    fn device_env_vars_are_backend_specific() {
        assert_eq!(
            device_env_vars(CUDA, "0"),
            vec![
                ("PLATFORM", "cuda".to_string()),
                ("CUDA_VISIBLE_DEVICES", "0".to_string())
            ]
        );
        assert_eq!(
            device_env_vars(XPU, "0,1"),
            vec![
                ("PLATFORM", "intel_xpu".to_string()),
                ("ONEAPI_DEVICE_SELECTOR", "level_zero:0,1".to_string())
            ]
        );
        assert_eq!(
            device_env_vars(XPU, "level_zero:1"),
            vec![
                ("PLATFORM", "intel_xpu".to_string()),
                ("ONEAPI_DEVICE_SELECTOR", "level_zero:1".to_string())
            ]
        );
        assert_eq!(
            device_env_vars(ROCM, "0"),
            vec![
                ("PLATFORM", "amd_rocm".to_string()),
                ("HIP_VISIBLE_DEVICES", "0".to_string())
            ]
        );
        assert!(device_env_vars(CPU, "0").is_empty());
        assert!(device_env_vars(OTHER, "0").is_empty());
        assert_eq!(
            device_env_vars(XPU, ""),
            vec![("PLATFORM", "intel_xpu".to_string())]
        );
        assert_eq!(
            device_env_vars(XPU, "auto"),
            vec![("PLATFORM", "intel_xpu".to_string())]
        );
        assert_eq!(alloc_env_vars(CUDA).len(), 2);
        assert!(alloc_env_vars(XPU).is_empty());
        assert!(alloc_env_vars(CPU).is_empty());
    }
}