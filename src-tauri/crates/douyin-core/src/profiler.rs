//! 个人画像 Map-Reduce 生成器（与原 `core/profiler.py` 一致）。
//!
//! 1. 按联系人切时间窗口（上限 24 段均匀抽样），缓存至 `conv_summaries`；
//! 2. 合并单个联系人的所有窗口为关系描述（同样按哈希缓存）；
//! 3. 汇总统计卡片 + 各联系人描述 + 本人发言分层抽样 → `data/my_profile.md`；
//! 4. 原样保留用户手写的 `## 手动补充` 节，原子写入避免损坏。

use crate::ai::router::{LlmRouter, LlmTask};
use crate::chunker::fmt_dt;
use crate::config::{load_config, AppConfig, Paths};
use crate::db;
use crate::error::{CoreError, Result};
use crate::etl::{is_low_value, take_chars};
use crate::llm::{ChatMessage, ChatOptions, LlmClient};
use crate::masking::Masker;
use crate::scopes::{
    self, load_scoped_profile, mirror_global_profile, resolve_scope_title, upsert_profile_record,
    ProfileScope, ScopeType,
};
use crate::stats::{
    append_filter_sql, compute as compute_stats, stats_card, year_range, StatsFilter,
};
use chrono::Local;
use futures::stream::{self, StreamExt};
use rusqlite::{params, types::Value as SqlValue, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use sha1::{Digest, Sha1};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::fs;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};
use tokio_util::sync::CancellationToken;

pub const MANUAL_HEADER: &str = scopes::MANUAL_HEADER;
pub const MANUAL_DEFAULT: &str =
    "## 手动补充\n\n（在这里写 AI 不知道或者说错的事，重新生成心象时这一节会原样保留）\n";
pub const MAX_WINDOWS_PER_CONTACT: usize = 24;
const PROFILE_MAP_TAG_META: &str = "profile_map_model_tag";
const PROFILE_CONTACT_TAG_META: &str = "profile_contact_model_tag";

fn hash_parts(parts: &[&str]) -> String {
    let mut hasher = Sha1::new();
    hasher.update(parts.join("\x1f").as_bytes());
    hex::encode(hasher.finalize())[..20].to_string()
}

fn versioned_window_key(model_tag: &str, base_key: &str) -> String {
    format!("m:{}:{}", model_tag, base_key)
}

fn now_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PlanContact {
    pub conv_id: String,
    pub name: String,
    pub messages: i64,
}

#[derive(Debug, Clone)]
pub struct Window {
    pub conv_id: String,
    pub contact: String,
    pub text: String,
    pub start_ts: i64,
    pub end_ts: i64,
    pub key: String,
}

#[derive(Debug, Clone, Default)]
pub struct ProfilePlan {
    pub contacts: Vec<PlanContact>,
    pub windows: Vec<Window>,
    pub cached: HashSet<String>,
    pub sampled_out: usize,
}

impl ProfilePlan {
    pub fn todo(&self) -> Vec<&Window> {
        self.windows
            .iter()
            .filter(|w| !self.cached.contains(&w.key))
            .collect()
    }

    pub fn summary(&self) -> String {
        let todo = self.todo();
        let chars: usize = todo.iter().map(|w| w.text.chars().count()).sum();
        let names = self
            .contacts
            .iter()
            .map(|c| c.name.as_str())
            .collect::<Vec<_>>()
            .join("、");
        let mut lines = vec![format!(
            "心象将涵盖 {} 个聊天对象：{}",
            self.contacts.len(),
            names
        )];
        if todo.is_empty() && !self.windows.is_empty() {
            lines.push(format!(
                "共 {} 段聊天窗口，已全部命中缓存（无需重新提炼窗口）",
                self.windows.len()
            ));
            lines.push(format!(
                "仅关系整理与最终汇总可能调用大模型（最多约 {} 次，已有联系人摘要也会尽量复用缓存）",
                self.contacts.len() + 1
            ));
        } else {
            lines.push(format!(
                "共 {} 段聊天窗口，其中 {} 段命中缓存，需新提炼 {} 段（约 {:.1} 万字）",
                self.windows.len(),
                self.cached.len(),
                todo.len(),
                chars as f64 / 10000.0
            ));
            lines.push(format!(
                "加上关系整理与最终汇总，预计调用大模型约 {} 次",
                todo.len() + self.contacts.len() + 1
            ));
        }
        if self.sampled_out > 0 {
            lines.push(format!(
                "（聊天特别多的会话按时间均匀抽样，跳过了 {} 段）",
                self.sampled_out
            ));
        }
        lines.join("\n")
    }
}

