//! 本地应用锁、Windows Hello 解锁、MCP 锁定态联锁与桌面自启管理。
//!
//! 安全设计：
//! - 密码凭据采用 PBKDF2-HMAC-SHA256（随机 16 字节盐，120,000 次迭代，常时间校验）保存于 `<data>/security/app_lock.json`；
//! - 锁定状态实时同步写入 `<data>/security/lock.state`，本地只读 MCP Server 在每次调用前检查该状态标记并拒绝访问；
//! - 「忘记密码」安全重置流程会清除已保存的模型 API Key 与采集器浏览器 Cookie，完整保留 `app.db` 聊天记录；
//! - 开机自启在 Windows 上写入当前用户级 `HKCU\Software\Microsoft\Windows\CurrentVersion\Run`，无需管理员权限。

use crate::config::{clear_all_saved_secrets_with_store, KeyringSecretStore, Paths, SecretStore};
use crate::error::{CoreError, Result};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fs;
use std::time::{SystemTime, UNIX_EPOCH};
use uuid::Uuid;

pub const PBKDF2_ITERATIONS: u32 = 120_000;
pub const MIN_PASSWORD_LEN: usize = 4;
pub const MAX_PASSWORD_LEN: usize = 128;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
struct AppLockRecord {
    version: u32,
    algorithm: String,
    iterations: u32,
    salt_hex: String,
    hash_hex: String,
    updated_at: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
struct LockStateFile {
    locked: bool,
    updated_at: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct AppLockStatus {
    pub configured: bool,
    pub locked: bool,
    pub auto_lock_minutes: u32,
    pub windows_hello_enabled: bool,
    pub windows_hello_supported: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ForgotPasswordResetResult {
    pub cleared_secrets: bool,
    pub cleared_collector: bool,
    pub preserved_database: bool,
}

fn now_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64
}

fn hmac_sha256(key: &[u8], data: &[u8]) -> [u8; 32] {
    const BLOCK_SIZE: usize = 64;
    let mut k = [0u8; BLOCK_SIZE];
    if key.len() > BLOCK_SIZE {
        let hashed = Sha256::digest(key);
        k[..32].copy_from_slice(&hashed);
    } else {
        k[..key.len()].copy_from_slice(key);
    }

    let mut ipad = [0x36u8; BLOCK_SIZE];
    let mut opad = [0x5cu8; BLOCK_SIZE];
    for i in 0..BLOCK_SIZE {
        ipad[i] ^= k[i];
        opad[i] ^= k[i];
    }

    let mut inner = Sha256::new();
    inner.update(ipad);
    inner.update(data);
    let inner_digest = inner.finalize();

    let mut outer = Sha256::new();
    outer.update(opad);
    outer.update(inner_digest);
    let out = outer.finalize();
    let mut res = [0u8; 32];
    res.copy_from_slice(&out);
    res
}

/// 标准 RFC 2898 PBKDF2-HMAC-SHA256（输出 32 字节摘要）。
pub fn pbkdf2_hmac_sha256(password: &[u8], salt: &[u8], iterations: u32) -> [u8; 32] {
    let iters = iterations.max(1);
    let mut salt_block = Vec::with_capacity(salt.len() + 4);
    salt_block.extend_from_slice(salt);
    salt_block.extend_from_slice(&1u32.to_be_bytes());

    let mut u = hmac_sha256(password, &salt_block);
    let mut t = u;
    for _ in 1..iters {
        u = hmac_sha256(password, &u);
        for (dst, src) in t.iter_mut().zip(u.iter()) {
            *dst ^= *src;
        }
    }
    t
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (&x, &y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

fn generate_salt_16() -> [u8; 16] {
    // 组合 CSPRNG UUID v4 与时间戳哈希生成 16 字节随机盐
    let u1 = Uuid::new_v4();
    let u2 = Uuid::new_v4();
    let mut hasher = Sha256::new();
    hasher.update(u1.as_bytes());
    hasher.update(u2.as_bytes());
    hasher.update(now_secs().to_le_bytes());
    let digest = hasher.finalize();
    let mut salt = [0u8; 16];
    salt.copy_from_slice(&digest[..16]);
    salt
}

fn validate_password_strength(password: &str) -> Result<()> {
    let char_count = password.chars().count();
    if char_count < MIN_PASSWORD_LEN {
        return Err(CoreError::Config(format!(
            "应用锁密码长度至少需要 {} 个字符",
            MIN_PASSWORD_LEN
        )));
    }
    if char_count > MAX_PASSWORD_LEN {
        return Err(CoreError::Config(format!(
            "应用锁密码长度不能超过 {} 个字符",
            MAX_PASSWORD_LEN
        )));
    }
    Ok(())
}

/// 当前数据目录是否已启用本地应用锁。
pub fn is_app_lock_configured(paths: &Paths) -> bool {
    paths.lock_config_file().is_file()
}

fn load_lock_record(paths: &Paths) -> Result<Option<AppLockRecord>> {
    let file = paths.lock_config_file();
    if !file.is_file() {
        return Ok(None);
    }
    let raw = fs::read_to_string(&file)?;
    let rec: AppLockRecord = serde_json::from_str(&raw).map_err(|e| {
        CoreError::Config(format!("应用锁配置文件已损坏，无法读取：{}", e))
    })?;
    Ok(Some(rec))
}

fn save_lock_record(paths: &Paths, rec: &AppLockRecord) -> Result<()> {
    let sec_dir = paths.security();
    fs::create_dir_all(&sec_dir)?;
    let target = paths.lock_config_file();
    let tmp = target.with_extension("json.tmp");
    let body = serde_json::to_string_pretty(rec)?;
    fs::write(&tmp, body.as_bytes())?;
    fs::rename(&tmp, &target)?;
    Ok(())
}

/// 首次设置或修改应用锁密码（若已启用，必须提供当前密码进行校验）。
pub fn set_app_lock_password(
    paths: &Paths,
    current_password: Option<&str>,
    new_password: &str,
) -> Result<()> {
    validate_password_strength(new_password)?;
    if is_app_lock_configured(paths) {
        let cur = current_password.unwrap_or("");
        if !verify_app_lock_password(paths, cur)? {
            return Err(CoreError::Config("当前应用锁密码不正确".to_string()));
        }
    }
    let salt = generate_salt_16();
    let hash = pbkdf2_hmac_sha256(new_password.as_bytes(), &salt, PBKDF2_ITERATIONS);
    let rec = AppLockRecord {
        version: 1,
        algorithm: "pbkdf2-hmac-sha256".to_string(),
        iterations: PBKDF2_ITERATIONS,
        salt_hex: hex::encode(salt),
        hash_hex: hex::encode(hash),
        updated_at: now_secs(),
    };
    save_lock_record(paths, &rec)?;
    Ok(())
}

/// 校验输入密码是否与 `<data>/security/app_lock.json` 匹配。
pub fn verify_app_lock_password(paths: &Paths, password: &str) -> Result<bool> {
    let Some(rec) = load_lock_record(paths)? else {
        return Ok(true);
    };
    let salt = hex::decode(&rec.salt_hex)
        .map_err(|_| CoreError::Config("应用锁盐值格式异常".to_string()))?;
    let expected = hex::decode(&rec.hash_hex)
        .map_err(|_| CoreError::Config("应用锁摘要格式异常".to_string()))?;
    let actual = pbkdf2_hmac_sha256(password.as_bytes(), &salt, rec.iterations.max(10_000));
    Ok(constant_time_eq(&actual, &expected))
}

/// 校验密码后关闭本地应用锁，并同步清理 `lock.state`。
pub fn disable_app_lock(paths: &Paths, current_password: &str) -> Result<()> {
    if !is_app_lock_configured(paths) {
        let _ = write_lock_state(paths, false);
        return Ok(());
    }
    if !verify_app_lock_password(paths, current_password)? {
        return Err(CoreError::Config("当前应用锁密码不正确，无法关闭应用锁".to_string()));
    }
    let file = paths.lock_config_file();
    if file.exists() {
        fs::remove_file(file)?;
    }
    write_lock_state(paths, false)?;
    Ok(())
}

/// 同步写入/清除 `<data>/security/lock.state`，供本地只读 MCP Server 联锁检测。
pub fn write_lock_state(paths: &Paths, locked: bool) -> Result<()> {
    let state_file = paths.lock_state_file();
    if locked {
        fs::create_dir_all(paths.security())?;
        let payload = LockStateFile {
            locked: true,
            updated_at: now_secs(),
        };
        let body = serde_json::to_string(&payload)?;
        let tmp = state_file.with_extension("state.tmp");
        fs::write(&tmp, body.as_bytes())?;
        fs::rename(&tmp, &state_file)?;
    } else if state_file.exists() {
        fs::remove_file(&state_file)?;
    }
    Ok(())
}

/// 供 MCP Server 调用：检测当前数据目录是否处于应用锁锁定状态。
/// 若 `app_lock.json` 存在且 `lock.state` 标记为锁定（或损坏），均按安全默认返回 `true`。
pub fn is_mcp_locked(paths: &Paths) -> bool {
    if !is_app_lock_configured(paths) {
        return false;
    }
    let state_file = paths.lock_state_file();
    if !state_file.is_file() {
        return false;
    }
    match fs::read_to_string(&state_file) {
        Ok(raw) => match serde_json::from_str::<LockStateFile>(&raw) {
            Ok(parsed) => parsed.locked,
            // 锁定状态文件存在但无法解析时，出于隐私安全默认视为锁定
            Err(_) => true,
        },
        Err(_) => true,
    }
}

/// 「忘记密码」安全重置：
/// 清除所有已保存的模型 API Key 与采集器 Cookie/登录态，解除应用锁，但完整保留 `app.db` 与聊天记录。
pub fn forgot_password_reset(paths: &Paths) -> Result<ForgotPasswordResetResult> {
    forgot_password_reset_with_store(paths, &KeyringSecretStore)
}

pub fn forgot_password_reset_with_store(
    paths: &Paths,
    store: &dyn SecretStore,
) -> Result<ForgotPasswordResetResult> {
    clear_all_saved_secrets_with_store(paths, store)?;

    let collector_dir = paths.collector();
    let cleared_collector = if collector_dir.exists() {
        let _ = fs::remove_dir_all(&collector_dir);
        let _ = fs::create_dir_all(&collector_dir);
        true
    } else {
        false
    };

    let cfg_file = paths.lock_config_file();
    if cfg_file.exists() {
        fs::remove_file(cfg_file)?;
    }
    write_lock_state(paths, false)?;

    Ok(ForgotPasswordResetResult {
        cleared_secrets: true,
        cleared_collector,
        preserved_database: paths.db().is_file(),
    })
}

/// 当前运行平台是否支持 Windows Hello。
pub fn is_windows_hello_supported() -> bool {
    cfg!(target_os = "windows")
}

/// 调用 Windows Hello（WinRT `UserConsentVerifier`）进行生物识别/PIN 核验。
/// 非 Windows 平台或未配置 Windows Hello 时返回友好提示，便于前端回退到应用密码。
pub fn verify_windows_hello(message: &str) -> Result<bool> {
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        use std::process::Command;
        const CREATE_NO_WINDOW: u32 = 0x08000000;

        let safe_msg = message
            .replace('\'', " ")
            .replace('"', " ")
            .replace(['\r', '\n', ';', '`', '$'], " ");
        let script = format!(
            concat!(
                "$ErrorActionPreference = 'Stop';",
                "[void][Windows.Security.Credentials.UI.UserConsentVerifier,Windows.Security.Credentials.UI,ContentType=WindowsRuntime];",
                "$availTask = [Windows.Security.Credentials.UI.UserConsentVerifier]::CheckAvailabilityAsync();",
                "while ($availTask.Status -eq 0) {{ Start-Sleep -Milliseconds 30 }};",
                "$avail = $availTask.GetResults().ToString();",
                "if ($avail -ne 'Available') {{ Write-Output ('UNAVAILABLE:' + $avail); exit 0 }};",
                "$verifyTask = [Windows.Security.Credentials.UI.UserConsentVerifier]::RequestVerificationAsync('{}');",
                "while ($verifyTask.Status -eq 0) {{ Start-Sleep -Milliseconds 50 }};",
                "Write-Output $verifyTask.GetResults().ToString();"
            ),
            safe_msg
        );

        let output = Command::new("powershell.exe")
            .args([
                "-NoProfile",
                "-NonInteractive",
                "-ExecutionPolicy",
                "Bypass",
                "-Command",
                &script,
            ])
            .creation_flags(CREATE_NO_WINDOW)
            .output()
            .map_err(|e| CoreError::Task(format!("无法拉起 Windows Hello 验证：{}", e)))?;

        let stdout = String::from_utf8_lossy(&output.stdout).trim().to_string();
        if stdout == "Verified" {
            return Ok(true);
        }
        if stdout.starts_with("UNAVAILABLE:") {
            return Err(CoreError::Config(
                "当前设备未启用或不支持 Windows Hello，请使用应用密码解锁".to_string(),
            ));
        }
        if stdout == "Canceled" || stdout == "RetriesExhausted" {
            return Ok(false);
        }
        Err(CoreError::Config(
            "Windows Hello 验证未通过或暂不可用，请改用应用密码解锁".to_string(),
        ))
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = message;
        Err(CoreError::Config(
            "当前系统不支持 Windows Hello，请使用应用密码解锁".to_string(),
        ))
    }
}

/// 在 Windows 上写入或移除当前用户级开机自启注册表项（`HKCU\...\Run`，无需管理员权限）。
pub fn sync_launch_on_startup(enabled: bool) -> Result<()> {
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        use std::process::Command;
        const CREATE_NO_WINDOW: u32 = 0x08000000;
        const RUN_KEY: &str = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run";
        const VALUE_NAME: &str = "QiyuDesktop";

        if enabled {
            let exe = std::env::current_exe().map_err(|e| {
                CoreError::Task(format!("无法定位当前程序路径，无法设置开机自启：{}", e))
            })?;
            let quoted = format!("\"{}\"", exe.display());
            let out = Command::new("reg.exe")
                .args([
                    "add", RUN_KEY, "/v", VALUE_NAME, "/t", "REG_SZ", "/d", &quoted, "/f",
                ])
                .creation_flags(CREATE_NO_WINDOW)
                .output()
                .map_err(|e| CoreError::Task(format!("写入开机自启项失败：{}", e)))?;
            if !out.status.success() {
                return Err(CoreError::Task(format!(
                    "写入 Windows 当前用户开机自启失败：{}",
                    String::from_utf8_lossy(&out.stderr).trim()
                )));
            }
        } else {
            let out = Command::new("reg.exe")
                .args(["delete", RUN_KEY, "/v", VALUE_NAME, "/f"])
                .creation_flags(CREATE_NO_WINDOW)
                .output()
                .map_err(|e| CoreError::Task(format!("移除开机自启项失败：{}", e)))?;
            // 注册表值本就不存在时 reg delete 返回非 0，忽略该场景即可
            let _ = out;
        }
        Ok(())
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = enabled;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{load_config_with_store, save_config_with_store, AppConfig};
    use std::collections::HashMap;
    use std::sync::Mutex;
    use tempfile::tempdir;

    #[derive(Default)]
    struct MemStore(Mutex<HashMap<String, String>>);
    impl SecretStore for MemStore {
        fn get_secret(&self, account: &str) -> std::result::Result<Option<String>, String> {
            Ok(self.0.lock().unwrap().get(account).cloned())
        }
        fn set_secret(&self, account: &str, secret: &str) -> std::result::Result<(), String> {
            self.0
                .lock()
                .unwrap()
                .insert(account.to_string(), secret.to_string());
            Ok(())
        }
        fn delete_secret(&self, account: &str) -> std::result::Result<(), String> {
            self.0.lock().unwrap().remove(account);
            Ok(())
        }
    }

    #[test]
    fn pbkdf2_matches_rfc6070_vector() {
        // RFC 6070 / OpenSSL SHA-256 vector: password="password", salt="salt", c=1
        let derived = pbkdf2_hmac_sha256(b"password", b"salt", 1);
        assert_eq!(
            hex::encode(derived),
            "120fb6cffcf8b32c43e7225256c4f837a86548c92ccc35480805987cb70be17b"
        );
        let derived2 = pbkdf2_hmac_sha256(b"password", b"salt", 2);
        assert_eq!(
            hex::encode(derived2),
            "ae4d0c95af6b46d32d0adff928f06dd02a303f8ef3c251dfd6e2d85a95474c43"
        );
    }

    #[test]
    fn app_lock_lifecycle_and_mcp_lock_state() {
        let dir = tempdir().unwrap();
        let paths = Paths::from_data_dir(dir.path());
        assert!(!is_app_lock_configured(&paths));
        assert!(!is_mcp_locked(&paths));

        // 密码过短拒绝
        assert!(set_app_lock_password(&paths, None, "123").is_err());

        // 首次设置
        set_app_lock_password(&paths, None, "secret-1234").unwrap();
        assert!(is_app_lock_configured(&paths));
        assert!(verify_app_lock_password(&paths, "secret-1234").unwrap());
        assert!(!verify_app_lock_password(&paths, "wrong-pass").unwrap());

        // 写入锁定态 -> MCP 检测为锁定
        write_lock_state(&paths, true).unwrap();
        assert!(is_mcp_locked(&paths));

        // 解锁 -> MCP 恢复放行
        write_lock_state(&paths, false).unwrap();
        assert!(!is_mcp_locked(&paths));

        // 修改密码需旧密码
        assert!(set_app_lock_password(&paths, Some("wrong"), "new-pass-99").is_err());
        set_app_lock_password(&paths, Some("secret-1234"), "new-pass-99").unwrap();
        assert!(verify_app_lock_password(&paths, "new-pass-99").unwrap());

        // 禁用应用锁
        assert!(disable_app_lock(&paths, "secret-1234").is_err());
        disable_app_lock(&paths, "new-pass-99").unwrap();
        assert!(!is_app_lock_configured(&paths));
        assert!(!is_mcp_locked(&paths));
    }

    #[test]
    fn forgot_password_reset_clears_keys_and_collector_but_keeps_db() {
        let dir = tempdir().unwrap();
        let paths = Paths::from_data_dir(dir.path());
        paths.ensure().unwrap();
        let store = MemStore::default();

        let mut cfg = AppConfig::default();
        cfg.llm.api_key = "sk-sensitive-key".into();
        save_config_with_store(&cfg, &paths, &store).unwrap();
        fs::write(paths.collector().join("cookies.json"), "cookie-data").unwrap();
        let conn = crate::db::connect(&paths).unwrap();
        crate::db::set_meta(&conn, "keep_me", "yes").unwrap();
        drop(conn);

        set_app_lock_password(&paths, None, "my-pass-2026").unwrap();
        write_lock_state(&paths, true).unwrap();
        assert!(is_mcp_locked(&paths));

        let res = forgot_password_reset_with_store(&paths, &store).unwrap();
        assert!(res.cleared_secrets);
        assert!(res.cleared_collector);
        assert!(res.preserved_database);

        assert!(!is_app_lock_configured(&paths));
        assert!(!is_mcp_locked(&paths));
        assert!(!paths.collector().join("cookies.json").exists());
        let after_cfg = load_config_with_store(&paths, &store).unwrap();
        assert!(after_cfg.llm.api_key.is_empty());

        // 聊天数据库完整保留
        let conn2 = crate::db::open_readonly(&paths).unwrap().unwrap();
        assert_eq!(
            crate::db::get_meta(&conn2, "keep_me").unwrap().as_deref(),
            Some("yes")
        );
    }
}
