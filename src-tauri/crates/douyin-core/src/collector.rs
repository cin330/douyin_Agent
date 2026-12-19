//! 采集 Sidecar 适配层（参照 `core/collector/runner.py`、`errors.py`、`cookies.py`）。
//!
//! - 严格遵守 ChatLab v0.0.2 JSONL 契约，分析层不读取采集器的 `chat.db`；
//! - 逐行转发输出并解析 `@@` JSON 事件，保留中文错误提示与含逗号会话名（逐个 `--name=` 传参）；
//! - 取消时先写入 `DOUYIN_AGENT_CANCEL_FILE` 给采集子进程优雅收尾时间，超时后再结束进程树；
//! - 内置三种格式的 Cookie 解析器，Cookie 经临时文件传递并在退出后立即删除。

use crate::config::{load_config, Paths};
use crate::error::{CoreError, Result};
use regex::{Regex, RegexBuilder};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::OnceLock;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::Command;
use tokio_util::sync::CancellationToken;

pub const CANCEL_ENV: &str = "DOUYIN_AGENT_CANCEL_FILE";
pub const DEFAULT_COOKIE_LIFETIME: i64 = 60 * 86400;
const HTTP_ONLY_PREFIXES: &[&str] = &["sessionid", "sid_", "ssid_", "uid_tt", "odin_tt"];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hint {
    pub message: &'static str,
    pub fatal: bool,
}

const LOGIN_INVALID: &str = "抖音登录已失效：请到「记忆同步」重新扫码登录，然后再采集";
const PAGE_CHANGED: &str =
    "私信页的会话列表没有加载出来：可能是网络慢，也可能是抖音页面改版了。请稍后再试，一直这样的话请更新程序";

fn error_rules() -> &'static Vec<(Regex, Hint)> {
    static RULES: OnceLock<Vec<(Regex, Hint)>> = OnceLock::new();
    RULES.get_or_init(|| {
        let ci = |pat: &str| RegexBuilder::new(pat).case_insensitive(true).build().unwrap();
        let cs = |pat: &str| Regex::new(pat).unwrap();
        vec![
            (
                ci(r"ProcessSingleton|user data directory is already in use|profile is already in use|exitCode=21"),
                Hint {
                    message: "采集用的浏览器还开着（或者上次没有正常关闭）：请关掉之前弹出的浏览器窗口，再试一次",
                    fatal: false,
                },
            ),
            (
                ci(r"distribution '?[\w-]+'? is not found|Executable doesn't exist"),
                Hint {
                    message: "没找到可用的浏览器：请安装或更新 Microsoft Edge（Windows 自带），然后再试",
                    fatal: false,
                },
            ),
            (
                ci(r"Target page, context or browser has been closed|Browser has been closed|browser has disconnected"),
                Hint {
                    message: "浏览器窗口被关掉了，采集已中断。重新开始即可，已经采完的会话不会丢",
                    fatal: false,
                },
            ),
            (
                cs(r"net::ERR_(INTERNET_DISCONNECTED|NAME_NOT_RESOLVED|CONNECTION_\w+|PROXY_\w+|TIMED_OUT|NETWORK_CHANGED|ADDRESS_UNREACHABLE)"),
                Hint {
                    message: "连不上抖音：请检查网络（如果开了代理或加速器，先关掉试试），然后再试",
                    fatal: false,
                },
            ),
            (
                cs(r"Timeout \d+ms exceeded"),
                Hint {
                    message: "抖音页面加载超时：网络可能比较慢，请稍后再试",
                    fatal: false,
                },
            ),
            (
                cs(r"\[-\] 登录超时"),
                Hint {
                    message: LOGIN_INVALID,
                    fatal: true,
                },
            ),
            (
                cs(r"页面有二维码|页面有登录按钮"),
                Hint {
                    message: LOGIN_INVALID,
                    fatal: false,
                },
            ),
            (
                cs(r"页面有验证码|触发了风控"),
                Hint {
                    message: "抖音要求人工验证（滑块或验证码），可能是短时间内采集太多：请过一段时间再采，或在弹出的浏览器里手动完成验证",
                    fatal: false,
                },
            ),
            (
                cs(r"抖音接口拒绝了请求"),
                Hint {
                    message: "抖音暂时拒绝了采集请求（可能是频率限制），后面的会话没有采；已经采完的照常导入。请过半小时左右再采剩下的",
                    fatal: false,
                },
            ),
            (
                cs(r"\[-\] 未找到会话$"),
                Hint {
                    message: PAGE_CHANGED,
                    fatal: true,
                },
            ),
            (
                cs(r"等待会话列表超时（已重试 3 次）|IM SDK 完全未加载|可能是抖音改了类名"),
                Hint {
                    message: PAGE_CHANGED,
                    fatal: false,
                },
            ),
            (
                cs(r"没有匹配的会话"),
                Hint {
                    message: "在会话列表里没找到你选的会话：对方可能改了昵称。请先点「刷新会话列表」，再重新选择",
                    fatal: true,
                },
            ),
            (
                cs(r"无法找到会话「"),
                Hint {
                    message: "有会话在私信页里没找到（可能改了昵称），已跳过：刷新会话列表后可以单独再采一次",
                    fatal: false,
                },
            ),
            (
                cs(r"未能获取 short_id"),
                Hint {
                    message: "有会话没能拉取到消息，已跳过（之前采集的记录不受影响）：稍后可以单独再采一次",
                    fatal: false,
                },
            ),
        ]
    })
}