fn load_lines(
    conn: &Connection,
    conv_id: &str,
    contact: &str,
    range: Option<(i64, i64)>,
) -> Result<Vec<(i64, String)>> {
    let mut sql = String::from(
        "SELECT m.ts, m.is_me, m.sender_name, m.kind, m.content, v.topic
         FROM messages m LEFT JOIN shared_videos v ON v.item_id = m.item_id
         WHERE m.conv_id = ?1",
    );
    let mut args: Vec<SqlValue> = vec![SqlValue::Text(conv_id.to_string())];
    if let Some((since, until)) = range {
        sql.push_str(" AND m.ts >= ?2 AND m.ts <= ?3");
        args.push(SqlValue::Integer(since));
        args.push(SqlValue::Integer(until));
    }
    sql.push_str(" ORDER BY m.ts, m.id");
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map(rusqlite::params_from_iter(args.iter()), |r| {
        Ok((
            r.get::<_, i64>(0)?,
            r.get::<_, i64>(1)?,
            r.get::<_, Option<String>>(2)?,
            r.get::<_, String>(3)?,
            r.get::<_, String>(4)?,
            r.get::<_, Option<String>>(5)?,
        ))
    })?;
    let mut out = Vec::new();
    for row in rows {
        let (ts, is_me, sender_name, kind, content, topic) = row?;
        let text = if kind == "share" {
            if let Some(t) = topic.filter(|s| !s.is_empty()) {
                let first = content.split('\n').next().unwrap_or("");
                format!("{}（主题：{}）", first, t)
            } else {
                content
            }
        } else {
            content
        };
        let speaker = if is_me != 0 {
            "我".to_string()
        } else {
            sender_name
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| contact.to_string())
        };
        out.push((ts, format!("{} {}: {}", fmt_dt(ts, "%Y-%m-%d %H:%M"), speaker, text)));
    }
    Ok(out)
}

