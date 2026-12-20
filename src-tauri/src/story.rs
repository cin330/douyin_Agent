//! 拾光导出只接受固定的匿名文件名。目标目录只能通过系统目录选择器更改。
use crate::state::AppState;
use douyin_core::{config::Paths, media};
use std::{fs, path::PathBuf};
use tauri::ipc::{InvokeBody, Request};
use tauri_plugin_dialog::DialogExt;

use crate::story_files::{destination, preference, prepare, write_unique};

#[tauri::command]
pub fn story_directory(state: tauri::State<AppState>) -> Result<PathBuf, String> {
    destination(&state.paths)
}

#[tauri::command]
pub async fn choose_story_directory(
    app: tauri::AppHandle,
    state: tauri::State<'_, AppState>,
    reset: bool,
) -> Result<Option<PathBuf>, String> {
    let paths = &state.paths;
    if media::locked(paths) {
        return Err("应用已锁定".into());
    }
    let file = preference(paths);
    if reset {
        if file.exists() {
            fs::remove_file(file).map_err(|_| "无法恢复默认目录，请检查数据目录权限")?;
        }
        return Ok(Some(paths.reports()));
    }
    let mut picker = app.dialog().file().set_title("选择拾光导出文件夹");
    if let Ok(dir) = destination(paths) {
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
    Ok(Some(path))
}

const CHAPTERS: [&str; 6] = [
    "01-年度足迹.png",
    "02-深夜与节律.png",
    "03-双向天平.png",
    "04-共鸣与口头禅.png",
    "05-连续火花.png",
    "06-年度关键词与切片.png",
];

fn valid_filename(name: &str) -> bool {
    let Some((stem, ext)) = name.rsplit_once('.') else {
        return false;
    };
    let parts: Vec<_> = stem.split('-').collect();
    matches!(parts.as_slice(),["story",year,"all"|"pair",slug]
    if year.len()==4 && year.bytes().all(|b|b.is_ascii_digit()) && match ext{
        "png"=>matches!(*slug,"trend"|"night"|"chemistry"|"video"|"streak"|"moments"|"full"|"grid2"|"grid3"),
        "mp4"|"webm"=>*slug=="reel",
        _=>false
    })
}
fn save(
    paths: &Paths,
    filename: &str,
    chapter: Option<usize>,
    bytes: &[u8],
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
    let dir = prepare(paths)?;
    write_unique(&dir, name, bytes)
}
#[tauri::command]
pub fn export_story(
    state: tauri::State<AppState>,
    request: Request<'_>,
) -> Result<PathBuf, String> {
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
    let InvokeBody::Raw(bytes) = request.body() else {
        return Err("缺少导出内容".into());
    };
    save(&state.paths, filename, chapter, bytes)
}

#[test]
fn only_anonymous_story_names() {
    for name in [
        "story-2026-all-full.png",
        "story-2026-pair-night.png",
        "story-2026-all-grid3.png",
        "story-2026-all-reel.mp4",
        "story-2026-pair-reel.webm",
    ] {
        assert!(valid_filename(name))
    }
    for name in [
        "../story-2026-pair-full.png",
        "story-2026-昵称-full.png",
        "story-2026-pair-uid.png",
        "story-2026-pair-full.html",
        "story-2026-pair-full.mp4",
    ] {
        assert!(!valid_filename(name))
    }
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
            save(&paths, "story-2026-all-trend.png", Some(0), png).unwrap(),
            dir.join(name)
        );
    }
    assert!(save(&paths, "story-2026-all-reel.mp4", None, png).is_err());
    assert!(save(
        &paths,
        "story-2026-all-reel.webm",
        None,
        &[0x1a, 0x45, 0xdf, 0xa3]
    )
    .unwrap()
    .starts_with(&dir));
    fs::remove_file(preference(&paths)).unwrap();
    assert_eq!(destination(&paths).unwrap(), paths.reports());
}

/// 分享原话先按本地 Masker 规则处理，再由前端短语白名单筛选。
#[tauri::command]
pub fn mask_story_lines(lines: Vec<String>) -> Vec<String> {
    let mut masker = douyin_core::masking::Masker::default();
    lines.into_iter().map(|s| masker.mask(&s)).collect()
}