pub fn match_hint(line: &str) -> Option<Hint> {
    for (re, hint) in error_rules() {
        if re.is_match(line) {
            return Some(hint.clone());
        }
    }
    None
}

// ———— Cookie 解析（兼容 Header 字符串、扩展 JSON 数组、Netscape cookies.txt）————

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ParsedCookie {
    pub name: String,
    pub value: String,
    pub domain: String,
    pub path: String,
    pub expires: i64,
    pub http_only: bool,
    pub secure: bool,
    pub same_site: String,
}

fn is_douyin_domain(domain: &str) -> bool {
    let d = domain.trim_start_matches('.').to_ascii_lowercase();
    d == "douyin.com" || d.ends_with(".douyin.com")
}

fn make_cookie(
    name: String,
    value: String,
    domain: String,
    path: String,
    expires: Option<f64>,
    http_only: Option<bool>,
    mut secure: bool,
    same_site: &str,
) -> ParsedCookie {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64;
    let exp = match expires {
        Some(e) if (e as i64) > now => e as i64,
        _ => now + DEFAULT_COOKIE_LIFETIME,
    };
    let ho = http_only.unwrap_or_else(|| {
        HTTP_ONLY_PREFIXES
            .iter()
            .any(|pre| name.starts_with(pre))
    });
    let ss = match same_site.to_ascii_lowercase().as_str() {
        "strict" => "Strict",
        "none" | "no_restriction" => {
            secure = true;
            "None"
        }
        _ => "Lax",
    };
    ParsedCookie {
        name,
        value,
        domain,
        path: if path.is_empty() { "/".into() } else { path },
        expires: exp,
        http_only: ho,
        secure,
        same_site: ss.to_string(),
    }
}

