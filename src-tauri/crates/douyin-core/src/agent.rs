//! RAG / Agentic 问答编排与高保真「按我的语气回复」。
//!
//! 升级特性：
//! - 注入当前现实日期与本地记录时间范围；
//! - 自动识别问句中自然提及的联系人、相对/绝对时间表达与多轮指代延续；
//! - Small-to-Big 上下文展开 + 噪声裁剪 + 聚焦对象专属统计/历史摘要注入；
//! - 支持 OpenAI 原生 Tool Calling（最多 `max_tool_rounds` 轮毫秒级本地查库），不支持的模型自动降级；
//! - 高保真「按我的语气回复」：结合最近双人对话上下文 + 语义相似的历史「对方→我」问答对 + 关系摘要；
//! - 严格保证任何异常路径都会发送终止事件 `StreamEvent::Error`，前端永不卡死在生成中。

use crate::ai::compaction::{
    compact_history_if_needed, estimate_tokens, DEFAULT_CONTEXT_BUDGET_TOKENS,
};
use crate::ai::reranker::{apply_rerank, should_rerank, ApiReranker, Reranker};
use crate::ai::result_store::{compute_result_budget, ResultStore};
use crate::ai::router::{LlmRouter, LlmTask};
use crate::chatlog::{append_turn, load_session_history, StoredSource};
use crate::chunker::fmt_dt;
use crate::config::{load_config, AppConfig, Paths};
use crate::db;
use crate::embedder::{create_embedder, Embedder};
use crate::error::{CoreError, Result};
use crate::etl::take_chars;
use crate::llm::{ChatMessage, ChatOptions, LlmClient, ToolCall, ToolDef};
use crate::masking::{Masker, StreamUnmasker};
use crate::memories::{
    active_user_facts_for_prompt, compare_years, detect_memory_suggestion, list_memory_items,
    open_memory_items_for_prompt,
};
use crate::retriever::{
    detect_contacts_in_text, earliest, enrich_hits, extract_time_intent, fetch, get_chunk_context,
    has_person_pronoun, latest_message_ts, load_contact_summaries, load_style_context,
    parse_iso_date, recent, resolve_contacts, search_enhanced, search_exact_messages,
    wants_earliest, wants_overview, Hit, SearchOptions, TimeBias,
};
use crate::scopes::{self, ProfileScope};
use crate::skills::{load_skills, render_skills, select_skills, Skill};
use crate::stats::{compute as compute_stats, stats_card, StatsFilter, WEEKDAYS};
use chrono::{Datelike, Local};
use regex::Regex;
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::sync::{Arc, OnceLock};
use tokio_util::sync::CancellationToken;

pub const NO_PROFILE: &str = "（还没有生成画像）";
pub const CARRY_LIMIT: usize = 4;
const MAX_ENRICHED_CHARS: usize = 1100;

fn cite_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\[\d+\]").unwrap())
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum StreamEvent {
    Meta {
        sources: Vec<StoredSource>,
        skills: Vec<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        note: Option<String>,
    },
    Delta {
        text: String,
    },
    #[serde(rename = "memorySuggestion")]
    MemorySuggestion {
        #[serde(rename = "suggestionId")]
        suggestion_id: String,
        #[serde(rename = "convId")]
        conv_id: String,
        content: String,
        reason: String,
        #[serde(rename = "sourceSessionId")]
        source_session_id: String,
    },
    Done {
        #[serde(rename = "messageId")]
        message_id: String,
    },
    Error {
        message: String,
    },
}

#[derive(Debug, Clone, Default)]
pub struct AskParams {
    pub session_id: String,
    pub question: String,
    pub contacts: Option<Vec<String>>,
    pub since_ts: Option<i64>,
    pub until_ts: Option<i64>,
    /// 若显式传入非空列表，则只启用列表内对应的技能（按 key 或 name 匹配）；否则遵循 `cfg.answer.disabled_skills`
    pub enabled_skills: Option<Vec<String>>,
    pub reply_in_style: bool,
}

/// 从上一轮回答文本提取 `[n]` 对应的 chunk_id，按引用顺序去重。
pub fn cited_chunks(answer: &str, chunk_ids: &[String], limit: usize) -> Vec<String> {
    let mut out = Vec::new();
    for m in cite_re().find_iter(answer) {
        let s = m.as_str();
        if let Ok(n) = s[1..s.len() - 1].parse::<usize>() {
            if n >= 1 && n <= chunk_ids.len() {
                let cid = &chunk_ids[n - 1];
                if !out.contains(cid) {
                    out.push(cid.clone());
                    if out.len() >= limit {
                        break;
                    }
                }
            }
        }
    }
    out
}

/// 裁剪历史对话：最多 `turns` 轮、总字数不超过 `max_chars`，并去掉历史回答里的 `[n]` 编号。
pub fn trim_history(
    history: &[(String, String)],
    turns: usize,
    max_chars: usize,
) -> Vec<(String, String)> {
    if turns == 0 || history.is_empty() {
        return Vec::new();
    }
    let slice_start = history.len().saturating_sub(turns);
    let mut kept = Vec::new();
    let mut total = 0usize;

    for (q, raw_a) in history[slice_start..].iter().rev() {
        let mut a = cite_re().replace_all(raw_a, "").into_owned();
        let q_len = q.chars().count();
        let a_len = a.chars().count();
        let size = q_len + a_len;
        if !kept.is_empty() && total + size > max_chars {
            break;
        }
        if kept.is_empty() && size > max_chars {
            let allow = max_chars.saturating_sub(q_len + 2);
            a = format!("{}……", take_chars(&a, allow));
        }
        total += q.chars().count() + a.chars().count();
        kept.push((q.clone(), a));
    }
    kept.reverse();
    kept
}

fn current_time_banner(conn: &Connection, include_groups: bool) -> String {
    let now = Local::now();
    let wd = WEEKDAYS
        .get(now.weekday().num_days_from_monday() as usize)
        .copied()
        .unwrap_or("");
    let latest_part = match latest_message_ts(conn, include_groups).ok().flatten() {
        Some(ts) => format!("；本地已导入聊天记录最新截至 {}", fmt_dt(ts, "%Y-%m-%d")),
        None => String::new(),
    };
    format!(
        "当前现实时间：{}（{}）{}",
        now.format("%Y年%m月%d日 %H:%M"),
        wd,
        latest_part
    )
}

fn focused_profile_sections(
    conn: &Connection,
    conv_ids: &[String],
    since: Option<i64>,
    until: Option<i64>,
    include_groups: bool,
) -> Vec<String> {
    if conv_ids.is_empty() || conv_ids.len() > 4 {
        return Vec::new();
    }
    let mut sections = Vec::new();

    // 明确选中单个联系人时，组合其专属心象（缺失时自动回退全员画像；切换联系人后自然清除上一人的专属上下文）
    if conv_ids.len() == 1 {
        if let Ok(Some(rec)) = scopes::get_single_contact_profile_for_agent(conn, &conv_ids[0]) {
            let mut body = rec.content_md.trim().to_string();
            if !rec.manual_notes.trim().is_empty() {
                if !body.is_empty() {
                    body.push_str("\n\n");
                }
                body.push_str(&format!("## 手动补充\n{}", rec.manual_notes.trim()));
            }
            if !body.is_empty() {
                sections.push(format!(
                    "### 与该联系人的专属心象（{}）\n{}",
                    rec.title,
                    take_chars(&body, 1800)
                ));
            }
        }
    }

    if let Ok(summaries) = load_contact_summaries(conn, conv_ids) {
        let mut lines = Vec::new();
        for info in summaries {
            let span = match (info.first_ts, info.last_ts) {
                (Some(a), Some(b)) => format!("{} ~ {}", fmt_dt(a, "%Y-%m-%d"), fmt_dt(b, "%Y-%m-%d")),
                _ => "时间未知".to_string(),
            };
            let mut block = format!("- **{}**（共 {} 条消息，{}）", info.name, info.msg_count, span);
            if let Some(sum) = info.summary.filter(|s| !s.trim().is_empty()) {
                block.push('\n');
                block.push_str(&take_chars(sum.trim(), 500));
            }
            lines.push(block);
        }
        if !lines.is_empty() {
            sections.push(format!("### 关系档案与历史提炼\n{}", lines.join("\n\n")));
        }
    }

    if let Ok(rep) = compute_stats(
        conn,
        &StatsFilter {
            since,
            until,
            conv_ids: Some(conv_ids.to_vec()),
            include_groups,
            ..Default::default()
        },
    ) {
        if rep.totals.messages > 0 {
            sections.push(format!("### 该范围精确统计\n{}", stats_card(&rep, 6)));
        }
    }

    sections
}

