//! 拾光与 AI 分享卡片导出：只接受固定匿名文件名，支持自定义导出目录与单卡/拼图/短片导出。

use crate::state::AppState;
use crate::story_files::{destination, preference, prepare, write_unique};
use douyin_core::{config::Paths, media};
use std::path::{Component, PathBuf};
use std::fs;

#[cfg(feature = "desktop")]
use tauri::ipc::{InvokeBody, Request};
#[cfg(feature = "desktop")]
use tauri_plugin_dialog::DialogExt;

const CHAPTERS: [&str; 6] = [
    "01-年度足迹.png",
    "02-深夜与节律.png",
    "03-双向天平.png",
    "04-共鸣与口头禅.png",
    "05-连续火花.png",
    "06-年度关键词与切片.png",
];

/// 解析并校验用户自定义的拾光导出目录（须为绝对路径且不含 `..` 路径穿越）。
pub fn validate_export_dir(raw: &str) -> Result<PathBuf, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("导出目录不能为空".into());
    }
    let path = PathBuf::from(trimmed);
    if !path.is_absolute() {
        return Err("导出目录必须是完整的绝对路径".into());
    }
    if path
        .components()
        .any(|c| matches!(c, Component::ParentDir))
    {
        return Err("导出目录不能包含上级目录跳转（..）".into());
    }
    Ok(path)
}

/// 解析 HTTP Header 中经 `encodeURIComponent` 编码的 UTF-8 目录字符串（兼容中文路径）。
pub fn percent_decode_utf8(input: &str) -> Result<String, String> {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            if i + 2 >= bytes.len() {
                return Err("导出目录编码格式无效".into());
            }
            let hi = hex_nibble(bytes[i + 1]).ok_or_else(|| "导出目录编码格式无效".to_string())?;
            let lo = hex_nibble(bytes[i + 2]).ok_or_else(|| "导出目录编码格式无效".to_string())?;
            out.push((hi << 4) | lo);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).map_err(|_| "导出目录不是有效的 UTF-8 路径".to_string())
}

fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

/// 计算生效的拾光导出目录：单次请求覆盖 > `story-folder.json` > 配置 `export.story_dir` > 默认 `<data>/reports/`。
pub fn resolve_export_dir(
    state: &AppState,
    override_dir: Option<&str>,
) -> Result<PathBuf, String> {
    if let Some(raw) = override_dir.map(str::trim).filter(|s| !s.is_empty()) {
        return validate_export_dir(raw);
    }
    let paths = state.paths();
    if preference(&paths).exists() {
        return prepare(&paths);
    }
    let cfg = state.load_config()?;
    if let Some(saved) = cfg
        .export
        .story_dir
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return validate_export_dir(saved);
    }
    Ok(paths.reports())
}

pub fn valid_filename(name: &str) -> bool {
    let Some((stem, ext)) = name.rsplit_once('.') else {
        return false;
    };
    let parts: Vec<_> = stem.split('-').collect();
    match parts.as_slice() {
        ["story", year, "all" | "pair", slug] => {
            year.len() == 4
                && year.bytes().all(|b| b.is_ascii_digit())
                && match ext {
                    "png" => matches!(
                        *slug,
                        "trend"
                            | "night"
                            | "chemistry"
                            | "video"
                            | "streak"
                            | "moments"
                            | "full"
                            | "grid2"
                            | "grid3"
                    ),
                    "mp4" | "webm" => *slug == "reel",
                    _ => false,
                }
        }
        ["ai", "share", date, time] if ext == "png" => {
            date.len() == 8
                && date.bytes().all(|c| c.is_ascii_digit())
                && time.len() == 6
                && time.bytes().all(|c| c.is_ascii_digit())
        }
        ["ai", "share", date] if ext == "png" => {
            date.len() == 8 && date.bytes().all(|c| c.is_ascii_digit())
        }
        _ => false,
    }
}

fn save(
    paths: &Paths,
    filename: &str,
    chapter: Option<usize>,
    bytes: &[u8],
    override_dir: Option<&PathBuf>,
) -> Result<PathBuf, String> {
    if media::locked(paths) {
        return Err("应用已锁定".into());
    }
    if !valid_filename(filename) {
        return Err("导出文件名无效".into());
    }
    let ext = filename.rsplit_once('.').unwrap().1;
    let valid = match ext {
        "png" => bytes.starts_with(b"\x89PNG\r\n\x1a\n") && bytes.len() <= 48 * 1024 * 1024,
        "mp4" => bytes.get(4..8) == Some(b"ftyp"),
        "webm" => bytes.starts_with(&[0x1a, 0x45, 0xdf, 0xa3]),
        _ => false,
    };
    if !valid || bytes.len() > 128 * 1024 * 1024 {
        return Err("导出内容格式无效或文件过大，请缩短短片或减少卡片".into());
    }
    let name = match chapter {
        Some(i) if ext == "png" => CHAPTERS.get(i).copied().ok_or("章节无效")?,
        Some(_) => return Err("章节无效".into()),
        None => filename,
    };
    let dir = match override_dir {
        Some(d) => {
            fs::create_dir_all(d).map_err(|_| "无法创建导出目录，请检查目录权限")?;
            d.clone()
        }
        None => prepare(paths)?,
    };
    write_unique(&dir, name, bytes)
}

