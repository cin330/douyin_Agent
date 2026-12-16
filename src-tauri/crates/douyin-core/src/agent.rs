//! RAG 问答编排与「按我的语气回复」（与原 `core/agent.py` 行为完全一致）。

use crate::chatlog::{append_turn, load_session_history, StoredSource};
use crate::chunker::fmt_dt;
use crate::config::{load_config, AppConfig, Paths};
use crate::db;
use crate::embedder::{create_embedder, Embedder};
use crate::error::{CoreError, Result};
use crate::etl::take_chars;
use crate::llm::{ChatMessage, ChatOptions, LlmClient};
use crate::masking::{Masker, StreamUnmasker};
use crate::retriever::{fetch, recent, resolve_contacts, search, wants_overview, Hit};
use crate::skills::{load_skills, render_skills, select_skills, Skill};
use regex::Regex;
use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::fs;
use std::sync::{Arc, OnceLock};
use tokio_util::sync::CancellationToken;

pub const NO_PROFILE: &str = "（还没有生成画像）";
pub const CARRY_LIMIT: usize = 4;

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

fn system_prompt(paths: &Paths, conn: &Connection, skills: &[&Skill]) -> Result<String> {
    let tpl = fs::read_to_string(paths.prompts_dir().join("answer_system.md")).unwrap_or_else(|_| {
        "你是用户的个人抖音聊天记忆助手。\n{skills}\n\n## 画像\n{profile}\n\n## 统计\n{stats}".to_string()
    });
    let profile = fs::read_to_string(paths.profile())
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| NO_PROFILE.to_string());
    let stats = db::get_meta(conn, "stats_card")?
        .unwrap_or_else(|| "（还没有统计数据，运行一次建库即可生成）".to_string());
    // 技能先替换，防止画像/统计里出现 {skills} 字样被误替换
    Ok(tpl
        .replace("{skills}", &render_skills(skills))
        .replace("{profile}", &profile)
        .replace("{stats}", &stats))
}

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

    let context = if !hits.is_empty() {
        hits.iter()
            .enumerate()
            .map(|(i, h)| format!("【片段 {}】\n{}", i + 1, mask(&h.text)))
            .collect::<Vec<_>>()
            .join("\n\n")
    } else if searched {
        "（没有检索到相关片段）".to_string()
    } else {
        "（这句是闲聊，没有翻聊天记录）".to_string()
    };

    let user_msg = format!(
        "## 聊天片段（检索系统按问题自动找的，不一定都相关）\n{}\n\n## 问题\n{}",
        context,
        mask(question)
    );

    let mut msgs = Vec::with_capacity(2 + history.len() * 2);
    msgs.push(ChatMessage::system(system));
    for (q, a) in history {
        msgs.push(ChatMessage::user(mask(q)));
        msgs.push(ChatMessage::assistant(mask(a)));
    }
    msgs.push(ChatMessage::user(user_msg));
    msgs
}