pub fn parse_cookies(raw: &str) -> Result<Vec<ParsedCookie>> {
    let text = raw.trim().trim_start_matches('\u{feff}');
    if text.is_empty() {
        return Err(CoreError::Cookie(
            "没有内容：请把复制的 Cookie 粘贴进来".to_string(),
        ));
    }

    let cookies = if text.starts_with('[') || text.starts_with('{') {
        let val: Value = serde_json::from_str(text).map_err(|_| {
            CoreError::Cookie("看起来是 JSON，但格式不完整：请重新导出后整段复制".to_string())
        })?;
        let arr = match val {
            Value::Array(a) => a,
            Value::Object(mut m) => match m.remove("cookies") {
                Some(Value::Array(a)) => a,
                _ => {
                    return Err(CoreError::Cookie(
                        "JSON 格式不认识：应该是浏览器扩展导出的 cookie 数组".to_string(),
                    ))
                }
            },
            _ => {
                return Err(CoreError::Cookie(
                    "JSON 格式不认识：应该是浏览器扩展导出的 cookie 数组".to_string(),
                ))
            }
        };
        let mut out = Vec::new();
        for item in arr {
            let Some(obj) = item.as_object() else { continue };
            let Some(name) = obj.get("name").and_then(Value::as_str).filter(|s| !s.is_empty())
            else {
                continue;
            };
            let domain = obj
                .get("domain")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .unwrap_or(".douyin.com");
            if !is_douyin_domain(domain) {
                continue;
            }
            let value = obj.get("value").and_then(Value::as_str).unwrap_or("");
            let path = obj.get("path").and_then(Value::as_str).unwrap_or("/");
            let exp = obj
                .get("expirationDate")
                .or_else(|| obj.get("expires"))
                .and_then(Value::as_f64);
            let ho = obj.get("httpOnly").and_then(Value::as_bool);
            let secure = obj.get("secure").and_then(Value::as_bool).unwrap_or(true);
            let ss = obj
                .get("sameSite")
                .and_then(Value::as_str)
                .unwrap_or("lax");
            out.push(make_cookie(
                name.to_string(),
                value.to_string(),
                domain.to_string(),
                path.to_string(),
                exp,
                ho,
                secure,
                ss,
            ));
        }
        out
    } else if text.contains('\t') {
        let mut out = Vec::new();
        for raw_line in text.lines() {
            let (http_only, line) = if let Some(rest) = raw_line.strip_prefix("#HttpOnly_") {
                (Some(true), rest)
            } else if raw_line.starts_with('#') || raw_line.trim().is_empty() {
                continue;
            } else {
                (None, raw_line)
            };
            let fields: Vec<&str> = line.split('\t').collect();
            if fields.len() < 7 || !is_douyin_domain(fields[0]) {
                continue;
            }
            let exp = fields[4].parse::<f64>().ok();
            let secure = fields[3].eq_ignore_ascii_case("TRUE");
            out.push(make_cookie(
                fields[5].to_string(),
                fields[6].trim_end_matches('\r').to_string(),
                fields[0].to_string(),
                fields[2].to_string(),
                exp,
                http_only,
                secure,
                "lax",
            ));
        }
        out
    } else {
        let body = if text.len() >= 7 && text[..7].eq_ignore_ascii_case("cookie:") {
            &text[7..]
        } else {
            text
        };
        let mut out = Vec::new();
        for part in body.replace('\n', ";").split(';') {
            if let Some((name, value)) = part.trim().split_once('=') {
                let n = name.trim();
                if !n.is_empty() {
                    out.push(make_cookie(
                        n.to_string(),
                        value.trim().to_string(),
                        ".douyin.com".to_string(),
                        "/".to_string(),
                        None,
                        None,
                        true,
                        "lax",
                    ));
                }
            }
        }
        out
    };

    if cookies.is_empty() {
        return Err(CoreError::Cookie(
            "没有找到抖音（douyin.com）的 Cookie：请确认是在抖音网页上复制的".to_string(),
        ));
    }
    let has_session = cookies
        .iter()
        .any(|c| (c.name == "sessionid" || c.name == "sessionid_ss") && !c.value.is_empty());
    if !has_session {
        return Err(CoreError::Cookie(
            "里面没有登录信息（sessionid）：请确认浏览器里已经登录抖音，并且复制的是完整的 Cookie"
                .to_string(),
        ));
    }
    Ok(cookies)
}

// ———— 采集器子进程调用 ————

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CollectorConversation {
    pub id: String,
    pub name: String,
}

/// 读取最近一次刷新保存的 `data/collector/conversations.json`。
pub fn cached_conversations(paths: &Paths) -> Vec<CollectorConversation> {
    let path = paths.collector().join("conversations.json");
    let Ok(text) = fs::read_to_string(path) else {
        return Vec::new();
    };
    let Ok(val) = serde_json::from_str::<Value>(&text) else {
        return Vec::new();
    };
    val.get("items")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|item| {
                    let nick = item.get("nickname").and_then(Value::as_str)?.trim();
                    if nick.is_empty() {
                        return None;
                    }
                    let id = item
                        .get("id")
                        .or_else(|| item.get("conv_id"))
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                        .unwrap_or(nick);
                    Some(CollectorConversation {
                        id: id.to_string(),
                        name: nick.to_string(),
                    })
                })
                .collect()
        })
        .unwrap_or_default()
}

/// 采集子进程启动运行时描述（优先打包后的精简 Sidecar，开发环境回退 `.venv` / `uv` / 系统 Python）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CollectorRuntime {
    pub program: PathBuf,
    pub prefix_args: Vec<String>,
    pub workdir: PathBuf,
    /// 是否为独立打包的精简 Python（启动时隔离宿主 `PYTHON*` 环境变量）
    pub isolated: bool,
}

