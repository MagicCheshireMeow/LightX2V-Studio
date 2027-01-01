//! 外挂语言包（UX-I18N-01）：
//! - 简体中文内置（编译期内嵌 locales/zh-CN.json.br，运行时按需解压解析为源文键字典；2.9.2 起不再内嵌 118KB 明文）
//! - 其他语言由数据目录 / exe 同级 `locales/` 下的 `<code>.json.br`（Brotli，优先）或 `<code>.json`（回落）提供
//! - 语言列表动态扫描两种后缀，不写死数量；界面不区分「内置 / 外挂」
//! - 修改 locales/zh-CN.json 后需用 Brotli(q11, LGWIN=22, MODE_TEXT) 重新生成 locales/zh-CN.json.br 再构建

use serde::Serialize;
use serde_json::Value;
use std::collections::BTreeMap;
use std::io::Read;
use std::path::{Path, PathBuf};

const ZH_CN_JSON_BR: &[u8] = include_bytes!("../../locales/zh-CN.json.br");

#[derive(Serialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct LocaleEntry {
    pub code: String,
    pub name: String,
}

/// 语言代码只允许字母数字开头 + [A-Za-z0-9_-]，防止路径穿越。
pub fn valid_code(code: &str) -> bool {
    let mut chars = code.chars();
    match chars.next() {
        Some(c) if c.is_ascii_alphanumeric() => {}
        _ => return false,
    }
    code.len() <= 32 && chars.all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

pub fn builtin_name(code: &str) -> String {
    match code {
        "zh-CN" => "简体中文".to_string(),
        "zh-TW" => "繁體中文".to_string(),
        "en" => "English".to_string(),
        "ja" => "日本語".to_string(),
        "ko" => "한국어".to_string(),
        _ => code.to_string(),
    }
}

/// 默认扫描目录：数据目录/locales、exe 同级 locales（去重）。
pub fn default_dirs() -> Vec<PathBuf> {
    let mut dirs = vec![crate::constants::data_dir().join("locales")];
    let exe_locales = crate::constants::exe_dir().join("locales");
    if !dirs.iter().any(|d| d == &exe_locales) {
        dirs.push(exe_locales);
    }
    dirs
}

/// 扫描 `dirs` 下的 `<code>.json.br` / `<code>.json`；同 code 时 `.json.br` 优先、靠前目录优先。
pub fn scan_in_dirs(dirs: &[PathBuf]) -> BTreeMap<String, PathBuf> {
    let mut found: BTreeMap<String, PathBuf> = BTreeMap::new();
    let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
    for dir in dirs {
        // 第一轮：.json.br 优先
        for ext in ["json.br", "json"] {
            let Ok(rd) = std::fs::read_dir(dir) else { continue };
            for ent in rd.flatten() {
                let path = ent.path();
                if !path.is_file() {
                    continue;
                }
                let Some(name) = path.file_name().and_then(|n| n.to_str()) else { continue };
                let Some(stem) = name.strip_suffix(&format!(".{ext}")) else { continue };
                if !valid_code(stem) {
                    continue;
                }
                let key = format!("{}:{}", stem, ext == "json.br");
                if seen.contains(&key) {
                    continue;
                }
                seen.insert(key);
                if !found.contains_key(stem) {
                    found.insert(stem.to_string(), path.clone());
                }
            }
        }
    }
    found
}

fn decompress_brotli(bytes: &[u8]) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    let mut dec = brotli::Decompressor::new(bytes, 4096);
    dec.read_to_end(&mut out).map_err(|e| format!("brotli 解压失败: {e}"))?;
    Ok(out)
}

fn parse_dict(text: &str) -> Result<Value, String> {
    let mut v: Value = serde_json::from_str(text).map_err(|e| format!("语言包 JSON 解析失败: {e}"))?;
    let Some(obj) = v.as_object_mut() else {
        return Err("语言包顶层必须是 JSON 对象".to_string());
    };
    // 以 "__" 开头的键是元信息（如 __name），不进翻译字典
    obj.retain(|k, _| !k.starts_with("__"));
    Ok(v)
}

fn read_raw_json(path: &Path) -> Result<Value, String> {
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
    let text = if name.ends_with(".json.br") {
        let bytes = std::fs::read(path).map_err(|e| format!("读取语言包失败: {e}"))?;
        let raw = decompress_brotli(&bytes)?;
        String::from_utf8(raw).map_err(|e| format!("语言包不是有效 UTF-8: {e}"))?
    } else {
        std::fs::read_to_string(path).map_err(|e| format!("读取语言包失败: {e}"))?
    };
    serde_json::from_str(&text).map_err(|e| format!("语言包 JSON 解析失败: {e}"))
}

fn load_file(path: &Path) -> Result<Value, String> {
    let mut v = read_raw_json(path)?;
    let Some(obj) = v.as_object_mut() else {
        return Err("语言包顶层必须是 JSON 对象".to_string());
    };
    obj.retain(|k, _| !k.starts_with("__"));
    Ok(v)
}

pub fn load_from_dirs(lang: &str, dirs: &[PathBuf]) -> Result<Value, String> {
    if !valid_code(lang) {
        return Err(format!("非法语言代码: {lang}"));
    }
    if lang == "zh-CN" {
        let raw = decompress_brotli(ZH_CN_JSON_BR)?;
        let text = String::from_utf8(raw).map_err(|e| format!("内置简体中文语言包不是有效 UTF-8: {e}"))?;
        return parse_dict(&text);
    }
    let map = scan_in_dirs(dirs);
    let Some(path) = map.get(lang) else {
        return Err(format!("未找到语言包: {lang}"));
    };
    load_file(path)
}