fn build_focused_contact_context(
    conn: &Connection,
    conv_ids: &[String],
    since: Option<i64>,
    until: Option<i64>,
    include_groups: bool,
) -> String {
    // 四人上限只限制画像和统计，清单与事实始终按实际选择的范围查询。
    let mut sections = focused_profile_sections(conn, conv_ids, since, until, include_groups);
    if let Ok(open_items) = open_memory_items_for_prompt(conn, Some(conv_ids), include_groups, 8) {
        if !open_items.is_empty() {
            sections.push(format!("### 有效承诺、约定与种草清单\n{}", open_items));
        }
    }

    if let Ok(facts) = active_user_facts_for_prompt(conn, Some(conv_ids)) {
        if !facts.is_empty() {
            sections.push(format!("### 用户确认的事实卡片\n{}", facts));
        }
    }

    if sections.is_empty() {
        String::new()
    } else {
        format!("\n\n# 当前聚焦对象的专属背景\n{}", sections.join("\n\n"))
    }
}

fn load_global_profile_text(conn: &Connection, paths: &Paths) -> Option<String> {
    if let Ok(Some(rec)) = scopes::load_scoped_profile(Some(conn), paths, &ProfileScope::all(None)) {
        let mut combined = rec.content_md.trim().to_string();
        if !rec.manual_notes.trim().is_empty() {
            if !combined.is_empty() {
                combined.push_str("\n\n");
            }
            combined.push_str(&format!("## 手动补充\n{}", rec.manual_notes.trim()));
        }
        if !combined.is_empty() {
            return Some(combined);
        }
    }
    None
}

fn system_prompt(
    paths: &Paths,
    conn: &Connection,
    skills: &[&Skill],
    include_groups: bool,
    focused_context: Option<&str>,
    tools_enabled: bool,
) -> Result<String> {
    let tpl = fs::read_to_string(paths.prompts_dir().join("answer_system.md")).unwrap_or_else(|_| {
        "你是栖语 AI，用户的私人记忆助手。\n{skills}\n\n## 画像\n{profile}\n\n## 统计\n{stats}".to_string()
    });
    let profile = load_global_profile_text(conn, paths).unwrap_or_else(|| NO_PROFILE.to_string());
    let stats = db::get_meta(conn, "stats_card")?
        .unwrap_or_else(|| "（还没有统计数据，运行一次建库即可生成）".to_string());
    let time_line = current_time_banner(conn, include_groups);

    // 技能先替换，防止画像/统计里出现 {skills} 字样被误替换
    let mut rendered = tpl
        .replace("{skills}", &render_skills(skills))
        .replace("{profile}", &profile)
        .replace("{stats}", &stats);

    if rendered.contains("{now}") {
        rendered = rendered.replace("{now}", &time_line);
    } else {
        rendered = format!("{}\n\n{}", time_line, rendered);
    }

    if let Some(context) = focused_context {
        rendered.push_str(context);
    } else {
        if let Ok(facts) = active_user_facts_for_prompt(conn, None) {
            if !facts.is_empty() {
                rendered.push_str(&format!("\n\n# 用户确认的全局事实卡片\n{}", facts));
            }
        }
        if let Ok(open_items) = open_memory_items_for_prompt(conn, None, include_groups, 6) {
            if !open_items.is_empty() {
                rendered.push_str(&format!("\n\n# 近期有效承诺与约定清单\n{}", open_items));
            }
        }
    }

    if tools_enabled {
        rendered.push_str(
            "\n\n# 本地查阅工具使用原则\n\
             - 下方已附带系统预检索的聊天片段（编号 [1]、[2]…）。如果这些片段和画像已经足够回答，请直接自然回复，不必多调工具。\n\
             - 当问题涉及「比较多人/不同年份」「精确统计某词出现次数」「查更早/更近的记录」「当前片段被截断需要看前后文」或「预检索没命中目标事件」时，请主动调用工具补查，每次本地查询都是毫秒级的。\n\
             - 若工具输出较长被缓存截断，可调用 `read_result` 按偏移或关键词继续读取；如需冷门扩展工具（`get_contact_overview` / `list_contacts` / `compare_years` / `list_memory_items`），可先调用 `request_tools` 按需解锁。\n\
             - 工具返回的新片段同样带有 [编号]，在回答中引用具体原话或事实时请标出对应 [编号]。",
        );
    }

    Ok(rendered)
}

/// 组装对话消息列表：将检索片段放入 system 上下文，保持用户发言纯净自然（去掉「阅读理解考卷」腔）。
pub fn build_messages(
    question: &str,
    hits: &[Hit],
    system: String,
    mut masker: Option<&mut Masker>,
    history: &[(String, String)],
    searched: bool,
) -> Vec<ChatMessage> {
    let mut mask = |s: &str| -> String {
        match masker.as_deref_mut() {
            Some(m) => m.mask(s),
            None => s.to_string(),
        }
    };

    // 在所有背景拼装完成后统一脱敏，覆盖全局/专属记忆、画像、统计和技能。
    // 与检索片段和问答历史共用同一份映射，供流式响应在本地还原。
    let mut system = mask(&system);
    let context = if !hits.is_empty() {
        hits.iter()
            .enumerate()
            .map(|(i, h)| format!("【片段 [{}]】\n{}", i + 1, mask(&h.text)))
            .collect::<Vec<_>>()
            .join("\n\n")
    } else if searched {
        "（预检索未找到直接匹配的聊天片段；如有可用工具可换关键词或放宽范围再查）".to_string()
    } else {
        "（这句是闲聊，没有翻聊天记录）".to_string()
    };

    system.push_str(&format!(
        "\n\n# 本轮预检索到的聊天片段（按时间排序，仅作参考，不相关的直接忽略）\n{}",
        context
    ));

    let mut msgs = Vec::with_capacity(2 + history.len() * 2);
    msgs.push(ChatMessage::system(system));
    for (q, a) in history {
        msgs.push(ChatMessage::user(mask(q)));
        msgs.push(ChatMessage::assistant(mask(a)));
    }
    msgs.push(ChatMessage::user(mask(question)));
    msgs
}

fn style_section(conn: &Connection, paths: &Paths) -> String {
    let Some(text) = load_global_profile_text(conn, paths) else {
        return NO_PROFILE.to_string();
    };
    let Some(start) = text.find("## 说话风格") else {
        return "（画像里没有这一节）".to_string();
    };
    let rest = &text[start..];
    match rest[1..].find("\n## ") {
        Some(end) => rest[..=end].trim().to_string(),
        None => rest.trim().to_string(),
    }
}

fn hit_to_source(h: &Hit) -> StoredSource {
    StoredSource {
        chunk_id: h.chunk_id.clone(),
        sender: h.contact.clone(),
        time: fmt_dt(h.start_ts, "%Y-%m-%d %H:%M"),
    }
}

fn hits_to_sources(hits: &[Hit]) -> Vec<StoredSource> {
    hits.iter().map(hit_to_source).collect()
}

fn register_source(
    sources: &mut Vec<StoredSource>,
    chunk_to_cite: &mut HashMap<String, usize>,
    chunk_id: String,
    sender: String,
    ts: i64,
) -> usize {
    if let Some(&idx) = chunk_to_cite.get(&chunk_id) {
        return idx;
    }
    sources.push(StoredSource {
        chunk_id: chunk_id.clone(),
        sender,
        time: fmt_dt(ts, "%Y-%m-%d %H:%M"),
    });
    let idx = sources.len();
    chunk_to_cite.insert(chunk_id, idx);
    idx
}