fn build_windows(
    lines: &[(i64, String)],
    conv_id: &str,
    contact: &str,
    window_chars: usize,
) -> Vec<Window> {
    let mut windows = Vec::new();
    let mut cur: Vec<(i64, String)> = Vec::new();
    let mut size = 0usize;
    let max_single = (window_chars / 2).max(1);

    for (ts, line) in lines {
        let len = line.chars().count();
        if !cur.is_empty() && size + len > window_chars {
            let text = cur
                .iter()
                .map(|(_, s)| s.as_str())
                .collect::<Vec<_>>()
                .join("\n");
            let key = hash_parts(&[conv_id, &text]);
            windows.push(Window {
                conv_id: conv_id.to_string(),
                contact: contact.to_string(),
                start_ts: cur[0].0,
                end_ts: cur[cur.len() - 1].0,
                text,
                key,
            });
            cur.clear();
            size = 0;
        }
        cur.push((*ts, take_chars(line, max_single)));
        size += len + 1;
    }
    if !cur.is_empty() {
        let text = cur
            .iter()
            .map(|(_, s)| s.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        let key = hash_parts(&[conv_id, &text]);
        windows.push(Window {
            conv_id: conv_id.to_string(),
            contact: contact.to_string(),
            start_ts: cur[0].0,
            end_ts: cur[cur.len() - 1].0,
            text,
            key,
        });
    }
    windows
}

pub fn make_plan(conn: &Connection, cfg: &AppConfig) -> Result<ProfilePlan> {
    let router = LlmRouter::from_config(cfg, None);
    let map_tag = router.cache_tag(LlmTask::ProfileMap);
    make_plan_with_model_tag(conn, cfg, &map_tag)
}

pub fn make_plan_with_model_tag(
    conn: &Connection,
    cfg: &AppConfig,
    map_tag: &str,
) -> Result<ProfilePlan> {
    make_plan_scoped(conn, cfg, map_tag, None, None)
}

/// 按统一范围（`conv_ids`）与年份（`year`）切窗前过滤并规划画像任务。
pub fn make_plan_scoped(
    conn: &Connection,
    cfg: &AppConfig,
    map_tag: &str,
    conv_ids: Option<&[String]>,
    year: Option<i32>,
) -> Result<ProfilePlan> {
    let scope = ProfileScope::from_input(conv_ids, year);
    if scope.is_empty() {
        return Ok(ProfilePlan::default());
    }
    let mut plan = ProfilePlan::default();
    let filter = StatsFilter {
        year,
        conv_ids: scope.filter_conv_ids(),
        include_groups: cfg.privacy.include_groups,
        ..Default::default()
    };

    let mut sql = String::from(
        "SELECT c.id, c.name, COUNT(m.id) AS cnt \
         FROM messages m JOIN conversations c ON c.id = m.conv_id WHERE 1=1",
    );
    let mut args: Vec<SqlValue> = Vec::new();
    let _ = append_filter_sql(conn, &mut sql, &mut args, &filter)?;
    sql.push_str(" GROUP BY c.id, c.name HAVING cnt > 0 ORDER BY cnt DESC, c.id ASC");
    if scope.scope_type == ScopeType::All {
        sql.push_str(" LIMIT ?");
        args.push(SqlValue::Integer(cfg.profile.top_contacts as i64));
    }

    let mut stmt = conn.prepare(&sql)?;
    let rows: Vec<PlanContact> = stmt
        .query_map(rusqlite::params_from_iter(args.iter()), |r| {
            Ok(PlanContact {
                conv_id: r.get(0)?,
                name: r.get(1)?,
                messages: r.get(2)?,
            })
        })?
        .collect::<std::result::Result<_, _>>()?;

    let range = year.map(year_range);
    for c in rows {
        let lines = load_lines(conn, &c.conv_id, &c.name, range)?;
        let mut ws = build_windows(&lines, &c.conv_id, &c.name, cfg.profile.window_chars);
        if ws.len() > MAX_WINDOWS_PER_CONTACT {
            let total = ws.len();
            let mut idx_set = BTreeSet::new();
            for i in 0..MAX_WINDOWS_PER_CONTACT {
                let pos = ((i as f64) * ((total - 1) as f64) / ((MAX_WINDOWS_PER_CONTACT - 1) as f64))
                    .round() as usize;
                idx_set.insert(pos.min(total - 1));
            }
            plan.sampled_out += total - idx_set.len();
            ws = idx_set.into_iter().map(|i| ws[i].clone()).collect();
        }
        plan.contacts.push(c);
        plan.windows.extend(ws);
    }

    let prev_tag = db::get_meta(conn, PROFILE_MAP_TAG_META)?;
    // 仅在首次从旧版无版本标签升级（prev_tag 为 None）时平滑复用旧版无前缀缓存；切换新模型后按版本隔离
    let allow_legacy_fallback = prev_tag.is_none();

    let mut all_hashes = HashSet::new();
    if db::table_exists(conn, "conv_summaries")? {
        let mut cstmt = conn.prepare("SELECT window_hash FROM conv_summaries")?;
        let cached = cstmt.query_map([], |r| r.get::<_, String>(0))?;
        for row in cached {
            all_hashes.insert(row?);
        }
    }

    for w in &plan.windows {
        let vkey = versioned_window_key(map_tag, &w.key);
        if all_hashes.contains(&vkey) || (allow_legacy_fallback && all_hashes.contains(&w.key)) {
            plan.cached.insert(w.key.clone());
        }
    }
    Ok(plan)
}

pub fn estimate(paths: &Paths, cfg: Option<&AppConfig>) -> Result<ProfilePlan> {
    estimate_scoped(paths, cfg, None, None)
}

pub fn estimate_scoped(
    paths: &Paths,
    cfg: Option<&AppConfig>,
    conv_ids: Option<&[String]>,
    year: Option<i32>,
) -> Result<ProfilePlan> {
    let owned_cfg;
    let cfg = match cfg {
        Some(c) => c,
        None => {
            owned_cfg = load_config(paths)?;
            &owned_cfg
        }
    };
    let Some(conn) = db::open_readonly(paths)? else {
        return Ok(ProfilePlan::default());
    };
    if !db::table_exists(&conn, "conversations")? || !db::table_exists(&conn, "messages")? {
        return Ok(ProfilePlan::default());
    }
    let router = LlmRouter::from_config(cfg, None);
    let map_tag = router.cache_tag(LlmTask::ProfileMap);
    make_plan_scoped(&conn, cfg, &map_tag, conv_ids, year)
}

fn owner_samples_scoped(
    conn: &Connection,
    cfg: &AppConfig,
    scope: &ProfileScope,
    mut masker: Option<&mut Masker>,
) -> Result<String> {
    let filter = StatsFilter {
        year: scope.year,
        conv_ids: scope.filter_conv_ids(),
        include_groups: cfg.privacy.include_groups,
        ..Default::default()
    };
    let mut sql = String::from(
        "SELECT m.ts, m.content FROM messages m JOIN conversations c ON c.id = m.conv_id \
         WHERE m.is_me = 1 AND m.kind IN ('text', 'voice')",
    );
    let mut args: Vec<SqlValue> = Vec::new();
    let _ = append_filter_sql(conn, &mut sql, &mut args, &filter)?;
    sql.push_str(" ORDER BY m.ts");
    let mut stmt = conn.prepare(&sql)?;
    let rows: Vec<(i64, String)> = stmt
        .query_map(rusqlite::params_from_iter(args.iter()), |r| {
            Ok((r.get(0)?, r.get(1)?))
        })?
        .collect::<std::result::Result<Vec<(i64, String)>, _>>()?
        .into_iter()
        .filter(|(_, c)| !is_low_value(c))
        .collect();

    if rows.is_empty() {
        return Ok("（无）".to_string());
    }
    let n = cfg.profile.owner_samples.max(1);
    let selected: Vec<&(i64, String)> = if rows.len() > n {
        (0..n)
            .map(|i| {
                let pos = if n == 1 {
                    0
                } else {
                    ((i as f64) * ((rows.len() - 1) as f64) / ((n - 1) as f64)).round() as usize
                };
                &rows[pos.min(rows.len() - 1)]
            })
            .collect()
    } else {
        rows.iter().collect()
    };

    let lines = selected
        .into_iter()
        .map(|(ts, c)| {
            let short = take_chars(c, 60);
            let masked = match masker.as_deref_mut() {
                Some(m) => m.mask(&short),
                None => short,
            };
            format!("- {} {}", fmt_dt(*ts, "%Y-%m"), masked)
        })
        .collect::<Vec<_>>()
        .join("\n");
    Ok(lines)
}

fn save_summary(conn: &Connection, conv_id: &str, key: &str, summary: &str) -> Result<()> {
    conn.execute(
        "INSERT OR REPLACE INTO conv_summaries (conv_id, window_hash, summary, created_at) \
         VALUES (?1, ?2, ?3, ?4)",
        params![conv_id, key, summary, now_secs()],
    )?;
    Ok(())
}

fn read_prompt(paths: &Paths, name: &str) -> String {
    fs::read_to_string(paths.prompts_dir().join(format!("{}.md", name))).unwrap_or_default()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProfileBuildResult {
    pub windows_new: usize,
    pub windows_failed: usize,
    pub contacts: usize,
    pub path: String,
    pub errors: Vec<String>,
}

pub async fn build_profile(
    paths: &Paths,
    cfg: Option<&AppConfig>,
    llm: Option<Arc<LlmClient>>,
    cancel: Option<CancellationToken>,
    on_progress: Option<Arc<dyn Fn(&str, usize, usize) + Send + Sync>>,
) -> Result<ProfileBuildResult> {
    build_profile_scoped(paths, cfg, None, None, llm, cancel, on_progress).await
}

#[allow(clippy::too_many_arguments)]
pub async fn build_profile_scoped(
    paths: &Paths,
    cfg: Option<&AppConfig>,
    conv_ids: Option<Vec<String>>,
    year: Option<i32>,
    llm: Option<Arc<LlmClient>>,
    cancel: Option<CancellationToken>,
    on_progress: Option<Arc<dyn Fn(&str, usize, usize) + Send + Sync>>,
) -> Result<ProfileBuildResult> {
    let owned_cfg = match cfg {
        Some(c) => c.clone(),
        None => load_config(paths)?,
    };
    let router = match llm {
        Some(client) => Arc::new(LlmRouter::single(client, Some(paths))),
        None => Arc::new(LlmRouter::from_config(&owned_cfg, Some(paths))),
    };
    build_profile_scoped_with_router(
        paths,
        Some(&owned_cfg),
        conv_ids,
        year,
        router,
        cancel,
        on_progress,
    )
    .await
}

/// 基于双模型路由的个人画像 Map-Reduce 生成器（全员全时段默认入口）。
pub async fn build_profile_with_router(
    paths: &Paths,
    cfg: Option<&AppConfig>,
    router: Arc<LlmRouter>,
    cancel: Option<CancellationToken>,
    on_progress: Option<Arc<dyn Fn(&str, usize, usize) + Send + Sync>>,
) -> Result<ProfileBuildResult> {
    build_profile_scoped_with_router(paths, cfg, None, None, router, cancel, on_progress).await
}

/// 基于双模型路由的范围化心象 Map-Reduce 生成器：
/// - 切窗、关系摘要、本人抽样与统计卡片共用 `conv_ids × year` 筛选条件；
/// - 按 `all / single / multi` 选用 `profile_reduce` / `profile_pair` / `profile_group` 模板；
/// - 写入 `profiles` 表并保留既有 `manual_notes`；仅全员全时段快照同步镜像至 `data/my_profile.md`。
#[allow(clippy::too_many_arguments)]
pub async fn build_profile_scoped_with_router(
    paths: &Paths,
    cfg: Option<&AppConfig>,
    conv_ids: Option<Vec<String>>,
    year: Option<i32>,
    router: Arc<LlmRouter>,
    cancel: Option<CancellationToken>,
    on_progress: Option<Arc<dyn Fn(&str, usize, usize) + Send + Sync>>,
) -> Result<ProfileBuildResult> {
    let paths = paths.clone();
    let cfg = match cfg {
        Some(c) => c.clone(),
        None => load_config(&paths)?,
    };
    let scope = ProfileScope::from_input(conv_ids.as_deref(), year);
    if scope.is_empty() {
        return Err(CoreError::Config(
            "未选择聊天对象，请先选择联系人后再生成心象".to_string(),
        ));
    }
    paths.ensure()?;
    let conn = db::connect(&paths)?;
    let map_tag = router.cache_tag(LlmTask::ProfileMap);
    let contact_tag = router.cache_tag(LlmTask::ProfileContactSummary);
    let prev_map_tag = db::get_meta(&conn, PROFILE_MAP_TAG_META)?;
    let allow_legacy_fallback = prev_map_tag.is_none();

    let plan = make_plan_scoped(&conn, &cfg, &map_tag, conv_ids.as_deref(), year)?;
    if plan.contacts.is_empty() {
        return Err(CoreError::Llm(
            "当前筛选范围还没有可用的聊天记录，请调整对象或年份后重试".to_string(),
        ));
    }

    let mut masker = if cfg.privacy.masking {
        Some(Masker::load(&conn)?)
    } else {
        None
    };

    let map_tpl = read_prompt(&paths, "profile_map");
    let todo: Vec<Window> = plan.todo().into_iter().cloned().collect();
    let total_todo = todo.len();
    let conc = router.concurrency_for(LlmTask::ProfileMap);
    let mut done = 0usize;
    let mut errors: Vec<String> = Vec::new();

    // 1. 分：窗口摘要（路由至 Fast 模型；并发组内先脱敏，再并行调 LLM，最后按模型版本落库）
    for (g_idx, group) in todo.chunks(conc).enumerate() {
        if cancel.as_ref().is_some_and(|c| c.is_cancelled()) {
            return Err(CoreError::Cancelled);
        }
        let prepared: Vec<(Window, String, String)> = group
            .iter()
            .map(|w| {
                let period = format!(
                    "{} ~ {}",
                    fmt_dt(w.start_ts, "%Y-%m-%d"),
                    fmt_dt(w.end_ts, "%Y-%m-%d")
                );
                let prompt = map_tpl
                    .replace("{contact}", &w.contact)
                    .replace("{period}", &period);
                let masked = match masker.as_mut() {
                    Some(m) => m.mask(&w.text),
                    None => w.text.clone(),
                };
                (w.clone(), prompt, masked)
            })
            .collect();

        if let Some(m) = &mut masker {
            m.save(&conn)?;
        }

        let results: Vec<(Window, Result<serde_json::Map<String, serde_json::Value>>)> =
            stream::iter(prepared.into_iter())
                .map(|(w, prompt, masked)| {
                    let r = Arc::clone(&router);
                    async move {
                        let res = r
                            .chat_json(
                                LlmTask::ProfileMap,
                                &[ChatMessage::system(prompt), ChatMessage::user(masked)],
                                ChatOptions {
                                    max_tokens: None,
                                    json_mode: true,
                                    temperature: Some(0.2),
                                    ..Default::default()
                                },
                            )
                            .await;
                        (w, res)
                    }
                })
                .buffer_unordered(conc)
                .collect()
                .await;

        for (w, res) in results {
            match res {
                Ok(data) => {
                    let s = serde_json::to_string(&data)?;
                    let vkey = versioned_window_key(&map_tag, &w.key);
                    save_summary(&conn, &w.conv_id, &vkey, &s)?;
                    done += 1;
                }
                Err(e) => errors.push(e.to_string()),
            }
        }
        let processed = ((g_idx + 1) * conc).min(total_todo);
        if let Some(cb) = on_progress.as_ref() {
            cb("聊天窗口摘要", processed, total_todo);
        }
        if !errors.is_empty() && done == 0 && g_idx == 0 {
            return Err(CoreError::Llm(errors[0].clone()));
        }
    }
    db::set_meta(&conn, PROFILE_MAP_TAG_META, &map_tag)?;

    // 2. 合：每个联系人一段关系描述（路由至 ProfileContactSummary，按模型版本缓存）
    let contact_tpl = read_prompt(&paths, "profile_contact");
    let mut contact_texts = Vec::new();
    for (i, c) in plan.contacts.iter().enumerate() {
        if cancel.as_ref().is_some_and(|c| c.is_cancelled()) {
            return Err(CoreError::Cancelled);
        }
        let base_keys: Vec<String> = plan
            .windows
            .iter()
            .filter(|w| w.conv_id == c.conv_id)
            .map(|w| w.key.clone())
            .collect();
        if base_keys.is_empty() {
            continue;
        }
        let mut query_keys: Vec<String> = base_keys
            .iter()
            .map(|k| versioned_window_key(&map_tag, k))
            .collect();
        if allow_legacy_fallback {
            query_keys.extend(base_keys.iter().cloned());
        }
        let ph = vec!["?"; query_keys.len()].join(",");
        let sql = format!(
            "SELECT window_hash, summary FROM conv_summaries WHERE window_hash IN ({})",
            ph
        );
        let by_key: HashMap<String, String> = {
            let mut stmt = conn.prepare(&sql)?;
            let out: HashMap<String, String> = stmt
                .query_map(rusqlite::params_from_iter(query_keys.iter()), |r| {
                    Ok((r.get(0)?, r.get(1)?))
                })?
                .collect::<std::result::Result<_, _>>()?;
            out
        };
        let summaries: Vec<String> = base_keys
            .iter()
            .filter_map(|k| {
                let vkey = versioned_window_key(&map_tag, k);
                by_key
                    .get(&vkey)
                    .or_else(|| {
                        if allow_legacy_fallback {
                            by_key.get(k)
                        } else {
                            None
                        }
                    })
                    .cloned()
            })
            .collect();
        if summaries.is_empty() {
            continue;
        }
        let mut hash_inputs = Vec::with_capacity(1 + summaries.len());
        hash_inputs.push(c.conv_id.as_str());
        for s in &summaries {
            hash_inputs.push(s.as_str());
        }
        let legacy_ckey = format!("contact:{}", hash_parts(&hash_inputs));
        let ckey = format!("contact:m:{}:{}", contact_tag, hash_parts(&hash_inputs));
        let prev_contact_tag = db::get_meta(&conn, PROFILE_CONTACT_TAG_META)?;
        let cached: Option<String> = conn
            .query_row(
                "SELECT summary FROM conv_summaries WHERE window_hash = ?1",
                params![ckey],
                |r| r.get(0),
            )
            .optional()?
            .or_else(|| {
                if prev_contact_tag.is_none() {
                    conn.query_row(
                        "SELECT summary FROM conv_summaries WHERE window_hash = ?1",
                        params![legacy_ckey],
                        |r| r.get(0),
                    )
                    .optional()
                    .ok()
                    .flatten()
                } else {
                    None
                }
            });
        let text = match cached {
            Some(s) => s,
            None => {
                let content = contact_tpl
                    .replace("{contact}", &c.name)
                    .replace("{summaries}", &summaries.join("\n"));
                let generated = router
                    .chat(
                        LlmTask::ProfileContactSummary,
                        &[ChatMessage::user(content)],
                        ChatOptions {
                            max_tokens: None,
                            json_mode: false,
                            temperature: Some(0.3),
                            ..Default::default()
                        },
                    )
                    .await?
                    .trim()
                    .to_string();
                save_summary(&conn, &c.conv_id, &ckey, &generated)?;
                generated
            }
        };
        contact_texts.push(format!("### {}（{} 条消息）\n{}", c.name, c.messages, text));
        if let Some(cb) = on_progress.as_ref() {
            cb("联系人关系", i + 1, plan.contacts.len());
        }
    }
    db::set_meta(&conn, PROFILE_CONTACT_TAG_META, &contact_tag)?;

    // 3. 合：按范围汇总画像（路由至 Main 模型）
    if cancel.as_ref().is_some_and(|c| c.is_cancelled()) {
        return Err(CoreError::Cancelled);
    }
    let stats_str = stats_card(
        &compute_stats(
            &conn,
            &StatsFilter {
                year: scope.year,
                conv_ids: scope.filter_conv_ids(),
                include_groups: cfg.privacy.include_groups,
                ..Default::default()
            },
        )?,
        8,
    );
    let samples = owner_samples_scoped(&conn, &cfg, &scope, masker.as_mut())?;
    if let Some(m) = &mut masker {
        m.save(&conn)?;
    }

    let tpl_name = match scope.scope_type {
        ScopeType::Single => "profile_pair",
        ScopeType::Multi => "profile_group",
        ScopeType::All | ScopeType::Empty => "profile_reduce",
    };
    let mut reduce_tpl = read_prompt(&paths, tpl_name);
    if reduce_tpl.trim().is_empty() {
        reduce_tpl = read_prompt(&paths, "profile_reduce");
    }
    let reduce_prompt = reduce_tpl
        .replace("{stats}", &stats_str)
        .replace("{contacts}", &contact_texts.join("\n\n"))
        .replace("{samples}", &samples);
    let body = router
        .chat(
            LlmTask::ProfileReduce,
            &[ChatMessage::user(reduce_prompt)],
            ChatOptions {
                max_tokens: Some(4000),
                json_mode: false,
                temperature: Some(0.3),
                ..Default::default()
            },
        )
        .await?
        .trim()
        .to_string();

    if let Some(cb) = on_progress.as_ref() {
        cb("汇总心象", 1, 1);
    }

    let title = resolve_scope_title(Some(&conn), &scope, cfg.privacy.include_groups);
    let heading = if scope.is_all_time_global() {
        "心象"
    } else {
        title.as_str()
    };
    let scope_note = match scope.year {
        Some(y) => format!("{} 年 · {} 个聊天对象", y, plan.contacts.len()),
        None => format!("全部时间 · {} 个聊天对象", plan.contacts.len()),
    };
    let header = format!(
        "# {}\n\n> 生成于 {}，依据 {} 的记录。可以直接修改，重新生成时「人工补充」将独立保留。\n\n",
        heading,
        Local::now().format("%Y-%m-%d %H:%M"),
        scope_note
    );
    let content_md = format!("{}{}", header, body);

    // 保留已有人工补充（兼容旧版 my_profile.md）
    let existing_manual = load_scoped_profile(Some(&conn), &paths, &scope)?
        .map(|r| r.manual_notes)
        .unwrap_or_default();

    let saved_rec = upsert_profile_record(&conn, &scope, &title, &content_md, &existing_manual)?;

    // 仅全员全时段画像镜像到 data/my_profile.md；单人、圈子及年度快照不得覆盖该文件
    let out_path = if scope.is_all_time_global() {
        mirror_global_profile(&paths, &content_md, &existing_manual)?;
        paths.profile().display().to_string()
    } else {
        format!("db:profiles/{}", saved_rec.id)
    };

    Ok(ProfileBuildResult {
        windows_new: done,
        windows_failed: total_todo.saturating_sub(done),
        contacts: contact_texts.len(),
        path: out_path,
        errors: errors.into_iter().take(3).collect(),
    })
}