fn find_sidecar_in_dir(sidecar_root: &Path) -> Option<CollectorRuntime> {
    let app_dir = sidecar_root.join("app");
    if !app_dir.join("core").join("collector").join("worker.py").is_file() {
        return None;
    }
    let py_candidates = [
        sidecar_root.join(".venv").join("Scripts").join("python.exe"),
        sidecar_root.join(".venv").join("bin").join("python"),
        sidecar_root.join("python").join("python.exe"),
        sidecar_root.join("python").join("python"),
    ];
    for py in py_candidates {
        if py.is_file() {
            return Some(CollectorRuntime {
                program: py,
                prefix_args: vec!["-E".to_string(), "-s".to_string()],
                workdir: app_dir,
                isolated: true,
            });
        }
    }
    None
}

fn executable_on_path(bin: &str) -> bool {
    let Some(path_var) = std::env::var_os("PATH") else {
        return false;
    };
    for dir in std::env::split_paths(&path_var) {
        if dir.join(bin).is_file() {
            return true;
        }
        #[cfg(windows)]
        if dir.join(format!("{}.exe", bin)).is_file() {
            return true;
        }
    }
    false
}

/// 探测采集器 Sidecar 运行时：
/// 1. `DOUYIN_COLLECTOR_PYTHON` 显式覆盖；
/// 2. 打包后的精简 Sidecar 目录（配合 `scripts/build_collector_sidecar.py` 与 `tauri.conf.json`）；
/// 3. 旧版打包 `python/` 目录；
/// 4. 仓库开发 `.venv/`；
/// 5. 开发环境 `uv run python`；
/// 6. 系统 `python` / `python3`。
pub fn resolve_sidecar(paths: &Paths) -> CollectorRuntime {
    if let Ok(env_py) = std::env::var("DOUYIN_COLLECTOR_PYTHON") {
        let p = PathBuf::from(&env_py);
        if p.is_file() {
            let workdir = std::env::var_os("DOUYIN_COLLECTOR_APP_DIR")
                .map(PathBuf::from)
                .filter(|d| d.is_dir())
                .unwrap_or_else(|| paths.root.clone());
            return CollectorRuntime {
                program: p,
                prefix_args: Vec::new(),
                workdir,
                isolated: false,
            };
        }
    }

    // 优先探测打包后的精简 Sidecar 目录（含安装目录、resources/ 与 dist/collector-sidecar）
    let mut sidecar_roots = Vec::new();
    if let Ok(exe) = std::env::current_exe() {
        if let Some(exe_dir) = exe.parent() {
            sidecar_roots.push(exe_dir.join("collector-sidecar"));
            sidecar_roots.push(exe_dir.join("resources").join("collector-sidecar"));
        }
    }
    sidecar_roots.push(paths.root.join("collector-sidecar"));
    sidecar_roots.push(paths.root.join("resources").join("collector-sidecar"));
    sidecar_roots.push(paths.root.join("dist").join("collector-sidecar"));

    for root in sidecar_roots {
        if let Some(rt) = find_sidecar_in_dir(&root) {
            return rt;
        }
    }

    // 旧版打包独立 Python
    for bundled in [
        paths.root.join("python").join("python.exe"),
        paths.root.join("python").join("python"),
    ] {
        if bundled.is_file() {
            return CollectorRuntime {
                program: bundled,
                prefix_args: vec!["-E".to_string(), "-s".to_string()],
                workdir: paths.root.clone(),
                isolated: true,
            };
        }
    }

    // 开发环境 .venv
    for dev_py in [
        paths.root.join(".venv").join("Scripts").join("python.exe"),
        paths.root.join(".venv").join("bin").join("python"),
    ] {
        if dev_py.is_file() {
            return CollectorRuntime {
                program: dev_py,
                prefix_args: Vec::new(),
                workdir: paths.root.clone(),
                isolated: false,
            };
        }
    }

    // 开发环境 uv 回退
    if paths.root.join("pyproject.toml").is_file() && executable_on_path("uv") {
        return CollectorRuntime {
            program: PathBuf::from("uv"),
            prefix_args: vec!["run".to_string(), "python".to_string()],
            workdir: paths.root.clone(),
            isolated: false,
        };
    }

    CollectorRuntime {
        program: PathBuf::from(if cfg!(windows) { "python" } else { "python3" }),
        prefix_args: Vec::new(),
        workdir: paths.root.clone(),
        isolated: false,
    }
}

/// 兼容旧签名：返回探测到的 Python 可执行文件路径。
pub fn resolve_python(paths: &Paths) -> PathBuf {
    resolve_sidecar(paths).program
}

