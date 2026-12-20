use douyin_core::config::Paths;
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
};

pub fn prepare(paths: &Paths) -> Result<PathBuf, String> {
    let dir = destination(paths)?;
    if dir == paths.reports() {
        fs::create_dir_all(&dir).map_err(|_| "无法创建报告目录")?;
    }
    Ok(dir)
}
pub fn preference(paths: &Paths) -> PathBuf {
    paths.data.join("story-folder.json")
}

pub fn destination(paths: &Paths) -> Result<PathBuf, String> {
    match fs::read(preference(paths)) {
        Ok(bytes) => serde_json::from_slice::<PathBuf>(&bytes)
            .ok()
            // 外接盘拔出或文件夹被移走时，先提示重选，避免短片编码完成才发现。
            .filter(|p| p.is_absolute() && p.is_dir())
            .ok_or_else(|| "保存位置已失效，请重新选择文件夹".into()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(paths.reports()),
        Err(_) => Err("无法读取保存位置，请检查数据目录".into()),
    }
}

pub fn write_unique(dir: &Path, name: &str, bytes: &[u8]) -> Result<PathBuf, String> {
    let (stem, ext) = name.rsplit_once('.').ok_or("缺少文件扩展名")?;
    for i in 0..1000 {
        let path = if i == 0 {
            dir.join(name)
        } else {
            dir.join(format!("{stem}-{i}.{ext}"))
        };
        match fs::File::create_new(&path) {
            Ok(mut file) => {
                if file.write_all(bytes).and_then(|_| file.sync_all()).is_err() {
                    drop(file);
                    let _ = fs::remove_file(&path);
                    return Err("保存失败，请检查磁盘剩余空间".into());
                }
                return Ok(path);
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(_) => break,
        }
    }
    Err("保存失败，请重新选择可写文件夹".into())
}