fn dict_name(dict: &Value) -> Option<String> {
    dict.get("__name").and_then(|v| v.as_str()).map(|s| s.trim().to_string()).filter(|s| !s.is_empty())
}

pub fn list_from_dirs(dirs: &[PathBuf]) -> Vec<LocaleEntry> {
    let mut out = vec![LocaleEntry { code: "zh-CN".to_string(), name: "简体中文".to_string() }];
    for (code, path) in scan_in_dirs(dirs) {
        if code == "zh-CN" {
            continue;
        }
        let name = read_raw_json(&path).ok().and_then(|d| dict_name(&d)).unwrap_or_else(|| builtin_name(&code));
        out.push(LocaleEntry { code, name });
    }
    out
}

pub fn list_locales() -> Vec<LocaleEntry> {
    list_from_dirs(&default_dirs())
}

pub fn load_locale(lang: String) -> Result<Value, String> {
    load_from_dirs(&lang, &default_dirs())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn temp_dir(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("lx2v_locale_{}_{}", tag, std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn brotli_bytes(text: &str) -> Vec<u8> {
        let mut out = Vec::new();
        {
            let mut w = brotli::CompressorWriter::new(&mut out, 4096, 5, 22);
            w.write_all(text.as_bytes()).unwrap();
        }
        out
    }

    #[test]
    fn valid_code_rejects_path_traversal() {
        assert!(valid_code("zh-CN"));
        assert!(valid_code("en"));
        assert!(valid_code("zh_TW-2"));
        assert!(!valid_code(""));
        assert!(!valid_code("../evil"));
        assert!(!valid_code("a/b"));
        assert!(!valid_code("a\\b"));
        assert!(!valid_code("-bad"));
        assert!(!valid_code("has space"));
    }

    #[test]
    fn external_brotli_dict_is_preferred_and_scanned() {
        let dir = temp_dir("prefer");
        // 同一语言同时存在 .json（旧）与 .json.br（新）：必须优先 .json.br
        std::fs::write(dir.join("en.json"), r#"{"__name":"Old","保存":"Save-old"}"#).unwrap();
        std::fs::write(dir.join("en.json.br"), brotli_bytes(r#"{"__name":"English","保存":"Save-new"}"#)).unwrap();
        // 只有 .json 的语言也能被扫描（回落）
        std::fs::write(dir.join("ja.json"), r#"{"__name":"日本語","保存":"保存する"}"#).unwrap();
        // 非法文件名忽略
        std::fs::write(dir.join("bad name.json"), "{}").unwrap();

        let map = scan_in_dirs(std::slice::from_ref(&dir));
        assert!(map.get("en").unwrap().to_string_lossy().ends_with("en.json.br"));
        assert!(map.get("ja").unwrap().to_string_lossy().ends_with("ja.json"));
        assert!(!map.contains_key("bad name"));

        let en = load_from_dirs("en", std::slice::from_ref(&dir)).unwrap();
        assert_eq!(en["保存"], "Save-new");
        assert!(en.get("__name").is_none(), "元信息键应被剔除");

        let list = list_from_dirs(std::slice::from_ref(&dir));
        let codes: Vec<&str> = list.iter().map(|e| e.code.as_str()).collect();
        assert_eq!(codes, vec!["zh-CN", "en", "ja"]);
        assert_eq!(list[1].name, "English");
        assert_eq!(list[2].name, "日本語");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn shipped_locale_key_sets_stay_in_sync() {
        let zh = load_from_dirs("zh-CN", &[]).unwrap();
        let en: Value = serde_json::from_str(include_str!("../../locales/en.json")).unwrap();
        let tw: Value = serde_json::from_str(include_str!("../../locales/zh-TW.json")).unwrap();
        let keys = |v: &Value| -> std::collections::BTreeSet<String> {
            v.as_object()
                .unwrap()
                .keys()
                .filter(|k| !k.starts_with("__"))
                .cloned()
                .collect()
        };
        let zk = keys(&zh);
        let ek = keys(&en);
        let tk = keys(&tw);
        assert_eq!(zk, ek, "zh-CN 与 en 语言包键集合不一致");
        assert_eq!(zk, tk, "zh-CN 与 zh-TW 语言包键集合不一致");
        for k in [
            "正在探测下载源…",
            "正在启动…",
            "上次中断 · 启动后自动续传",
            "下载失败 · 可重试",
            "重新下载",
            "重试下载",
            "磁盘空间可能不足",
            "{a} 下载约需 {b} GB，建议预留 ≥ {c} GB；当前模型目录可用空间约 {d}。仍要继续下载吗？",
            "仍然下载",
            "已加入下载队列：{a}（将从 {b}% 断点续传，{c}）",
            "{a} 个排队中",
            "HuggingFace 官方源（huggingface.co）：海外网络或已配置代理时使用。",
        ] {
            assert!(zk.contains(k), "zh-CN 缺少键：{k}");
            assert!(ek.contains(k), "en 缺少键：{k}");
            assert!(tk.contains(k), "zh-TW 缺少键：{k}");
        }
    }

    #[test]
    fn builtin_simplified_chinese_and_missing_fallback() {
        let dir = temp_dir("builtin");
        let zh = load_from_dirs("zh-CN", std::slice::from_ref(&dir)).unwrap();
        assert!(zh.is_object());
        assert!(zh.as_object().unwrap().len() > 10);
        // 缺失语言 / 路径穿越均返回错误而不会读取任意文件
        assert!(load_from_dirs("fr", std::slice::from_ref(&dir)).is_err());
        assert!(load_from_dirs("../zh-CN", std::slice::from_ref(&dir)).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }
}