fn browser_channel_env(paths: &Paths) -> String {
    let pref = load_config(paths)
        .map(|c| c.collector.browser_channel)
        .unwrap_or_else(|_| "auto".to_string());
    let saved = paths.collector().join("browser_channel.txt");
    let ch = if pref == "auto" {
        fs::read_to_string(&saved)
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| if cfg!(windows) { "msedge" } else { "chrome" }.to_string())
    } else {
        pref
    };
    if ch == "chromium" {
        String::new()
    } else {
        ch
    }
}

fn cancel_grace_secs(cmd: &str) -> u64 {
    match cmd {
        "extract" => 90,
        "export" => 30,
        "voices" => 60,
        "list" | "conversations" => 30,
        "login" => 15,
        _ => 10,
    }
}

#[derive(Debug, Clone)]
pub struct WorkerOutput {
    pub exit_code: i32,
    pub fatal_hint: Option<String>,
    pub error_message: Option<String>,
    pub hints: Vec<String>,
    pub events: Vec<Value>,
    pub stderr_tail: Vec<String>,
}

impl WorkerOutput {
    /// 按优先级选取最适合展示给用户的错误说明：致命提示 > worker @@error 事件 > 友好提示 > stderr 末尾 > 默认文案。
    pub fn failure_message(&self, fallback: &str) -> String {
        if let Some(fatal) = self.fatal_hint.as_deref().filter(|s| !s.trim().is_empty()) {
            return fatal.to_string();
        }
        if let Some(err) = self
            .error_message
            .as_deref()
            .filter(|s| !s.trim().is_empty())
        {
            return err.to_string();
        }
        if let Some(hint) = self.hints.iter().find(|s| !s.trim().is_empty()) {
            return hint.clone();
        }
        if let Some(last_err) = self
            .stderr_tail
            .iter()
            .rev()
            .find(|s| !s.trim().is_empty())
        {
            return format!("{}（{}）", fallback, last_err.trim());
        }
        fallback.to_string()
    }
}

/// 强制清理采集子进程及其子进程树（Windows 下清理 Playwright Node 驱动与 Edge 残留进程）。
async fn kill_process_tree(child: &mut tokio::process::Child) {
    #[cfg(windows)]
    if let Some(pid) = child.id() {
        let mut killer = Command::new("taskkill");
        killer
            .args(["/F", "/T", "/PID", &pid.to_string()])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        const CREATE_NO_WINDOW: u32 = 0x08000000;
        killer.creation_flags(CREATE_NO_WINDOW);
        let _ = killer.status().await;
    }
    let _ = child.kill().await;
}