fn style_section(paths: &Paths) -> String {
    let Ok(text) = fs::read_to_string(paths.profile()) else {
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

fn hits_to_sources(hits: &[Hit]) -> Vec<StoredSource> {
    hits.iter()
        .map(|h| StoredSource {
            chunk_id: h.chunk_id.clone(),
            sender: h.contact.clone(),
            time: fmt_dt(h.start_ts, "%Y-%m-%d %H:%M"),
        })
        .collect()
}

/// 异步流式问答（支持普通 RAG 问答与「按我的语气回复」两种模式），
/// 严格保证每次调用按 `meta → delta* → done/error` 仅发送一次终态事件（`done` 或 `error`）。
pub async fn ask_stream<F>(
    paths: &Paths,
    cfg: Option<&AppConfig>,
    params: AskParams,
    embedder: Option<Arc<dyn Embedder>>,
    llm: Option<Arc<LlmClient>>,
    cancel: Option<CancellationToken>,
    mut on_event: F,
) -> Result<String>
where
    F: FnMut(StreamEvent),
{
    let mut terminated = false;
    let mut safe_emit = |ev: StreamEvent| {
        if terminated {
            return;
        }
        if matches!(ev, StreamEvent::Done { .. } | StreamEvent::Error { .. }) {
            terminated = true;
        }
        on_event(ev);
    };

    let res = ask_stream_inner(paths, cfg, params, embedder, llm, cancel, &mut safe_emit).await;
    match res {
        Ok(text) => {
            if !terminated {
                safe_emit(StreamEvent::Done {
                    message_id: uuid::Uuid::new_v4().to_string(),
                });
            }
            Ok(text)
        }
        Err(e) => {
            if !terminated {
                safe_emit(StreamEvent::Error {
                    message: e.to_user_message(),
                });
            }
            Err(e)
        }
    }
}

async fn ask_stream_inner<F>(
    paths: &Paths,
    cfg: Option<&AppConfig>,
    params: AskParams,
    embedder: Option<Arc<dyn Embedder>>,
    llm: Option<Arc<LlmClient>>,
    cancel: Option<CancellationToken>,
    on_event: &mut F,
) -> Result<String>
where
    F: FnMut(StreamEvent),
{
    if cancel.as_ref().is_some_and(CancellationToken::is_cancelled) {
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
    let llm = llm.unwrap_or_else(|| Arc::new(LlmClient::new(cfg.llm.clone())));

    if params.reply_in_style {
        return run_style_reply(paths, cfg, &params, &llm, cancel, on_event).await;
    }

    let embedder = embedder.unwrap_or_else(|| create_embedder(cfg, paths));

    // 1. 准备检索、技能与上下文（在释放 DB 连接后再进行流式 HTTP）
    let (messages, masker, sources, skill_names, note) = {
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

        let (mut conv_ids, mut note) = (None, None);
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
        }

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

        let mut hits = if searched {
            search(
                &conn,
                embedder.as_ref(),
                &params.question,
                &cfg.retrieval,
                conv_ids.as_deref(),
                params.since_ts,
                params.until_ts,
                None,
                prev_q,
            )?
        } else {
            Vec::new()
        };

        if searched && !carry.is_empty() {
            let seen: HashSet<String> = hits.iter().map(|h| h.chunk_id.clone()).collect();
            let missing: Vec<String> = carry.into_iter().filter(|c| !seen.contains(c)).collect();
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

        if searched
            && wants_overview(&params.question)
            && (conv_ids.is_some() || params.since_ts.is_some() || params.until_ts.is_some())
        {
            let seen: HashSet<String> = hits.iter().map(|h| h.chunk_id.clone()).collect();
            let extra = recent(
                &conn,
                conv_ids.as_deref(),
                params.since_ts,
                params.until_ts,
                cfg.retrieval.final_k,
            )?;
            for h in extra {
                if !seen.contains(&h.chunk_id) {
                    hits.push(h);
                }
            }
            hits.sort_by_key(|h| h.start_ts);
        }

        let mut masker = if cfg.privacy.masking {
            Some(Masker::load(&conn)?)
        } else {
            None
        };
        let sys = system_prompt(paths, &conn, &picked)?;
        let msgs = build_messages(
            &params.question,
            &hits,
            sys,
            masker.as_mut(),
            &history,
            searched,
        );
        if let Some(m) = &mut masker {
            m.save(&conn)?;
        }
        let sources = hits_to_sources(&hits);
        (msgs, masker, sources, skill_names, note)
    };

    on_event(StreamEvent::Meta {
        sources: sources.clone(),
        skills: skill_names.clone(),
        note: note.clone(),
    });

    let mut unmasker = StreamUnmasker::new(masker);
    let mut final_text = String::new();
    let stream_res = llm
        .stream_chat(
            &messages,
            ChatOptions {
                max_tokens: None,
                json_mode: false,
                temperature: Some(cfg.answer.temperature),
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
        .await;

    let tail = unmasker.flush();
    if !tail.is_empty() {
        final_text.push_str(&tail);
        on_event(StreamEvent::Delta { text: tail });
    }

    match stream_res {
        Ok(_) => {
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
            on_event(StreamEvent::Done {
                message_id: msg_id,
            });
            Ok(final_text)
        }
        Err(e) => Err(e),
    }
}

async fn run_style_reply<F>(
    paths: &Paths,
    cfg: &AppConfig,
    params: &AskParams,
    llm: &LlmClient,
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
                rusqlite::params![cid],
                |r| r.get::<_, String>(0),
            )
            .unwrap_or_else(|_| contact_hint.clone())
        } else if !contact_hint.is_empty() {
            let msg = format!("没有找到联系人「{}」", contact_hint);
            on_event(StreamEvent::Meta {
                sources: vec![],
                skills: vec!["按我的语气回复".to_string()],
                note: Some(msg.clone()),
            });
            on_event(StreamEvent::Error {
                message: msg.clone(),
            });
            return Ok(String::new());
        } else {
            "对方".to_string()
        };

        let sample_rows: Vec<String> = if conv_ids.is_empty() {
            let mut stmt = conn.prepare(
                "SELECT content FROM messages WHERE is_me = 1 AND kind IN ('text', 'emoji') \
                 ORDER BY ts DESC LIMIT 40",
            )?;
            let out: Vec<String> = stmt
                .query_map([], |r| r.get(0))?
                .collect::<std::result::Result<_, _>>()?;
            out
        } else {
            let ph = vec!["?"; conv_ids.len()].join(",");
            let sql = format!(
                "SELECT content FROM messages WHERE is_me = 1 AND kind IN ('text', 'emoji') \
                 AND conv_id IN ({}) ORDER BY ts DESC LIMIT 40",
                ph
            );
            let mut stmt = conn.prepare(&sql)?;
            let out: Vec<String> = stmt
                .query_map(rusqlite::params_from_iter(conv_ids.iter()), |r| r.get(0))?
                .collect::<std::result::Result<_, _>>()?;
            out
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

        let lines = if sample_rows.is_empty() {
            "（没有找到你发给对方的文字消息）".to_string()
        } else {
            sample_rows
                .iter()
                .rev()
                .map(|r| format!("- {}", mask(&take_chars(r, 80))))
                .collect::<Vec<_>>()
                .join("\n")
        };

        let tpl = fs::read_to_string(paths.prompts_dir().join("style_reply.md")).unwrap_or_else(|_| {
            "请模仿我平时和 {contact} 聊天的语气给出 3 条回复建议。\n\n风格：\n{style}\n\n样本：\n{samples}"
                .to_string()
        });
        let prompt = tpl
            .replace("{contact}", &contact_name)
            .replace("{samples}", &lines)
            .replace("{style}", &style_section(paths));
        let user_msg = format!("对方说：{}", mask(&params.question));
        if let Some(m) = &mut masker {
            m.save(&conn)?;
        }
        (
            vec![ChatMessage::system(prompt), ChatMessage::user(user_msg)],
            masker,
            None::<String>,
        )
    };

    let skill_names = vec!["按我的语气回复".to_string()];
    on_event(StreamEvent::Meta {
        sources: vec![],
        skills: skill_names.clone(),
        note: note.clone(),
    });

    let mut unmasker = StreamUnmasker::new(masker);
    let mut final_text = String::new();
    let res = llm
        .stream_chat(
            &messages,
            ChatOptions {
                max_tokens: None,
                json_mode: false,
                temperature: Some(cfg.answer.temperature),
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
        .await;
    let tail = unmasker.flush();
    if !tail.is_empty() {
        final_text.push_str(&tail);
        on_event(StreamEvent::Delta { text: tail });
    }

    match res {
        Ok(_) => {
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
        Err(e) => Err(e),
    }
}