/// 将匿名拾光海报或 AI 脱敏分享图 PNG 原子写入指定目录（不覆盖重名文件），返回完整保存路径。
pub fn save_story_png_impl(
    state: &AppState,
    filename: &str,
    bytes: &[u8],
    override_dir: Option<&str>,
) -> Result<String, String> {
    state.ensure_unlocked()?;
    let paths = state.paths();
    let dir = resolve_export_dir(state, override_dir)?;
    save(&paths, filename, None, bytes, Some(&dir)).map(|p| p.display().to_string())
}

#[cfg(feature = "desktop")]
#[tauri::command]
pub fn story_directory(state: tauri::State<AppState>) -> Result<PathBuf, String> {
    state.ensure_unlocked()?;
    let paths = state.paths();
    if preference(&paths).exists() {
        return destination(&paths);
    }
    resolve_export_dir(&state, None)
}

#[cfg(feature = "desktop")]
#[tauri::command]
pub async fn choose_story_directory(
    app: tauri::AppHandle,
    state: tauri::State<'_, AppState>,
    reset: bool,
) -> Result<Option<PathBuf>, String> {
    state.ensure_unlocked()?;
    let paths = state.paths();
    if media::locked(&paths) {
        return Err("应用已锁定".into());
    }
    let file = preference(&paths);
    if reset {
        if file.exists() {
            fs::remove_file(file).map_err(|_| "无法恢复默认目录，请检查数据目录权限")?;
        }
        if let Ok(mut cfg) = state.load_config() {
            if cfg.export.story_dir.is_some() {
                cfg.export.story_dir = None;
                let _ = douyin_core::config::save_config(&cfg, &paths);
            }
        }
        return Ok(Some(paths.reports()));
    }
    let mut picker = app.dialog().file().set_title("选择拾光导出文件夹");
    if let Ok(dir) = destination(&paths) {
        if dir.is_dir() {
            picker = picker.set_directory(dir)
        }
    }
    let Some(folder) = picker.blocking_pick_folder() else {
        return Ok(None);
    };
    let path = folder.into_path().map_err(|_| "请选择本地文件夹")?;
    if !path.is_absolute() || !path.is_dir() {
        return Err("文件夹不可用，请重新选择".into());
    }
    fs::create_dir_all(&paths.data).map_err(|_| "无法访问数据目录")?;
    let bytes = serde_json::to_vec(&path).map_err(|_| "目录名称无法保存")?;
    let temp = file.with_extension("tmp");
    fs::write(&temp, bytes)
        .and_then(|_| fs::rename(&temp, &file))
        .map_err(|_| "无法记住导出目录，请检查数据目录权限")?;
    if let Ok(mut cfg) = state.load_config() {
        cfg.export.story_dir = Some(path.display().to_string());
        let _ = douyin_core::config::save_config(&cfg, &paths);
    }
    Ok(Some(path))
}

#[cfg(feature = "desktop")]
#[tauri::command]
pub fn export_story(
    state: tauri::State<AppState>,
    request: Request<'_>,
) -> Result<PathBuf, String> {
    state.ensure_unlocked()?;
    let filename = request
        .headers()
        .get("x-story-file")
        .and_then(|v| v.to_str().ok())
        .ok_or("缺少文件名")?;
    let chapter = request
        .headers()
        .get("x-story-chapter")
        .map(|v| {
            v.to_str()
                .ok()
                .and_then(|s| s.parse().ok())
                .ok_or("章节无效")
        })
        .transpose()?;
    let override_dir = match request
        .headers()
        .get("x-story-dir")
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(encoded) => Some(validate_export_dir(&percent_decode_utf8(encoded)?)?),
        None => None,
    };
    let InvokeBody::Raw(bytes) = request.body() else {
        return Err("缺少导出内容".into());
    };
    let paths = state.paths();
    let effective_override = match override_dir {
        Some(d) => Some(d),
        None if !preference(&paths).exists() => Some(resolve_export_dir(&state, None)?),
        None => None,
    };
    save(&paths, filename, chapter, bytes, effective_override.as_ref())
}