/// 启动 Python 采集 Sidecar（`core.collector.worker`），解析 `@@` 事件与中文提示，支持优雅取消。
pub async fn run_worker<FL, FE>(
    paths: &Paths,
    args: &[String],
    cancel: Option<CancellationToken>,
    mut on_line: FL,
    mut on_event: FE,
) -> Result<WorkerOutput>
where
    FL: FnMut(&str) + Send,
    FE: FnMut(&Value) + Send,
{
    paths.ensure()?;
    let runtime = resolve_sidecar(paths);
    let cancel_file = paths
        .logs()
        .join(format!(".collector_cancel_{}.flag", uuid::Uuid::new_v4()));
    let _ = fs::remove_file(&cancel_file);

    let mut cmd = Command::new(&runtime.program);
    if runtime.isolated {
        for (k, _) in std::env::vars() {
            if k.to_ascii_uppercase().starts_with("PYTHON") {
                cmd.env_remove(&k);
            }
        }
    }
    cmd.args(&runtime.prefix_args)
        .arg("-m")
        .arg("core.collector.worker")
        .args(args)
        .current_dir(&runtime.workdir)
        .env("DOUYIN_COLLECTOR_DATA_DIR", paths.collector())
        .env("DOUYIN_BROWSER_CHANNEL", browser_channel_env(paths))
        .env("PYTHONUTF8", "1")
        .env("PYTHONUNBUFFERED", "1")
        .env(CANCEL_ENV, &cancel_file)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    #[cfg(windows)]
    {
        const CREATE_NO_WINDOW: u32 = 0x08000000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }

    let mut child = cmd.spawn().map_err(|e| {
        CoreError::Collector(format!(
            "无法启动采集子进程（{}）：{}。请确认采集器运行环境已就绪",
            runtime.program.display(),
            e
        ))
    })?;

    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| CoreError::Collector("无法读取采集子进程输出".to_string()))?;
    let mut reader = BufReader::new(stdout).lines();

    // 并发排空 stderr，防止子进程输出较多诊断日志时写满管道缓冲区导致死锁
    let stderr_handle = child.stderr.take().map(|stderr| {
        tokio::spawn(async move {
            let mut err_reader = BufReader::new(stderr).lines();
            let mut tail: Vec<String> = Vec::new();
            let mut stderr_hints: Vec<Hint> = Vec::new();
            while let Ok(Some(line)) = err_reader.next_line().await {
                if let Some(h) = match_hint(&line) {
                    stderr_hints.push(h);
                }
                if tail.len() >= 32 {
                    tail.remove(0);
                }
                tail.push(line);
            }
            (tail, stderr_hints)
        })
    });

    let mut shown: HashSet<String> = HashSet::new();
    let mut hints = Vec::new();
    let mut events = Vec::new();
    let mut fatal_hint = None;
    let mut error_message: Option<String> = None;

    let subcmd = args.first().map(String::as_str).unwrap_or("");
    let grace = Duration::from_secs(cancel_grace_secs(subcmd));
    let mut cancel_deadline: Option<tokio::time::Instant> = None;

    loop {
        let next_line = if let Some(ref token) = cancel {
            if let Some(deadline) = cancel_deadline {
                match tokio::time::timeout_at(deadline, reader.next_line()).await {
                    Ok(res) => res,
                    Err(_) => {
                        on_line("⏹ 等太久了，强制结束采集子进程树");
                        kill_process_tree(&mut child).await;
                        break;
                    }
                }
            } else {
                tokio::select! {
                    _ = token.cancelled() => {
                        let _ = fs::write(&cancel_file, "cancel");
                        cancel_deadline = Some(tokio::time::Instant::now() + grace);
                        on_line(&format!("⏹ 收到取消，正在安全地停下（最多等 {} 秒）……", grace.as_secs()));
                        continue;
                    }
                    res = reader.next_line() => res,
                }
            }
        } else {
            reader.next_line().await
        };

        match next_line {
            Ok(Some(line)) => {
                if let Some(json_str) = line.strip_prefix("@@") {
                    if let Ok(evt) = serde_json::from_str::<Value>(json_str) {
                        let is_err_evt = evt.get("event").and_then(Value::as_str) == Some("error");
                        if is_err_evt {
                            if let Some(msg) = evt
                                .get("message")
                                .and_then(Value::as_str)
                                .map(str::trim)
                                .filter(|s| !s.is_empty())
                            {
                                error_message = Some(msg.to_string());
                            }
                        }
                        let is_dup_err = is_err_evt
                            && evt
                                .get("message")
                                .and_then(Value::as_str)
                                .is_some_and(|m| shown.contains(m));
                        if !is_dup_err {
                            on_event(&evt);
                            events.push(evt);
                        }
                        continue;
                    }
                }
                on_line(&line);
                if let Some(hint) = match_hint(&line) {
                    if shown.insert(hint.message.to_string()) {
                        hints.push(hint.message.to_string());
                        if hint.fatal && fatal_hint.is_none() {
                            fatal_hint = Some(hint.message.to_string());
                        }
                        let evt = json!({
                            "event": "hint",
                            "message": hint.message,
                            "fatal": hint.fatal,
                        });
                        on_event(&evt);
                        events.push(evt);
                    }
                }
            }
            Ok(None) => break,
            Err(_) => break,
        }
    }

    let status = child.wait().await?;
    let (stderr_tail, stderr_hints) = match stderr_handle {
        Some(h) => h.await.unwrap_or_default(),
        None => (Vec::new(), Vec::new()),
    };
    for hint in stderr_hints {
        if shown.insert(hint.message.to_string()) {
            hints.push(hint.message.to_string());
            if hint.fatal && fatal_hint.is_none() {
                fatal_hint = Some(hint.message.to_string());
            }
        }
    }
    let _ = fs::remove_file(&cancel_file);

    if cancel_deadline.is_some() {
        return Err(CoreError::Cancelled);
    }

    Ok(WorkerOutput {
        exit_code: status.code().unwrap_or(-1),
        fatal_hint,
        error_message,
        hints,
        events,
        stderr_tail,
    })
}

