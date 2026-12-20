use crate::state::AppState;
use std::{fs, io::Write};
use tauri::ipc::{InvokeBody, Request};

#[tauri::command]
pub fn export_story(state: tauri::State<AppState>, request: Request<'_>) -> Result<String, String> {
    let filename = request
        .headers()
        .get("x-story-file")
        .and_then(|v| v.to_str().ok())
        .ok_or("缺少图片文件名")?;
    if !valid_filename(filename) {
        return Err("图片文件名无效".into());
    }
    let InvokeBody::Raw(bytes) = request.body() else {
        return Err("缺少图片".into());
    };
    if !bytes.starts_with(b"\x89PNG\r\n\x1a\n") || bytes.len() > 16 * 1024 * 1024 {
        return Err("图片格式或尺寸无效".into());
    }
    let dir = state.paths.reports();
    fs::create_dir_all(&dir).map_err(|_| "无法创建报告目录")?;
    for i in 0..1000 {
        let name = if i == 0 {
            filename.to_owned()
        } else {
            format!("{}-{i}.png", filename.trim_end_matches(".png"))
        };
        match fs::File::create_new(dir.join(&name)) {
            Ok(mut file) => {
                file.write_all(bytes)
                    .map_err(|_| "保存图片失败，请检查剩余空间")?;
                return Ok(name);
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(_) => break,
        }
    }
    Err("保存图片失败，请检查报告目录".into())
}

fn valid_filename(name: &str) -> bool {
    let Some(stem) = name.strip_suffix(".png") else {
        return false;
    };
    let parts: Vec<_> = stem.split('-').collect();
    matches!(
        parts.as_slice(),
        [
            "story",
            year,
            "all" | "pair",
            "full" | "trend" | "night" | "chemistry" | "video" | "streak" | "moments"
        ] if year.len() == 4 && year.bytes().all(|c| c.is_ascii_digit())
    )
}

#[test]
fn only_anonymous_story_names() {
    assert!(valid_filename("story-2026-all-full.png"));
    assert!(valid_filename("story-2026-all-night.png"));
    assert!(valid_filename("story-2026-pair-chemistry.png"));
    assert!(valid_filename("story-2026-pair-moments.png"));
    for name in [
        "../story-2026-pair-full.png",
        "story-2026-昵称-full.png",
        "story-2026-pair-uid.png",
        "story-2026-pair-full.html",
    ] {
        assert!(!valid_filename(name));
    }
}