/// 核心工具列表（固定顺序，保护模型侧 Prompt Cache 前缀命中率；冷门工具通过 `request_tools` 按需追加到尾部）。
fn core_tool_defs() -> Vec<ToolDef> {
    vec![
        ToolDef::function(
            "search_memories",
            "在本地聊天记录中按语义+关键词混合检索片段，或拉取某人某时间段最近/最早的聊天记录。返回带 [编号] 的聊天原文片段。",
            json!({
                "type": "object",
                "properties": {
                    "query": {
                        "type": "string",
                        "description": "检索关键词或短句，尽量具体（当 sort 为 recent 或 earliest 时可留空）"
                    },
                    "contacts": {
                        "type": "array",
                        "items": { "type": "string" },
                        "description": "可选，限定一个或多个联系人昵称"
                    },
                    "since_date": {
                        "type": "string",
                        "description": "可选，起始日期，格式 YYYY-MM-DD 或 YYYY-MM"
                    },
                    "until_date": {
                        "type": "string",
                        "description": "可选，截止日期，格式 YYYY-MM-DD 或 YYYY-MM"
                    },
                    "sort": {
                        "type": "string",
                        "enum": ["relevance", "recent", "earliest"],
                        "description": "排序方式：relevance=相关性优先（默认），recent=最新记录优先，earliest=最早记录优先"
                    },
                    "limit": {
                        "type": "integer",
                        "description": "返回条数，1~10，默认 6"
                    }
                }
            }),
        ),
        ToolDef::function(
            "search_exact_messages",
            "精确统计某个确切关键词/词组在聊天中出现过多少次，并返回包含该词的代表原话及日期。",
            json!({
                "type": "object",
                "properties": {
                    "keyword": {
                        "type": "string",
                        "description": "要精确查找和计数的词或短语"
                    },
                    "contacts": {
                        "type": "array",
                        "items": { "type": "string" },
                        "description": "可选，限定联系人昵称"
                    },
                    "since_date": { "type": "string", "description": "可选，YYYY-MM-DD" },
                    "until_date": { "type": "string", "description": "可选，YYYY-MM-DD" }
                },
                "required": ["keyword"]
            }),
        ),
        ToolDef::function(
            "expand_chunk_context",
            "当某个已检索到的片段 [编号] 被截断、缺少前因后果时，展开该片段前后更多条原始聊天消息。",
            json!({
                "type": "object",
                "properties": {
                    "citation": {
                        "type": "integer",
                        "description": "片段的 1-based 编号（例如 [2] 填 2）"
                    },
                    "before": {
                        "type": "integer",
                        "description": "向前多看几条消息（1~20，默认 10）"
                    },
                    "after": {
                        "type": "integer",
                        "description": "向后多看几条消息（1~20，默认 10）"
                    }
                },
                "required": ["citation"]
            }),
        ),
        ToolDef::function(
            "get_contact_stats",
            "实时精确计算指定一个或多个联系人、或指定年份/时间段的聊天统计数据（消息数、主动发起、回复速度、连续天数、高频词、分享视频主题）。适合比较多人或对比不同年份。",
            json!({
                "type": "object",
                "properties": {
                    "contacts": {
                        "type": "array",
                        "items": { "type": "string" },
                        "description": "可选，联系人昵称列表；不传则统计全员"
                    },
                    "year": {
                        "type": "integer",
                        "description": "可选，按年份统计（例如 2025）"
                    },
                    "since_date": { "type": "string", "description": "可选，YYYY-MM-DD" },
                    "until_date": { "type": "string", "description": "可选，YYYY-MM-DD" }
                }
            }),
        ),
        ToolDef::function(
            "read_result",
            "本地只读分段读取被截断缓存的大型工具结果（不消耗外部请求）。支持按字符 offset/limit 分页或按 query 关键词检索。",
            json!({
                "type": "object",
                "properties": {
                    "result_id": {
                        "type": "string",
                        "description": "缓存结果短 ID，例如 r1"
                    },
                    "offset": {
                        "type": "integer",
                        "description": "起始字符偏移（按关键词检索时表示命中条数偏移），默认 0"
                    },
                    "limit": {
                        "type": "integer",
                        "description": "本次最多读取的字符数，默认按当前工具结果预算"
                    },
                    "query": {
                        "type": "string",
                        "description": "可选，在完整缓存结果中按关键词检索匹配行"
                    }
                },
                "required": ["result_id"]
            }),
        ),
        ToolDef::function(
            "request_tools",
            "按需解锁冷门扩展工具并追加到工具列表尾部。可选扩展工具：get_contact_overview（联系人长期历史摘要）、list_contacts（联系人目录与消息数）、compare_years（双年份变化对比）、list_memory_items（承诺/约定/种草清单）。",
            json!({
                "type": "object",
                "properties": {
                    "names": {
                        "type": "array",
                        "items": {
                            "type": "string",
                            "enum": [
                                "get_contact_overview",
                                "list_contacts",
                                "compare_years",
                                "list_memory_items"
                            ]
                        },
                        "description": "需要解锁的扩展工具名称列表"
                    }
                },
                "required": ["names"]
            }),
        ),
    ]
}

fn extended_tool_def(name: &str) -> Option<ToolDef> {
    match name {
        "get_contact_overview" => Some(ToolDef::function(
            "get_contact_overview",
            "读取一个或多个联系人的历史关系摘要（长期聊天提炼）与起止互动日期。",
            json!({
                "type": "object",
                "properties": {
                    "contacts": {
                        "type": "array",
                        "items": { "type": "string" },
                        "description": "联系人昵称列表"
                    }
                },
                "required": ["contacts"]
            }),
        )),
        "list_contacts" => Some(ToolDef::function(
            "list_contacts",
            "列出本地库中的联系人列表及消息数，用于确认准确昵称或查看有哪些常聊对象。",
            json!({
                "type": "object",
                "properties": {
                    "query": {
                        "type": "string",
                        "description": "可选，模糊筛选昵称关键词"
                    }
                }
            }),
        )),
        "compare_years" => Some(ToolDef::function(
            "compare_years",
            "精确对比两个年份的聊天消息量、活跃天数、深夜占比、高频词与视频主题变化。",
            json!({
                "type": "object",
                "properties": {
                    "year_a": { "type": "integer", "description": "对比年份 A，例如 2025" },
                    "year_b": { "type": "integer", "description": "对比年份 B，例如 2026" },
                    "contacts": {
                        "type": "array",
                        "items": { "type": "string" },
                        "description": "可选，限定联系人昵称"
                    }
                },
                "required": ["year_a", "year_b"]
            }),
        )),
        "list_memory_items" => Some(ToolDef::function(
            "list_memory_items",
            "查询本地提取的承诺、约定、种草与推荐清单。",
            json!({
                "type": "object",
                "properties": {
                    "contacts": {
                        "type": "array",
                        "items": { "type": "string" },
                        "description": "可选，限定联系人昵称"
                    },
                    "status": {
                        "type": "string",
                        "enum": ["open", "done", "dismissed"],
                        "description": "可选，筛选状态"
                    },
                    "limit": { "type": "integer", "description": "返回条数，默认 12" }
                }
            }),
        )),
        _ => None,
    }
}

fn unlock_extended_tools(active_tools: &mut Vec<ToolDef>, requested: &[String]) -> String {
    let mut added = Vec::new();
    let mut already = Vec::new();
    let mut unknown = Vec::new();
    for raw in requested {
        let name = raw.trim();
        if name.is_empty() {
            continue;
        }
        if active_tools.iter().any(|t| t.function.name == name) {
            already.push(name.to_string());
            continue;
        }
        if let Some(def) = extended_tool_def(name) {
            // 追加在列表尾部，保证前缀工具定义字节序完全稳定以维持 Prompt Cache 命中率
            active_tools.push(def);
            added.push(name.to_string());
        } else {
            unknown.push(name.to_string());
        }
    }
    let mut parts = Vec::new();
    if !added.is_empty() {
        parts.push(format!("已解锁扩展工具：{}，下一轮可直接调用。", added.join("、")));
    }
    if !already.is_empty() {
        parts.push(format!("以下工具已在列表中：{}。", already.join("、")));
    }
    if !unknown.is_empty() {
        parts.push(format!(
            "未知扩展工具：{}（可选：get_contact_overview、list_contacts、compare_years、list_memory_items）。",
            unknown.join("、")
        ));
    }
    if parts.is_empty() {
        "请通过 names 参数指定要解锁的工具名。".to_string()
    } else {
        parts.join(" ")
    }
}