/// 写入临时 Cookie 文件并通知采集子进程导入，完成后无论成功失败都删除临时文件。
pub async fn import_cookies_via_worker(
    paths: &Paths,
    raw_cookie: &str,
    cancel: Option<CancellationToken>,
) -> Result<()> {
    paths.ensure()?;
    let cookies = parse_cookies(raw_cookie)?;
    let tmp = paths
        .collector()
        .join(format!(".cookie_import_{}.json", uuid::Uuid::new_v4()));
    let json_text = serde_json::to_string(&cookies)?;
    fs::write(&tmp, json_text.as_bytes())?;

    let args = vec![
        "cookie-login".to_string(),
        "--file".to_string(),
        tmp.display().to_string(),
    ];
    let res = run_worker(paths, &args, cancel, |_| {}, |_| {}).await;
    let _ = fs::remove_file(&tmp);

    let out = res?;
    if let Some(fatal) = out.fatal_hint.clone() {
        return Err(CoreError::Collector(fatal));
    }
    if out.exit_code != 0 {
        let msg = out.failure_message(&format!("Cookie 导入失败（退出码 {}）", out.exit_code));
        return Err(CoreError::Collector(msg));
    }
    Ok(())
}

/// 构造 `list` 子进程参数：刷新抖音会话列表并持久化到 `conversations.json`。
pub fn build_list_args(out_file: &Path) -> Vec<String> {
    vec![
        "list".to_string(),
        "--out".to_string(),
        out_file.display().to_string(),
    ]
}

/// 构造 `extract` 子进程参数：每个会话名单独 `--name=...`，避免含逗号昵称被拆碎。
pub fn build_extract_args(names: &[String], incremental: bool) -> Vec<String> {
    let mut args = vec!["extract".to_string()];
    if incremental {
        args.push("--incremental".to_string());
    }
    for name in names {
        args.push(format!("--name={}", name));
    }
    args
}

/// 构造 `export` 子进程参数：与 `core/collector/worker.py` 的 `--out-dir` + 逐个 `--name=` 对齐。
pub fn build_export_args(names: &[String], out_dir: &Path) -> Vec<String> {
    let mut args = vec![
        "export".to_string(),
        "--out-dir".to_string(),
        out_dir.display().to_string(),
    ];
    for name in names {
        args.push(format!("--name={}", name));
    }
    args
}

fn parse_event_conversations(events: &[Value]) -> Vec<CollectorConversation> {
    for evt in events.iter().rev() {
        if evt.get("event").and_then(Value::as_str) != Some("conversations") {
            continue;
        }
        if let Some(arr) = evt.get("items").and_then(Value::as_array) {
            return arr
                .iter()
                .filter_map(|item| {
                    let nick = item.get("nickname").and_then(Value::as_str)?.trim();
                    if nick.is_empty() {
                        return None;
                    }
                    let id = item
                        .get("id")
                        .or_else(|| item.get("conv_id"))
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                        .unwrap_or(nick);
                    Some(CollectorConversation {
                        id: id.to_string(),
                        name: nick.to_string(),
                    })
                })
                .collect();
        }
    }
    Vec::new()
}