/// 分享原话先按本地 Masker 规则处理，再由前端短语白名单筛选。
#[cfg(feature = "desktop")]
#[tauri::command]
pub fn mask_story_lines(lines: Vec<String>) -> Vec<String> {
    let mut masker = douyin_core::masking::Masker::default();
    lines.into_iter().map(|s| masker.mask(&s)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use douyin_core::config::{save_config, Paths};
    use tempfile::tempdir;

    #[test]
    fn only_anonymous_story_and_ai_share_names() {
        for name in [
            "story-2026-all-full.png",
            "story-2026-pair-night.png",
            "story-2026-all-grid3.png",
            "story-2026-all-reel.mp4",
            "story-2026-pair-reel.webm",
            "ai-share-20261220-194500.png",
            "ai-share-20261220.png",
        ] {
            assert!(valid_filename(name), "应放行文件名: {name}");
        }
        for name in [
            "../story-2026-pair-full.png",
            "story-2026-昵称-full.png",
            "story-2026-pair-uid.png",
            "story-2026-pair-full.html",
            "story-2026-pair-full.mp4",
            "ai-share-小王.png",
        ] {
            assert!(!valid_filename(name), "不应放行文件名: {name}");
        }
    }

    #[test]
    fn custom_story_export_dir_and_utf8_header_decoding_work() {
        let dir = tempdir().unwrap();
        let data_dir = dir.path().join("data");
        fs::create_dir_all(&data_dir).unwrap();
        fs::write(data_dir.join(".portable"), "").unwrap();
        let custom_dir = dir.path().join("我的拾光导出");
        let override_dir = dir.path().join("临时导出目录");
        let state = AppState::new(Paths::from_data_dir(&data_dir));

        let fake_png = b"\x89PNG\r\n\x1a\nfake-png-body";

        let mut cfg = state.load_config().unwrap();
        cfg.export.story_dir = Some(custom_dir.display().to_string());
        save_config(&cfg, &state.paths()).unwrap();

        let saved1 = save_story_png_impl(&state, "story-2026-all-full.png", fake_png, None).unwrap();
        assert_eq!(PathBuf::from(&saved1), custom_dir.join("story-2026-all-full.png"));

        let saved2 = save_story_png_impl(&state, "story-2026-all-full.png", fake_png, None).unwrap();
        assert_eq!(PathBuf::from(&saved2), custom_dir.join("story-2026-all-full-1.png"));

        let saved3 = save_story_png_impl(
            &state,
            "ai-share-20261220-194500.png",
            fake_png,
            Some(&override_dir.display().to_string()),
        )
        .unwrap();
        assert_eq!(
            PathBuf::from(&saved3),
            override_dir.join("ai-share-20261220-194500.png")
        );

        let decoded = percent_decode_utf8("D%3A%5C%E6%8B%BE%E5%85%89%E5%AF%BC%E5%87%BA").unwrap();
        assert_eq!(decoded, "D:\\拾光导出");
        assert!(validate_export_dir("relative/path").is_err());
        assert!(validate_export_dir(&format!("{}/../escape", custom_dir.display())).is_err());
    }

    #[test]
    fn unavailable_story_folder_requires_reselection() {
        let temp = tempfile::tempdir().unwrap();
        let paths = Paths::from_data_dir(temp.path());
        let dir = temp.path().join("外接盘");
        let file = preference(&paths);
        fs::write(&file, serde_json::to_vec(&dir).unwrap()).unwrap();
        assert!(destination(&paths).is_err());
        assert!(prepare(&paths).is_err());
        assert!(!dir.exists());
        assert!(!paths.reports().exists());
        fs::create_dir(&dir).unwrap();
        assert_eq!(destination(&paths).unwrap(), dir);
        fs::remove_file(file).unwrap();
        assert_eq!(prepare(&paths).unwrap(), paths.reports());
        assert!(paths.reports().is_dir());
    }

    #[test]
    fn selected_folder_and_collisions() {
        let temp = tempfile::tempdir().unwrap();
        let paths = Paths::from_data_dir(temp.path());
        let dir = temp.path().join("拾光 导出");
        fs::create_dir(&dir).unwrap();
        fs::write(preference(&paths), serde_json::to_vec(&dir).unwrap()).unwrap();
        let png = b"\x89PNG\r\n\x1a\n";
        for name in ["01-年度足迹.png", "01-年度足迹-1.png"] {
            assert_eq!(
                save(&paths, "story-2026-all-trend.png", Some(0), png, None).unwrap(),
                dir.join(name)
            );
        }
        assert!(save(&paths, "story-2026-all-reel.mp4", None, png, None).is_err());
        assert!(save(
            &paths,
            "story-2026-all-reel.webm",
            None,
            &[0x1a, 0x45, 0xdf, 0xa3],
            None,
        )
        .unwrap()
        .starts_with(&dir));
        fs::remove_file(preference(&paths)).unwrap();
        assert_eq!(destination(&paths).unwrap(), paths.reports());
    }
}