fn parse_str_array(args: &Value, key: &str) -> Vec<String> {
    args.get(key)
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

fn execute_tool_call(
    paths: &Paths,
    conn: &Connection,
    cfg: &AppConfig,
    embedder: &dyn Embedder,
    call: &ToolCall,
    sources: &mut Vec<StoredSource>,
    chunk_to_cite: &mut HashMap<String, usize>,
) -> String {
    let args: Value = serde_json::from_str(&call.function.arguments).unwrap_or_else(|_| json!({}));

    match call.function.name.as_str() {
        "search_memories" => {
            let query = args.get("query").and_then(Value::as_str).unwrap_or("").trim();
            let contacts = parse_str_array(&args, "contacts");
            let since = args
                .get("since_date")
                .and_then(Value::as_str)
                .and_then(|s| parse_iso_date(s, false));
            let until = args
                .get("until_date")
                .and_then(Value::as_str)
                .and_then(|s| parse_iso_date(s, true));
            let sort = args
                .get("sort")
                .and_then(Value::as_str)
                .unwrap_or("relevance");
            let limit = args
                .get("limit")
                .and_then(Value::as_u64)
                .map(|n| (n as usize).clamp(1, 10))
                .unwrap_or(6);

            let conv_ids = if contacts.is_empty() {
                None
            } else {
                match resolve_contacts(conn, &contacts) {
                    Ok(ids) if !ids.is_empty() => Some(ids),
                    Ok(_) => {
                        return format!(
                            "未找到联系人「{}」，可先调用 list_contacts 确认准确昵称。",
                            contacts.join("、")
                        );
                    }
                    Err(e) => return format!("解析联系人失败：{}", e),
                }
            };

            let raw_hits = match sort {
                "recent" if query.is_empty() => {
                    recent(conn, conv_ids.as_deref(), since, until, limit)
                }
                "earliest" if query.is_empty() => {
                    earliest(conn, conv_ids.as_deref(), since, until, limit)
                }
                _ => {
                    let bias = match sort {
                        "recent" => TimeBias::Recent,
                        "earliest" => TimeBias::Earliest,
                        _ => TimeBias::None,
                    };
                    if query.is_empty() {
                        recent(conn, conv_ids.as_deref(), since, until, limit)
                    } else {
                        search_enhanced(
                            conn,
                            embedder,
                            query,
                            &cfg.retrieval,
                            &SearchOptions {
                                conv_ids: conv_ids.as_deref(),
                                since,
                                until,
                                k: Some(limit),
                                context: None,
                                bias,
                                extra_queries: &[],
                            },
                        )
                    }
                }
            };

            let hits = match raw_hits {
                Ok(h) => enrich_hits(
                    conn,
                    h,
                    cfg.retrieval.context_expand_messages,
                    MAX_ENRICHED_CHARS,
                )
                .unwrap_or_default(),
                Err(e) => return format!("检索失败：{}", e),
            };

            if hits.is_empty() {
                return "该条件下没有检索到聊天片段。".to_string();
            }

            hits.iter()
                .map(|h| {
                    let cite = register_source(
                        sources,
                        chunk_to_cite,
                        h.chunk_id.clone(),
                        h.contact.clone(),
                        h.start_ts,
                    );
                    format!("【片段 [{}]】\n{}", cite, h.text)
                })
                .collect::<Vec<_>>()
                .join("\n\n")
        }

        "search_exact_messages" => {
            let keyword = args
                .get("keyword")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim();
            if keyword.is_empty() {
                return "请提供要查找的 keyword。".to_string();
            }
            let contacts = parse_str_array(&args, "contacts");
            let since = args
                .get("since_date")
                .and_then(Value::as_str)
                .and_then(|s| parse_iso_date(s, false));
            let until = args
                .get("until_date")
                .and_then(Value::as_str)
                .and_then(|s| parse_iso_date(s, true));
            let conv_ids = if contacts.is_empty() {
                None
            } else {
                match resolve_contacts(conn, &contacts) {
                    Ok(ids) if !ids.is_empty() => Some(ids),
                    Ok(_) => return format!("未找到联系人「{}」。", contacts.join("、")),
                    Err(e) => return format!("解析联系人失败：{}", e),
                }
            };

            match search_exact_messages(
                conn,
                keyword,
                conv_ids.as_deref(),
                since,
                until,
                cfg.privacy.include_groups,
                12,
            ) {
                Ok(res) => {
                    if res.total_matches == 0 {
                        return format!("没有找到包含「{}」的消息。", res.keyword);
                    }
                    let mut lines = vec![format!(
                        "共精确命中 {} 条包含「{}」的消息（展示最多 12 条代表记录）：",
                        res.total_matches, res.keyword
                    )];
                    for m in res.samples {
                        let cite_tag = match m.chunk_id {
                            Some(cid) => {
                                let c = register_source(
                                    sources,
                                    chunk_to_cite,
                                    cid,
                                    m.contact.clone(),
                                    m.ts,
                                );
                                format!(" [{}]", c)
                            }
                            None => String::new(),
                        };
                        lines.push(format!(
                            "- {}（{}）{}: {}{}",
                            m.time, m.contact, m.sender, m.text, cite_tag
                        ));
                    }
                    lines.join("\n")
                }
                Err(e) => format!("精确检索失败：{}", e),
            }
        }

        "expand_chunk_context" => {
            let citation = args.get("citation").and_then(Value::as_u64).unwrap_or(0) as usize;
            let before = args
                .get("before")
                .and_then(Value::as_u64)
                .map(|n| (n as usize).clamp(1, 20))
                .unwrap_or(10);
            let after = args
                .get("after")
                .and_then(Value::as_u64)
                .map(|n| (n as usize).clamp(1, 20))
                .unwrap_or(10);

            let Some(src) = citation.checked_sub(1).and_then(|idx| sources.get(idx)) else {
                return format!("无效的片段编号 [{}]，当前共有 {} 个片段。", citation, sources.len());
            };
            match get_chunk_context(conn, &src.chunk_id, before, after) {
                Ok(rows) if !rows.is_empty() => {
                    let body = rows
                        .into_iter()
                        .map(|m| {
                            let mark = if m.hit { "★ " } else { "  " };
                            format!("{}{} {}: {}", mark, m.time, m.sender, take_chars(&m.text, 160))
                        })
                        .collect::<Vec<_>>()
                        .join("\n");
                    format!("【片段 [{}] 展开前后文（★为原命中段）】\n{}", citation, body)
                }
                Ok(_) => format!("片段 [{}] 没有更多上下文。", citation),
                Err(e) => format!("展开上下文失败：{}", e),
            }
        }

        "get_contact_stats" => {
            let contacts = parse_str_array(&args, "contacts");
            let year = args.get("year").and_then(Value::as_i64).map(|y| y as i32);
            let since = args
                .get("since_date")
                .and_then(Value::as_str)
                .and_then(|s| parse_iso_date(s, false));
            let until = args
                .get("until_date")
                .and_then(Value::as_str)
                .and_then(|s| parse_iso_date(s, true));
            let conv_ids = if contacts.is_empty() {
                None
            } else {
                match resolve_contacts(conn, &contacts) {
                    Ok(ids) if !ids.is_empty() => Some(ids),
                    Ok(_) => return format!("未找到联系人「{}」。", contacts.join("、")),
                    Err(e) => return format!("解析联系人失败：{}", e),
                }
            };

            match compute_stats(
                conn,
                &StatsFilter {
                    excluded_conv_ids: Vec::new(),
                    year,
                    since,
                    until,
                    conv_ids,
                    include_groups: cfg.privacy.include_groups,
                },
            ) {
                Ok(rep) if rep.totals.messages > 0 => stats_card(&rep, 10),
                Ok(_) => "该筛选范围内没有聊天消息。".to_string(),
                Err(e) => format!("统计失败：{}", e),
            }
        }

        "get_contact_overview" => {
            let contacts = parse_str_array(&args, "contacts");
            if contacts.is_empty() {
                return "请提供至少一个联系人名称。".to_string();
            }
            let conv_ids = match resolve_contacts(conn, &contacts) {
                Ok(ids) if !ids.is_empty() => ids,
                Ok(_) => return format!("未找到联系人「{}」。", contacts.join("、")),
                Err(e) => return format!("解析联系人失败：{}", e),
            };
            match load_contact_summaries(conn, &conv_ids) {
                Ok(list) if !list.is_empty() => list
                    .into_iter()
                    .map(|info| {
                        let span = match (info.first_ts, info.last_ts) {
                            (Some(a), Some(b)) => {
                                format!("{} ~ {}", fmt_dt(a, "%Y-%m-%d"), fmt_dt(b, "%Y-%m-%d"))
                            }
                            _ => "时间未知".to_string(),
                        };
                        let sum = info
                            .summary
                            .filter(|s| !s.trim().is_empty())
                            .unwrap_or_else(|| "（尚未生成画像摘要，可改用 get_contact_stats 或 search_memories）".to_string());
                        format!("### {}（{} 条消息，{}）\n{}", info.name, info.msg_count, span, take_chars(&sum, 700))
                    })
                    .collect::<Vec<_>>()
                    .join("\n\n"),
                Ok(_) => "没有找到对应联系人摘要。".to_string(),
                Err(e) => format!("读取摘要失败：{}", e),
            }
        }

        "list_contacts" => {
            let query = args.get("query").and_then(Value::as_str).unwrap_or("").trim();
            let mut sql = String::from(
                "SELECT name, msg_count, first_ts, last_ts FROM conversations WHERE 1=1",
            );
            let mut bind: Vec<rusqlite::types::Value> = Vec::new();
            if !cfg.privacy.include_groups {
                sql.push_str(" AND type != 'group'");
            }
            if !query.is_empty() {
                sql.push_str(" AND name LIKE ?");
                bind.push(rusqlite::types::Value::Text(format!("%{}%", query)));
            }
            sql.push_str(" ORDER BY msg_count DESC LIMIT 25");

            let Ok(mut stmt) = conn.prepare(&sql) else {
                return "查询联系人列表失败。".to_string();
            };
            let rows: Vec<(String, i64, Option<i64>, Option<i64>)> = stmt
                .query_map(rusqlite::params_from_iter(bind.iter()), |r| {
                    Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
                })
                .ok()
                .map(|iter| iter.filter_map(|r| r.ok()).collect())
                .unwrap_or_default();

            if rows.is_empty() {
                return "没有匹配的联系人。".to_string();
            }
            rows.into_iter()
                .map(|(name, cnt, first, last)| {
                    let span = match (first, last) {
                        (Some(a), Some(b)) => {
                            format!("{} ~ {}", fmt_dt(a, "%Y-%m-%d"), fmt_dt(b, "%Y-%m-%d"))
                        }
                        _ => "-".to_string(),
                    };
                    format!("- {}（{} 条，{}）", name, cnt, span)
                })
                .collect::<Vec<_>>()
                .join("\n")
        }

        "compare_years" => {
            let year_a = args.get("year_a").and_then(Value::as_i64).unwrap_or(0) as i32;
            let year_b = args.get("year_b").and_then(Value::as_i64).unwrap_or(0) as i32;
            if year_a <= 0 || year_b <= 0 {
                return "请提供有效的 year_a 和 year_b（例如 2025 和 2026）。".to_string();
            }
            let contacts = parse_str_array(&args, "contacts");
            let conv_ids = if contacts.is_empty() {
                None
            } else {
                match resolve_contacts(conn, &contacts) {
                    Ok(ids) if !ids.is_empty() => Some(ids),
                    Ok(_) => return format!("未找到联系人「{}」。", contacts.join("、")),
                    Err(e) => return format!("解析联系人失败：{}", e),
                }
            };
            match compare_years(
                conn,
                paths,
                year_a,
                year_b,
                conv_ids.as_deref(),
                cfg.privacy.include_groups,
            ) {
                Ok(cmp) => {
                    let top_a = cmp
                        .stats_a
                        .top_words
                        .iter()
                        .take(5)
                        .map(|(w, n)| format!("{}({})", w, n))
                        .collect::<Vec<_>>()
                        .join("、");
                    let top_b = cmp
                        .stats_b
                        .top_words
                        .iter()
                        .take(5)
                        .map(|(w, n)| format!("{}({})", w, n))
                        .collect::<Vec<_>>()
                        .join("、");
                    format!(
                        "### {} vs {} 跨年对比\n\
                         - {} 年：{} 条消息（我 {} / 对方 {}），活跃 {} 天，分享 {} 次，深夜占比 {:.1}%；高频词：{}\n\
                         - {} 年：{} 条消息（我 {} / 对方 {}），活跃 {} 天，分享 {} 次，深夜占比 {:.1}%；高频词：{}\n\
                         - 变化量：消息 {:+} 条，活跃天数 {:+} 天，分享 {:+} 次",
                        year_a,
                        year_b,
                        year_a,
                        cmp.stats_a.messages,
                        cmp.stats_a.mine,
                        cmp.stats_a.theirs,
                        cmp.stats_a.active_days,
                        cmp.stats_a.shares,
                        cmp.stats_a.late_night_ratio * 100.0,
                        if top_a.is_empty() { "无".to_string() } else { top_a },
                        year_b,
                        cmp.stats_b.messages,
                        cmp.stats_b.mine,
                        cmp.stats_b.theirs,
                        cmp.stats_b.active_days,
                        cmp.stats_b.shares,
                        cmp.stats_b.late_night_ratio * 100.0,
                        if top_b.is_empty() { "无".to_string() } else { top_b },
                        cmp.delta.messages_diff,
                        cmp.delta.active_days_diff,
                        cmp.delta.shares_diff,
                    )
                }
                Err(e) => format!("跨年对比失败：{}", e),
            }
        }

        "list_memory_items" => {
            let contacts = parse_str_array(&args, "contacts");
            let status = args.get("status").and_then(Value::as_str);
            let limit = args
                .get("limit")
                .and_then(Value::as_u64)
                .map(|n| (n as usize).clamp(1, 30))
                .unwrap_or(12);
            let conv_ids = if contacts.is_empty() {
                None
            } else {
                match resolve_contacts(conn, &contacts) {
                    Ok(ids) if !ids.is_empty() => Some(ids),
                    Ok(_) => return format!("未找到联系人「{}」。", contacts.join("、")),
                    Err(e) => return format!("解析联系人失败：{}", e),
                }
            };
            match list_memory_items(
                conn,
                conv_ids.as_deref(),
                None,
                status,
                cfg.privacy.include_groups,
                limit,
            ) {
                Ok(items) if !items.is_empty() => items
                    .into_iter()
                    .map(|it| {
                        format!(
                            "- [{}|{}] {}（{}）：{}",
                            it.category, it.status, it.contact_name, it.time, it.summary
                        )
                    })
                    .collect::<Vec<_>>()
                    .join("\n"),
                Ok(_) => "当前筛选范围内暂无承诺、约定或种草记录。".to_string(),
                Err(e) => format!("读取承诺清单失败：{}", e),
            }
        }

        other => format!("未知工具：{}", other),
    }
}

fn is_deep_analysis_question(q: &str) -> bool {
    const HINTS: &[&str] = &[
        "为什么",
        "关系变淡",
        "关系变化",
        "变淡了",
        "疏远",
        "演化",
        "复盘",
        "深度分析",
        "分析一下",
        "性格变化",
        "我们之间",
        "默契",
        "暗示",
    ];
    HINTS.iter().any(|h| q.contains(h))
}

/// 异步流式问答（支持双模型路由 + 可选 Reranker 精排 + Agentic 本地工具调用 + 增强 RAG + 高保真「按我的语气回复」），
/// 严格保证任何异常路径都会发送终止事件 `StreamEvent::Error`。
pub async fn ask_stream<F>(
    paths: &Paths,
    cfg: Option<&AppConfig>,
    params: AskParams,
    embedder: Option<Arc<dyn Embedder>>,
    llm: Option<Arc<LlmClient>>,
    cancel: Option<CancellationToken>,
    on_event: F,
) -> Result<String>
where
    F: FnMut(StreamEvent),
{
    let router = llm.map(|c| Arc::new(LlmRouter::single(c, Some(paths))));
    ask_stream_with_engines(paths, cfg, params, embedder, router, None, cancel, on_event).await
}

/// 支持注入自定义 `LlmRouter` 与 `Reranker` 的流式问答入口。
#[allow(clippy::too_many_arguments)]
pub async fn ask_stream_with_engines<F>(
    paths: &Paths,
    cfg: Option<&AppConfig>,
    params: AskParams,
    embedder: Option<Arc<dyn Embedder>>,
    router: Option<Arc<LlmRouter>>,
    reranker: Option<Arc<dyn Reranker>>,
    cancel: Option<CancellationToken>,
    mut on_event: F,
) -> Result<String>
where
    F: FnMut(StreamEvent),
{
    let mut terminated = false;
    let res = {
        let mut emit = |ev: StreamEvent| {
            // 终态事件（done/error）只允许发送一次，之后的事件全部丢弃
            if terminated {
                return;
            }
            if matches!(ev, StreamEvent::Done { .. } | StreamEvent::Error { .. }) {
                terminated = true;
            }
            on_event(ev);
        };
        ask_stream_inner(
            paths,
            cfg,
            params,
            embedder,
            router,
            reranker,
            cancel,
            &mut emit,
        )
        .await
    };
    if let Err(ref e) = res {
        if !terminated {
            on_event(StreamEvent::Error {
                message: e.to_user_message(),
            });
        }
    }
    res
}

#[allow(clippy::too_many_arguments)]
async fn ask_stream_inner<F>(
    paths: &Paths,
    cfg: Option<&AppConfig>,
    params: AskParams,
    embedder: Option<Arc<dyn Embedder>>,
    router: Option<Arc<LlmRouter>>,
    reranker: Option<Arc<dyn Reranker>>,
    cancel: Option<CancellationToken>,
    on_event: &mut F,
) -> Result<String>
where
    F: FnMut(StreamEvent),
{
    if cancel.as_ref().is_some_and(|c| c.is_cancelled()) {
        return Err(CoreError::Cancelled);
    }

    let owned_cfg;
    let cfg = match cfg {
        Some(c) => c,
        None => {
            owned_cfg = load_config(paths)?;
            &owned_cfg
        }
    };
    let router = router.unwrap_or_else(|| Arc::new(LlmRouter::from_config(cfg, Some(paths))));
    let reranker: Option<Arc<dyn Reranker>> = reranker.or_else(|| {
        if cfg.reranker_ready() {
            Some(Arc::new(ApiReranker::new_with_network(
                cfg.reranker.clone(),
                &cfg.network,
            )))
        } else {
            None
        }
    });
    let embedder = embedder.unwrap_or_else(|| create_embedder(cfg, paths));

    if params.reply_in_style {
        return run_style_reply(
            paths,
            cfg,
            &params,
            Some(embedder.as_ref()),
            &router,
            cancel,
            on_event,
        )
        .await;
    }

    let chat_task = if is_deep_analysis_question(&params.question) {
        LlmTask::DeepAnalysis
    } else {
        LlmTask::ChatAnswer
    };
    let (_, active_llm) = router.route(chat_task);

    // 1. 阶段 A：权限过滤 + 混合召回（RRF + 时间加权），并按需准备脱敏后的精排候选
    struct RetrievalPrep {
        picked: Vec<Skill>,
        searched: bool,
        skill_names: Vec<String>,
        raw_history: Vec<(String, String)>,
        history: Vec<(String, String)>,
        conv_ids: Option<Vec<String>>,
        eff_since: Option<i64>,
        eff_until: Option<i64>,
        note: Option<String>,
        hits: Vec<Hit>,
        rerank_input: Option<(String, Vec<String>)>,
        carry: Vec<String>,
    }

    let prep = {
        let conn = db::connect(paths)?;
        let all_skills = load_skills(paths, None);
        let disabled: Vec<String> = match &params.enabled_skills {
            Some(list) if !list.is_empty() => all_skills
                .iter()
                .filter(|s| !list.iter().any(|x| x == &s.key || x == &s.name))
                .map(|s| s.key.clone())
                .collect(),
            _ => cfg.answer.disabled_skills.clone(),
        };
        let picked = select_skills(&all_skills, &params.question, &disabled);
        let searched = picked.iter().all(|s| s.search);
        let skill_names: Vec<String> = picked.iter().map(|s| s.name.clone()).collect();

        let (raw_history, last_sources) = if params.session_id.is_empty() {
            (Vec::new(), Vec::new())
        } else {
            load_session_history(&conn, &params.session_id)?
        };
        let carry = if let Some((_, last_ans)) = raw_history.last() {
            if !last_sources.is_empty() {
                cited_chunks(last_ans, &last_sources, CARRY_LIMIT)
            } else {
                Vec::new()
            }
        } else {
            Vec::new()
        };
        let history = trim_history(
            &raw_history,
            cfg.answer.history_turns,
            cfg.answer.history_chars,
        );
        let prev_q = history.last().map(|(q, _)| q.as_str());

        // 联系人解析：优先 UI 显式筛选 → 自动识别问句提及的联系人 → 指代追问沿用上轮联系人
        let (mut conv_ids, mut note) = (None::<Vec<String>>, None::<String>);
        if let Some(contacts) = params.contacts.as_ref().filter(|c| !c.is_empty()) {
            let resolved = resolve_contacts(&conn, contacts)?;
            if resolved.is_empty() {
                note = Some(format!(
                    "没有找到联系人「{}」，已改为在全部聊天里查找",
                    contacts.join("、")
                ));
            } else {
                conv_ids = Some(resolved);
            }
        } else if searched {
            let auto_found =
                detect_contacts_in_text(&conn, &params.question, cfg.privacy.include_groups)?;
            if !auto_found.is_empty() {
                conv_ids = Some(auto_found.into_iter().map(|(id, _)| id).collect());
            } else if has_person_pronoun(&params.question) {
                let mut prev_cids = Vec::new();
                if let Some(pq) = prev_q {
                    prev_cids = detect_contacts_in_text(&conn, pq, cfg.privacy.include_groups)?
                        .into_iter()
                        .map(|(id, _)| id)
                        .collect();
                }
                if prev_cids.is_empty() && !last_sources.is_empty() {
                    let ph = vec!["?"; last_sources.len()].join(",");
                    let sql = format!("SELECT DISTINCT conv_id FROM chunks WHERE id IN ({})", ph);
                    if let Ok(mut stmt) = conn.prepare(&sql) {
                        let found: Vec<String> = stmt
                            .query_map(rusqlite::params_from_iter(last_sources.iter()), |r| {
                                r.get(0)
                            })
                            .ok()
                            .map(|it| it.filter_map(|r| r.ok()).collect())
                            .unwrap_or_default();
                        if found.len() <= 2 {
                            prev_cids = found;
                        }
                    }
                }
                if !prev_cids.is_empty() {
                    conv_ids = Some(prev_cids);
                }
            }
        }

        // 时间意图解析：不覆盖用户显式传入的 since_ts / until_ts
        let time_intent = extract_time_intent(&params.question, Local::now());
        let auto_time_used = params.since_ts.is_none()
            && params.until_ts.is_none()
            && (time_intent.since.is_some() || time_intent.until.is_some());
        let eff_since = params.since_ts.or(time_intent.since);
        let eff_until = params.until_ts.or(time_intent.until);

        let want_rerank_candidates = reranker.is_some()
            && searched
            && should_rerank(&params.question, cfg.reranker.candidate_count.max(cfg.retrieval.final_k));
        let candidate_k = if want_rerank_candidates {
            Some(
                cfg.reranker
                    .candidate_count
                    .max(cfg.retrieval.final_k)
                    .clamp(6, 40),
            )
        } else {
            None
        };

        let hits = if searched {
            let mut h = search_enhanced(
                &conn,
                embedder.as_ref(),
                &params.question,
                &cfg.retrieval,
                &SearchOptions {
                    conv_ids: conv_ids.as_deref(),
                    since: eff_since,
                    until: eff_until,
                    k: candidate_k,
                    context: prev_q,
                    bias: time_intent.bias,
                    extra_queries: &[],
                },
            )?;
            if h.is_empty() && auto_time_used {
                h = search_enhanced(
                    &conn,
                    embedder.as_ref(),
                    &params.question,
                    &cfg.retrieval,
                    &SearchOptions {
                        conv_ids: conv_ids.as_deref(),
                        since: None,
                        until: None,
                        k: candidate_k,
                        context: prev_q,
                        bias: time_intent.bias,
                        extra_queries: &[],
                    },
                )?;
            }
            h
        } else {
            Vec::new()
        };

        // 远程精排强制脱敏：所有候选片段已完成联系人与时间权限过滤，且脱敏后再脱离数据库连接发送 HTTP
        let rerank_input = if let Some(ref rr) = reranker {
            if want_rerank_candidates && should_rerank(&params.question, hits.len()) {
                let must_mask = rr.is_remote() || cfg.reranker.require_masking || cfg.privacy.masking;
                if must_mask {
                    let mut m = Masker::load(&conn)?;
                    let mq = m.mask(&params.question);
                    let mdocs: Vec<String> = hits.iter().map(|h| m.mask(&h.text)).collect();
                    m.save(&conn)?;
                    Some((mq, mdocs))
                } else {
                    Some((
                        params.question.clone(),
                        hits.iter().map(|h| h.text.clone()).collect(),
                    ))
                }
            } else {
                None
            }
        } else {
            None
        };

        RetrievalPrep {
            picked: picked.into_iter().cloned().collect(),
            searched,
            skill_names,
            raw_history,
            history,
            conv_ids,
            eff_since,
            eff_until,
            note,
            hits,
            rerank_input,
            carry,
        }
    };

    // 1. 阶段 B：可选异步 Reranker 精排（超时或错误时自动优雅回退原始排序）
    let mut hits = prep.hits;
    if let (Some(ref rr), Some((ref rq, ref rdocs))) = (&reranker, &prep.rerank_input) {
        let top_n = cfg.reranker.top_n.clamp(1, hits.len());
        match rr.rerank(rq, rdocs, top_n).await {
            Ok(ranked) if !ranked.is_empty() => {
                hits = apply_rerank(hits, &ranked, top_n);
                hits.sort_by_key(|h| h.start_ts);
            }
            Ok(_) | Err(_) => {
                // 回退到原始 RRF + 时间加权排序（按分数降序截断至 final_k，再按时间正序）
                hits.sort_by(|a, b| {
                    b.score
                        .partial_cmp(&a.score)
                        .unwrap_or(std::cmp::Ordering::Equal)
                });
                hits.truncate(cfg.retrieval.final_k);
                hits.sort_by_key(|h| h.start_ts);
            }
        }
    } else if hits.len() > cfg.retrieval.final_k {
        hits.sort_by(|a, b| {
            b.score
                .partial_cmp(&a.score)
                .unwrap_or(std::cmp::Ordering::Equal)
        });
        hits.truncate(cfg.retrieval.final_k);
        hits.sort_by_key(|h| h.start_ts);
    }

    // 1. 阶段 C：补全追问引用/最新/最早上下文 + Small-to-Big 展开 + 构建系统提示词
    let (
        hits,
        mut sys,
        mut masker,
        masked_raw_history,
        masked_fallback_history,
        mut sources,
        mut chunk_to_cite,
        skill_names,
        note,
        tools_enabled,
        conv_ids,
        searched,
    ) = {
        let conn = db::connect(paths)?;
        let searched = prep.searched;
        let conv_ids = prep.conv_ids;
        let eff_since = prep.eff_since;
        let eff_until = prep.eff_until;

        if searched && !prep.carry.is_empty() {
            let seen: HashSet<String> = hits.iter().map(|h| h.chunk_id.clone()).collect();
            let missing: Vec<String> = prep
                .carry
                .into_iter()
                .filter(|c| !seen.contains(c))
                .collect();
            let extra = fetch(
                &conn,
                &missing,
                conv_ids.as_deref(),
                params.since_ts,
                params.until_ts,
            )?;
            hits.extend(extra);
            hits.sort_by_key(|h| h.start_ts);
        }

        if searched && wants_overview(&params.question) {
            let seen: HashSet<String> = hits.iter().map(|h| h.chunk_id.clone()).collect();
            let extra = recent(
                &conn,
                conv_ids.as_deref(),
                eff_since,
                eff_until,
                cfg.retrieval.final_k.min(6),
            )?;
            for h in extra {
                if !seen.contains(&h.chunk_id) {
                    hits.push(h);
                }
            }
            hits.sort_by_key(|h| h.start_ts);
        }

        if searched && wants_earliest(&params.question) {
            let seen: HashSet<String> = hits.iter().map(|h| h.chunk_id.clone()).collect();
            let extra = earliest(&conn, conv_ids.as_deref(), eff_since, eff_until, 4)?;
            for h in extra {
                if !seen.contains(&h.chunk_id) {
                    hits.push(h);
                }
            }
            hits.sort_by_key(|h| h.start_ts);
        }

        let hits = enrich_hits(
            &conn,
            hits,
            cfg.retrieval.context_expand_messages,
            MAX_ENRICHED_CHARS,
        )?;

        let mut masker = if cfg.privacy.masking {
            Some(Masker::load(&conn)?)
        } else {
            None
        };

        let focused_context = conv_ids.as_deref().map(|ids| {
            build_focused_contact_context(
                &conn,
                ids,
                eff_since,
                eff_until,
                cfg.privacy.include_groups,
            )
        });

        let tools_enabled = cfg.answer.agent_tools
            && searched
            && cfg.answer.max_tool_rounds > 0
            && active_llm.supports_tools();
        let picked_refs: Vec<&Skill> = prep.picked.iter().collect();
        let sys = system_prompt(
            paths,
            &conn,
            &picked_refs,
            cfg.privacy.include_groups,
            focused_context.as_deref(),
            tools_enabled,
        )?;

        // 历史送入自动压缩摘要前先统一脱敏，防止压缩请求泄漏明文敏感信息
        let masked_raw_history: Vec<(String, String)> = match masker.as_mut() {
            Some(m) => prep
                .raw_history
                .iter()
                .map(|(q, a)| (m.mask(q), m.mask(a)))
                .collect(),
            None => prep.raw_history,
        };
        let masked_fallback_history: Vec<(String, String)> = match masker.as_mut() {
            Some(m) => prep
                .history
                .iter()
                .map(|(q, a)| (m.mask(q), m.mask(a)))
                .collect(),
            None => prep.history,
        };
        if let Some(m) = &mut masker {
            m.save(&conn)?;
        }

        let sources = hits_to_sources(&hits);
        let mut chunk_to_cite = HashMap::with_capacity(sources.len());
        for (i, s) in sources.iter().enumerate() {
            chunk_to_cite.insert(s.chunk_id.clone(), i + 1);
        }
        (
            hits,
            sys,
            masker,
            masked_raw_history,
            masked_fallback_history,
            sources,
            chunk_to_cite,
            prep.skill_names,
            prep.note,
            tools_enabled,
            conv_ids,
            searched,
        )
    };

    // 1. 阶段 D：对话历史自动压缩摘要（超预算 75% 时先裁剪旧轮次，再用 Fast/Main 生成结构化 <compacted-summary>）
    let hits_tokens: usize = hits.iter().map(|h| estimate_tokens(&h.text) + 12).sum();
    let sys_and_ctx_tokens = estimate_tokens(&sys) + hits_tokens;
    let question_tokens = estimate_tokens(&params.question);
    let budget_tokens = if cfg.answer.context_budget_tokens > 0 {
        cfg.answer.context_budget_tokens
    } else {
        DEFAULT_CONTEXT_BUDGET_TOKENS
    };
    let compaction = compact_history_if_needed(
        &masked_raw_history,
        masked_fallback_history,
        sys_and_ctx_tokens,
        question_tokens,
        budget_tokens,
        &router,
        None,
    )
    .await;
    if let Some(summary) = compaction.summary {
        sys.push_str("\n\n# 较早对话压缩摘要\n");
        sys.push_str(&summary);
    }

    let mut messages = build_messages(
        &params.question,
        &hits,
        sys,
        masker.as_mut(),
        &compaction.recent_history,
        searched,
    );
    if let Some(m) = &mut masker {
        let conn = db::connect(paths)?;
        m.save(&conn)?;
    }

    on_event(StreamEvent::Meta {
        sources: sources.clone(),
        skills: skill_names.clone(),
        note: note.clone(),
    });

    let mut active_tools = if tools_enabled {
        Some(core_tool_defs())
    } else {
        None
    };

    let result_budget = if cfg.answer.result_budget_chars > 0 {
        cfg.answer.result_budget_chars
    } else {
        compute_result_budget(budget_tokens.saturating_mul(3))
    };
    let mut result_store = ResultStore::new(result_budget);

    let mut unmasker = StreamUnmasker::new(masker);
    let mut final_text = String::new();
    let max_rounds = if tools_enabled {
        cfg.answer.max_tool_rounds
    } else {
        0
    };

    for round in 0..=max_rounds {
        if cancel.as_ref().is_some_and(|c| c.is_cancelled()) {
            return Err(CoreError::Cancelled);
        }
        let allow_tools_this_round = round < max_rounds && active_llm.supports_tools();
        let opts = ChatOptions {
            max_tokens: None,
            json_mode: false,
            temperature: Some(cfg.answer.temperature),
            tools: if allow_tools_this_round {
                active_tools.clone()
            } else {
                None
            },
            tool_choice: None,
            thinking: None,
        };

        let turn = router
            .stream_chat_turn(chat_task, &messages, opts, cancel.clone(), |delta| {
                let out = unmasker.feed(delta);
                if !out.is_empty() {
                    final_text.push_str(&out);
                    on_event(StreamEvent::Delta { text: out });
                }
            })
            .await?;

        if turn.tool_calls.is_empty() || !allow_tools_this_round {
            break;
        }

        // 执行本轮全部本地毫秒级工具调用（统一经过 Masker 脱敏 + 大结果 ResultStore 分页缓存）
        messages.push(ChatMessage::assistant_tool_calls(
            Some(turn.content),
            Some(turn.reasoning),
            turn.tool_calls.clone(),
        ));

        let prev_sources_len = sources.len();
        {
            let conn = db::connect(paths)?;
            for tc in &turn.tool_calls {
                let tool_output = match tc.function.name.as_str() {
                    "read_result" => {
                        let args: Value = serde_json::from_str(&tc.function.arguments)
                            .unwrap_or_else(|_| json!({}));
                        let rid = args.get("result_id").and_then(Value::as_str).unwrap_or("");
                        let offset = args.get("offset").and_then(Value::as_u64).unwrap_or(0) as usize;
                        let limit = args
                            .get("limit")
                            .and_then(Value::as_u64)
                            .map(|v| v as usize);
                        let query = args.get("query").and_then(Value::as_str);
                        result_store.read(rid, offset, limit, query)
                    }
                    "request_tools" => {
                        let args: Value = serde_json::from_str(&tc.function.arguments)
                            .unwrap_or_else(|_| json!({}));
                        let names = parse_str_array(&args, "names");
                        if let Some(ref mut defs) = active_tools {
                            unlock_extended_tools(defs, &names)
                        } else {
                            "当前未启用工具模式。".to_string()
                        }
                    }
                    _ => {
                        let raw_result = execute_tool_call(
                            paths,
                            &conn,
                            cfg,
                            embedder.as_ref(),
                            tc,
                            &mut sources,
                            &mut chunk_to_cite,
                        );
                        let masked_result = match unmasker.masker_mut() {
                            Some(m) => {
                                let s = m.mask(&raw_result);
                                m.save(&conn)?;
                                s
                            }
                            None => raw_result,
                        };
                        result_store.store_or_passthrough(&tc.function.name, masked_result)
                    }
                };
                messages.push(ChatMessage::tool(
                    tc.id.clone(),
                    tc.function.name.clone(),
                    tool_output,
                ));
            }
        }

        // 若工具新增了引用片段，立刻推送更新后的 Meta，保证前端 [N] 点击抽屉一一对应
        if sources.len() != prev_sources_len {
            on_event(StreamEvent::Meta {
                sources: sources.clone(),
                skills: skill_names.clone(),
                note: note.clone(),
            });
        }
    }

    let tail = unmasker.flush();
    if !tail.is_empty() {
        final_text.push_str(&tail);
        on_event(StreamEvent::Delta { text: tail });
    }

    let msg_id = if !params.session_id.is_empty() {
        let conn = db::connect(paths)?;
        append_turn(
            &conn,
            &params.session_id,
            &params.question,
            &final_text,
            &sources,
            &skill_names,
            note.as_deref(),
        )?
    } else {
        uuid::Uuid::new_v4().to_string()
    };

    if let Some(sug) = detect_memory_suggestion(
        &params.question,
        conv_ids.as_deref(),
        &params.session_id,
    ) {
        on_event(StreamEvent::MemorySuggestion {
            suggestion_id: sug.suggestion_id,
            conv_id: sug.conv_id,
            content: sug.content,
            reason: sug.reason,
            source_session_id: sug.source_session_id,
        });
    }

    on_event(StreamEvent::Done {
        message_id: msg_id,
    });
    Ok(final_text)
}

async fn run_style_reply<F>(
    paths: &Paths,
    cfg: &AppConfig,
    params: &AskParams,
    embedder: Option<&dyn Embedder>,
    router: &LlmRouter,
    cancel: Option<CancellationToken>,
    on_event: &mut F,
) -> Result<String>
where
    F: FnMut(StreamEvent),
{
    let contact_hint = params
        .contacts
        .as_ref()
        .and_then(|v| v.first())
        .cloned()
        .unwrap_or_default();

    let (messages, masker, note) = {
        let conn = db::connect(paths)?;
        let conv_ids = if contact_hint.is_empty() {
            Vec::new()
        } else {
            resolve_contacts(&conn, std::slice::from_ref(&contact_hint))?
        };
        let contact_name = if let Some(cid) = conv_ids.first() {
            conn.query_row(
                "SELECT name FROM conversations WHERE id = ?1",
                params![cid],
                |r| r.get::<_, String>(0),
            )
            .optional()?
            .unwrap_or_else(|| contact_hint.clone())
        } else if !contact_hint.is_empty() {
            let msg = format!("没有找到联系人「{}」", contact_hint);
            on_event(StreamEvent::Meta {
                sources: vec![],
                skills: vec!["语伴".to_string()],
                note: Some(msg.clone()),
            });
            on_event(StreamEvent::Error {
                message: msg.clone(),
            });
            return Ok(String::new());
        } else {
            "对方".to_string()
        };

        let style_ctx = load_style_context(&conn, embedder, &conv_ids, &params.question, 14)?;
        let relationship_raw = if !conv_ids.is_empty() {
            build_focused_contact_context(&conn, &conv_ids, None, None, cfg.privacy.include_groups)
        } else {
            String::new()
        };

        let mut masker = if cfg.privacy.masking {
            Some(Masker::load(&conn)?)
        } else {
            None
        };
        let mut mask = |s: &str| -> String {
            match masker.as_mut() {
                Some(m) => m.mask(s),
                None => s.to_string(),
            }
        };

        let recent_block = if style_ctx.recent_dialogue.is_empty() {
            "（暂无近期上下文）".to_string()
        } else {
            style_ctx
                .recent_dialogue
                .iter()
                .map(|line| mask(line))
                .collect::<Vec<_>>()
                .join("\n")
        };

        let pairs_block = if style_ctx.matched_pairs.is_empty() {
            "（没有找到你发给对方的文字消息）".to_string()
        } else {
            style_ctx
                .matched_pairs
                .iter()
                .map(|(theirs, mine)| {
                    if theirs.is_empty() {
                        format!("- 我：{}", mask(mine))
                    } else {
                        format!("- 对方：{}\n  我回：{}", mask(theirs), mask(mine))
                    }
                })
                .collect::<Vec<_>>()
                .join("\n")
        };

        let rel_block = if relationship_raw.trim().is_empty() {
            "（暂无该联系人的专属关系背景）".to_string()
        } else {
            mask(relationship_raw.trim())
        };

        let tpl = fs::read_to_string(paths.prompts_dir().join("style_reply.md")).unwrap_or_else(|_| {
            "请模仿我平时和 {contact} 聊天的语气给出 3 条回复建议。\n\n风格：\n{style}\n\n样本：\n{samples}"
                .to_string()
        });

        let mut prompt = tpl
            .replace("{contact}", &mask(&contact_name))
            .replace("{style}", &mask(&style_section(&conn, paths)));

        if prompt.contains("{recent}") || prompt.contains("{relationship}") {
            prompt = prompt
                .replace("{recent}", &recent_block)
                .replace("{relationship}", &rel_block)
                .replace("{samples}", &pairs_block);
        } else {
            let combined = format!(
                "### 最近正在聊的上下文\n{}\n\n### 类似语境下你平时给 TA 的真实回复\n{}\n\n### 关系背景\n{}",
                recent_block, pairs_block, rel_block
            );
            prompt = prompt.replace("{samples}", &combined);
        }

        let user_msg = format!("对方刚刚发来：{}", mask(&params.question));
        if let Some(m) = &mut masker {
            m.save(&conn)?;
        }
        (
            vec![ChatMessage::system(prompt), ChatMessage::user(user_msg)],
            masker,
            None::<String>,
        )
    };

    let skill_names = vec!["语伴".to_string()];
    on_event(StreamEvent::Meta {
        sources: vec![],
        skills: skill_names.clone(),
        note: note.clone(),
    });

    let mut unmasker = StreamUnmasker::new(masker);
    let mut final_text = String::new();
    let _turn = router
        .stream_chat_turn(
            LlmTask::StyleReply,
            &messages,
            ChatOptions {
                max_tokens: None,
                json_mode: false,
                temperature: Some(cfg.answer.temperature),
                ..Default::default()
            },
            cancel,
            |delta| {
                let out = unmasker.feed(delta);
                if !out.is_empty() {
                    final_text.push_str(&out);
                    on_event(StreamEvent::Delta { text: out });
                }
            },
        )
        .await?;

    let tail = unmasker.flush();
    if !tail.is_empty() {
        final_text.push_str(&tail);
        on_event(StreamEvent::Delta { text: tail });
    }

    let msg_id = if !params.session_id.is_empty() {
        let conn = db::connect(paths)?;
        append_turn(
            &conn,
            &params.session_id,
            &params.question,
            &final_text,
            &[],
            &skill_names,
            note.as_deref(),
        )?
    } else {
        uuid::Uuid::new_v4().to_string()
    };

    on_event(StreamEvent::Done {
        message_id: msg_id,
    });
    Ok(final_text)
}