/// 调用 `core.collector.worker list --out <conversations.json>` 实时拉取抖音会话列表。
pub async fn refresh_conversations(
    paths: &Paths,
    cancel: Option<CancellationToken>,
) -> Result<Vec<CollectorConversation>> {
    paths.ensure()?;
    let out_file = paths.collector().join("conversations.json");
    let args = build_list_args(&out_file);
    let out = run_worker(paths, &args, cancel, |_| {}, |_| {}).await?;
    if let Some(fatal) = out.fatal_hint.clone() {
        return Err(CoreError::Collector(fatal));
    }
    if out.exit_code != 0 {
        let msg = out.failure_message(&format!(
            "刷新会话列表失败（退出码 {}），请确认已登录抖音后重试",
            out.exit_code
        ));
        return Err(CoreError::Collector(msg));
    }
    let from_file = cached_conversations(paths);
    if !from_file.is_empty() {
        return Ok(from_file);
    }
    Ok(parse_event_conversations(&out.events))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_cookies_supports_header_json_and_netscape() {
        let h = "Cookie: sessionid=abc123; ttwid=xyz";
        let c1 = parse_cookies(h).unwrap();
        assert_eq!(c1.len(), 2);
        assert!(c1[0].http_only);

        let j = r#"[{"name":"sessionid","value":"s1","domain":".douyin.com"}]"#;
        let c2 = parse_cookies(j).unwrap();
        assert_eq!(c2[0].value, "s1");

        let n = "#HttpOnly_.douyin.com\tTRUE\t/\tTRUE\t0\tsessionid\ts2\n";
        let c3 = parse_cookies(n).unwrap();
        assert_eq!(c3[0].value, "s2");

        assert!(parse_cookies("ttwid=only_no_session").is_err());
    }

    #[test]
    fn extract_and_export_args_match_worker_cli_and_keep_comma_names() {
        let extract = build_extract_args(&["散步搭子,二组".into(), "小满".into()], true);
        assert_eq!(extract[0], "extract");
        assert!(extract.contains(&"--incremental".to_string()));
        assert!(extract.contains(&"--name=散步搭子,二组".to_string()));
        assert!(extract.contains(&"--name=小满".to_string()));

        let export = build_export_args(&["散步搭子,二组".into(), "小满".into()], Path::new("/tmp/raw"));
        assert_eq!(export[0], "export");
        assert_eq!(export[1], "--out-dir");
        assert_eq!(export[2], "/tmp/raw");
        assert!(export.contains(&"--name=散步搭子,二组".to_string()));
        assert!(!export.contains(&"--incremental".to_string()));

        let list = build_list_args(Path::new("/tmp/convs.json"));
        assert_eq!(list, vec!["list", "--out", "/tmp/convs.json"]);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn refresh_conversations_invokes_worker_and_drains_large_stderr() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let data = root.join("data");
        let sidecar = root.join("collector-sidecar");
        let worker = sidecar.join("app").join("core").join("collector").join("worker.py");
        fs::create_dir_all(worker.parent().unwrap()).unwrap();
        fs::write(&worker, "# mock worker\n").unwrap();

        let py = sidecar.join(".venv").join("bin").join("python");
        fs::create_dir_all(py.parent().unwrap()).unwrap();
        // 模拟向 stderr 写入超过 100KB 日志，同时按 worker.py list --out 契约写出 conversations.json
        let script = r#"#!/usr/bin/env sh
out=""
while [ $# -gt 0 ]; do
  if [ "$1" = "--out" ]; then
    shift
    out="$1"
  fi
  shift
done
i=0
while [ $i -lt 1200 ]; do
  echo "stderr diagnostic padding line $i 0123456789abcdefghijklmnopqrstuvwxyz0123456789abcdef" >&2
  i=$((i + 1))
done
printf '{"discovered_at":1700000000,"items":[{"nickname":"小林"},{"nickname":"群聊,一组"}]}' > "$out"
echo '@@{"event":"conversations","items":[{"nickname":"小林"},{"nickname":"群聊,一组"}]}'
"#;
        fs::write(&py, script).unwrap();
        let mut perms = fs::metadata(&py).unwrap().permissions();
        perms.set_mode(0o755);
        fs::set_permissions(&py, perms).unwrap();

        let paths = Paths::new(&data, root);
        let convs = refresh_conversations(&paths, None).await.unwrap();
        assert_eq!(convs.len(), 2);
        assert_eq!(convs[0].name, "小林");
        assert_eq!(convs[1].name, "群聊,一组");
    }

    #[test]
    fn resolve_sidecar_prefers_packaged_collector_over_dev_venv() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let data = root.join("data");
        // 同时准备开发环境 .venv 和打包精简 Sidecar
        let dev_py = root.join(".venv").join("bin").join("python");
        fs::create_dir_all(dev_py.parent().unwrap()).unwrap();
        fs::write(&dev_py, "").unwrap();

        let sidecar = root.join("collector-sidecar");
        let sidecar_py = sidecar.join(".venv").join("bin").join("python");
        let worker = sidecar.join("app").join("core").join("collector").join("worker.py");
        fs::create_dir_all(sidecar_py.parent().unwrap()).unwrap();
        fs::create_dir_all(worker.parent().unwrap()).unwrap();
        fs::write(&sidecar_py, "").unwrap();
        fs::write(&worker, "").unwrap();

        let paths = Paths::new(&data, root);
        let rt = resolve_sidecar(&paths);
        assert_eq!(rt.program, sidecar_py);
        assert_eq!(rt.workdir, sidecar.join("app"));
        assert!(rt.isolated);
    }
}
