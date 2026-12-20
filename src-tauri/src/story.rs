use crate::state::AppState;
use std::path::{Component, Path, PathBuf};
use std::{fs, io::Write};

#[cfg(feature = "desktop")]
use tauri::ipc::{InvokeBody, Request};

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

/// 计算生效的拾光导出目录：单次请求覆盖 > 配置 `export.story_dir` > 默认 `<data>/reports/`。
pub fn resolve_export_dir(
    state: &AppState,
    override_dir: Option<&str>,
) -> Result<PathBuf, String> {
    if let Some(raw) = override_dir.map(str::trim).filter(|s| !s.is_empty()) {
        return validate_export_dir(raw);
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
    Ok(state.paths().reports())
}

/// 将匿名拾光海报或 AI 脱敏分享图 PNG 原子写入指定目录（不覆盖重名文件），返回完整保存路径。
pub fn save_story_png_impl(
    state: &AppState,
    filename: &str,
    bytes: &[u8],
    override_dir: Option<&str>,
) -> Result<String, String> {
    state.ensure_unlocked()?;
    if !valid_filename(filename) {
        return Err("图片文件名无效".into());
    }
    if !bytes.starts_with(b"\x89PNG\r\n\x1a\n") || bytes.len() > 16 * 1024 * 1024 {
        return Err("图片格式或尺寸无效".into());
    }
    let dir = resolve_export_dir(state, override_dir)?;
    write_unique_png(&dir, filename, bytes).map(|p| p.display().to_string())
}

fn write_unique_png(dir: &Path, filename: &str, bytes: &[u8]) -> Result<PathBuf, String> {
    fs::create_dir_all(dir).map_err(|_| "无法创建导出目录，请检查目录权限")?;
    for i in 0..1000 {
        let name = if i == 0 {
            filename.to_owned()
        } else {
            format!("{}-{i}.png", filename.trim_end_matches(".png"))
        };
        let target = dir.join(&name);
        match fs::File::create_new(&target) {
            Ok(mut file) => {
                file.write_all(bytes)
                    .map_err(|_| "保存图片失败，请检查剩余空间")?;
                return Ok(target);
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(_) => break,
        }
    }
    Err("保存图片失败，请检查导出目录".into())
}

#[cfg(feature = "desktop")]
#[tauri::command]
pub fn export_story(state: tauri::State<AppState>, request: Request<'_>) -> Result<String, String> {
    let filename = request
        .headers()
        .get("x-story-file")
        .and_then(|v| v.to_str().ok())
        .ok_or("缺少图片文件名")?;
    let override_dir = match request
        .headers()
        .get("x-story-dir")
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(encoded) => Some(percent_decode_utf8(encoded)?),
        None => None,
    };
    let InvokeBody::Raw(bytes) = request.body() else {
        return Err("缺少图片".into());
    };
    save_story_png_impl(&state, filename, bytes, override_dir.as_deref())
}

pub fn valid_filename(name: &str) -> bool {
    let Some(stem) = name.strip_suffix(".png") else {
        return false;
    };
    let parts: Vec<_> = stem.split('-').collect();
    match parts.as_slice() {
        [
            "story",
            year,
            "all" | "pair",
            "full" | "trend" | "night" | "chemistry" | "video" | "streak" | "moments",
        ] => year.len() == 4 && year.bytes().all(|c| c.is_ascii_digit()),
        ["ai", "share", date, time] => {
            date.len() == 8
                && date.bytes().all(|c| c.is_ascii_digit())
                && time.len() == 6
                && time.bytes().all(|c| c.is_ascii_digit())
        }
        ["ai", "share", date] => date.len() == 8 && date.bytes().all(|c| c.is_ascii_digit()),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use douyin_core::config::{save_config, Paths};
    use tempfile::tempdir;

    #[test]
    fn only_anonymous_story_and_ai_share_names() {
        assert!(valid_filename("story-2026-all-full.png"));
        assert!(valid_filename("story-2026-all-night.png"));
        assert!(valid_filename("story-2026-pair-chemistry.png"));
        assert!(valid_filename("story-2026-pair-moments.png"));
        assert!(valid_filename("ai-share-20261220-194500.png"));
        assert!(valid_filename("ai-share-20261220.png"));
        for name in [
            "../story-2026-pair-full.png",
            "story-2026-昵称-full.png",
            "story-2026-pair-uid.png",
            "story-2026-pair-full.html",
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

        // 1. 配置自定义导出目录后，默认写入该目录
        let mut cfg = state.load_config().unwrap();
        cfg.export.story_dir = Some(custom_dir.display().to_string());
        save_config(&cfg, &state.paths()).unwrap();

        let saved1 = save_story_png_impl(&state, "story-2026-all-full.png", fake_png, None).unwrap();
        assert_eq!(PathBuf::from(&saved1), custom_dir.join("story-2026-all-full.png"));
        assert!(custom_dir.join("story-2026-all-full.png").exists());

        // 2. 同名二次导出自动递增后缀不覆盖
        let saved2 = save_story_png_impl(&state, "story-2026-all-full.png", fake_png, None).unwrap();
        assert_eq!(
            PathBuf::from(&saved2),
            custom_dir.join("story-2026-all-full-1.png")
        );

        // 3. 单次覆盖目录优先于已保存目录，支持 AI 分享图命名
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

        // 4. 中文路径 Header 百分号解码
        let decoded = percent_decode_utf8("D%3A%5C%E6%8B%BE%E5%85%89%E5%AF%BC%E5%87%BA").unwrap();
        assert_eq!(decoded, "D:\\拾光导出");

        // 5. 拒绝相对路径或含 .. 的目录
        assert!(validate_export_dir("relative/path").is_err());
        assert!(validate_export_dir(&format!("{}/../escape", custom_dir.display())).is_err());
    }
}
