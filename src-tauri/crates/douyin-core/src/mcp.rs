//! 本地只读 MCP（Model Context Protocol）Server（stdio JSON-RPC 2.0）。
//!
//! 安全与隐私红线：
//! - 严格只读打开 SQLite（`db::open_readonly`），不写库、不建表、不修改 `mask_map`；
//! - 所有工具强制限定联系人白名单（`McpWhitelistSpec` / `config.mcp`），空白名单拒绝返回任何数据；
//! - 禁止任何工具回退到全员缓存（如 `meta.stats_card`、`data/my_profile.md` 或 `ScopeType::All`）；
//! - 强制经过 `Masker` 脱敏（即使 `config.privacy.masking == false` 也不可关闭），绝不调用 `unmask`。

use crate::config::{AppConfig, Paths};
use crate::db;
use crate::embedder::{create_embedder, Embedder};
use crate::error::Result;
use crate::masking::Masker;
use crate::memories;
use crate::retriever::{extract_time_intent, parse_iso_date, search_enhanced, SearchOptions};
use crate::scopes::{self, ProfileScope};
use crate::stats::{self, StatsFilter};
use chrono::Local;
use rusqlite::{params, Connection};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeSet;
use std::io::{self, BufRead, Write};
use std::sync::Arc;

pub const MCP_PROTOCOL_VERSION: &str = "2024-11-05";

/// CLI 或调用方传入的白名单配置（非空时优先于 `config.yaml` 中的 `mcp` 配置）。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct McpWhitelistSpec {
    pub conv_ids: Vec<String>,
    pub contacts: Vec<String>,
    pub person_ids: Vec<String>,
}

impl McpWhitelistSpec {
    pub fn is_empty(&self) -> bool {
        self.conv_ids.iter().all(|s| s.trim().is_empty())
            && self.contacts.iter().all(|s| s.trim().is_empty())
            && self.person_ids.iter().all(|s| s.trim().is_empty())
    }
}

/// 本地只读 MCP Server 实例。
pub struct McpServer {
    paths: Paths,
    cfg: AppConfig,
    spec: McpWhitelistSpec,
    embedder: Option<Arc<dyn Embedder>>,
}

impl McpServer {
    pub fn new(paths: Paths, cfg: AppConfig, spec: McpWhitelistSpec) -> Self {
        Self {
            paths,
            cfg,
            spec,
            embedder: None,
        }
    }

    /// 注入自定义向量化器（用于离线单元测试，避免触发模型下载）。
    pub fn with_embedder(mut self, embedder: Arc<dyn Embedder>) -> Self {
        self.embedder = Some(embedder);
        self
    }

    fn get_embedder(&self) -> Arc<dyn Embedder> {
        if let Some(ref e) = self.embedder {
            Arc::clone(e)
        } else {
            create_embedder(&self.cfg, &self.paths)
        }
    }

    /// 启动 stdio JSON-RPC 2.0 监听循环（日志只写 stderr，stdout 仅输出 JSON-RPC 报文）。
    pub fn run_stdio(&self) -> Result<()> {
        let stdin = io::stdin();
        let stdout = io::stdout();
        self.serve_io(stdin.lock(), stdout.lock())
    }

    /// 可测试的通用 IO JSON-RPC 2.0 服务循环。
    pub fn serve_io<R: BufRead, W: Write>(&self, mut reader: R, mut writer: W) -> Result<()> {
        let mut line = String::new();
        loop {
            line.clear();
            let n = reader.read_line(&mut line)?;
            if n == 0 {
                break;
            }
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            if let Some(resp) = self.handle_raw_line(trimmed) {
                serde_json::to_writer(&mut writer, &resp)?;
                writer.write_all(b"\n")?;
                writer.flush()?;
            }
        }
        Ok(())
    }

    /// 解析并处理单条 JSON-RPC 2.0 消息；通知类消息（无 `id`）返回 `None`。
    pub fn handle_raw_line(&self, line: &str) -> Option<Value> {
        let req: Value = match serde_json::from_str(line) {
            Ok(v) => v,
            Err(e) => {
                return Some(jsonrpc_error(
                    Value::Null,
                    -32700,
                    &format!("Parse error: {}", e),
                ));
            }
        };
        self.handle_request(&req)
    }

    pub fn handle_request(&self, req: &Value) -> Option<Value> {
        let id = req.get("id").cloned();
        let method = req.get("method").and_then(Value::as_str).unwrap_or("");
        let params = req.get("params").cloned().unwrap_or_else(|| json!({}));

        // JSON-RPC Notification（无 id）不返回响应
        if id.is_none() && method.starts_with("notifications/") {
            return None;
        }
        let resp_id = id.unwrap_or(Value::Null);

        match method {
            "initialize" => Some(jsonrpc_ok(
                resp_id,
                json!({
                    "protocolVersion": MCP_PROTOCOL_VERSION,
                    "capabilities": {
                        "tools": { "listChanged": false }
                    },
                    "serverInfo": {
                        "name": "qiyu-local-mcp",
                        "version": env!("CARGO_PKG_VERSION")
                    },
                    "instructions": "栖语本地只读 MCP 服务：所有工具严格限制在联系人白名单内，且强制脱敏，禁止访问全员缓存。"
                }),
            )),
            "notifications/initialized" => None,
            "ping" => Some(jsonrpc_ok(resp_id, json!({}))),
            "tools/list" => Some(jsonrpc_ok(resp_id, json!({ "tools": tool_definitions() }))),
            "tools/call" => {
                let name = params
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .trim();
                let args = params
                    .get("arguments")
                    .cloned()
                    .unwrap_or_else(|| json!({}));
                let result = self.call_tool(name, &args);
                Some(jsonrpc_ok(resp_id, result))
            }
            _ => Some(jsonrpc_error(
                resp_id,
                -32601,
                &format!("Method not found: {}", method),
            )),
        }
    }

    fn call_tool(&self, name: &str, args: &Value) -> Value {
        if crate::security::is_mcp_locked(&self.paths) {
            return tool_error(
                "应用锁已开启且当前处于锁定状态，本地只读 MCP 已暂停访问。请先在栖语桌面端解锁后再试。".to_string(),
                json!({ "allowed": false, "locked": true, "masked": true, "items": [] }),
            );
        }

        if !matches!(
            name,
            "search_memories" | "get_scoped_stats" | "get_profile" | "list_promises"
        ) {
            return tool_error(
                format!("未知工具：{}（仅提供只读的 search_memories / get_scoped_stats / get_profile / list_promises）", name),
                json!({ "allowed": false, "tool": name }),
            );
        }

        if crate::media::locked(&self.paths) {
            return tool_error("应用已锁定，请先解锁".into(), json!({"allowed":false}));
        }
        let conn = match db::open_readonly(&self.paths) {
            Ok(Some(c)) => c,
            Ok(None) => {
                return tool_error(
                    "本地知识库尚未创建，无法提供只读数据".to_string(),
                    json!({ "allowed": false, "masked": true, "items": [] }),
                );
            }
            Err(e) => {
                return tool_error(
                    format!("只读打开数据库失败：{}", e.to_user_message()),
                    json!({ "allowed": false, "masked": true }),
                );
            }
        };

        let whitelist = match self.resolve_whitelist(&conn) {
            Ok(w) => w,
            Err(e) => {
                return tool_error(
                    format!("解析 MCP 联系人白名单失败：{}", e.to_user_message()),
                    json!({ "allowed": false, "masked": true }),
                );
            }
        };

        // 硬性红线：空白名单不返回任何数据
        if whitelist.is_empty() {
            return tool_error(
                "MCP 联系人白名单为空：为保护隐私，拒绝返回任何数据。请通过 --allow-conv-id / --allow-contact / --allow-person-id 或 config.yaml 的 mcp 白名单显式授权联系人。".to_string(),
                json!({
                    "allowed": false,
                    "masked": true,
                    "scopeConvIds": [],
                    "items": []
                }),
            );
        }

        let requested = parse_optional_conv_ids(args.get("conv_ids"));
        let scoped_ids = match intersect_scope(&whitelist, requested.as_deref()) {
            Ok(ids) => ids,
            Err(reason) => {
                return tool_error(
                    reason,
                    json!({
                        "allowed": false,
                        "masked": true,
                        "scopeConvIds": [],
                        "items": []
                    }),
                );
            }
        };

        // 强制脱敏（内存只读加载已有 mask_map，绝不写库，且无视 privacy.masking=false）
        let mut masker = load_readonly_masker(&conn);

        match name {
            "search_memories" => self.tool_search_memories(&conn, &mut masker, &scoped_ids, args),
            "get_scoped_stats" => self.tool_get_scoped_stats(&conn, &mut masker, &scoped_ids, args),
            "get_profile" => self.tool_get_profile(&conn, &mut masker, &scoped_ids, args),
            "list_promises" => self.tool_list_promises(&conn, &mut masker, &scoped_ids, args),
            _ => unreachable!(),
        }
    }

    /// 解析生效的会话 ID 白名单（严格过滤掉群聊当 `include_groups=false` 且验证会话存在）。
    pub fn resolve_whitelist(&self, conn: &Connection) -> Result<BTreeSet<String>> {
        let mut raw_conv_ids: BTreeSet<String> = BTreeSet::new();
        let mut raw_contacts: Vec<String> = Vec::new();
        let mut raw_person_ids: Vec<String> = Vec::new();

        if !self.spec.is_empty() {
            for item in &self.spec.conv_ids {
                for part in item.split(',') {
                    let s = part.trim();
                    if !s.is_empty() {
                        raw_conv_ids.insert(s.to_string());
                    }
                }
            }
            for c in &self.spec.contacts {
                let s = c.trim();
                if !s.is_empty() {
                    raw_contacts.push(s.to_string());
                }
            }
            for p in &self.spec.person_ids {
                let s = p.trim();
                if !s.is_empty() {
                    raw_person_ids.push(s.to_string());
                }
            }
        } else {
            for id in &self.cfg.mcp.allowed_conv_ids {
                let s = id.trim();
                if !s.is_empty() {
                    raw_conv_ids.insert(s.to_string());
                }
            }
            for pid in &self.cfg.mcp.allowed_person_ids {
                let s = pid.trim();
                if !s.is_empty() {
                    raw_person_ids.push(s.to_string());
                }
            }
        }

        if raw_conv_ids.is_empty() && raw_contacts.is_empty() && raw_person_ids.is_empty() {
            return Ok(BTreeSet::new());
        }

        if !db::table_exists(conn, "conversations")? {
            return Ok(BTreeSet::new());
        }

        let include_groups = self.cfg.privacy.include_groups;
        let group_sql = if include_groups {
            ""
        } else {
            " AND type != 'group'"
        };

        // 解析按人物 ID 授权的会话
        if !raw_person_ids.is_empty() && db::table_exists(conn, "person_conversations")? {
            let mut stmt = conn.prepare(
                "SELECT conv_id FROM person_conversations WHERE person_id = ?1",
            )?;
            for pid in &raw_person_ids {
                let rows = stmt.query_map(params![pid], |r| r.get::<_, String>(0))?;
                for r in rows {
                    raw_conv_ids.insert(r?);
                }
            }
        }

        // 解析按联系人名称授权的会话（精确匹配 name）
        if !raw_contacts.is_empty() {
            let sql = format!(
                "SELECT id FROM conversations WHERE name = ?1{}",
                group_sql
            );
            let mut stmt = conn.prepare(&sql)?;
            for cname in &raw_contacts {
                let rows = stmt.query_map(params![cname], |r| r.get::<_, String>(0))?;
                for r in rows {
                    raw_conv_ids.insert(r?);
                }
            }
        }

        if raw_conv_ids.is_empty() {
            return Ok(BTreeSet::new());
        }

        // 校验白名单内会话均真实存在且满足 include_groups 策略
        let mut verified = BTreeSet::new();
        let sql = format!("SELECT id FROM conversations WHERE id = ?1{}", group_sql);
        let mut stmt = conn.prepare(&sql)?;
        for cid in raw_conv_ids {
            let mut rows = stmt.query_map(params![&cid], |r| r.get::<_, String>(0))?;
            if let Some(Ok(found)) = rows.next() {
                verified.insert(found);
            }
        }
        Ok(verified)
    }

    fn tool_search_memories(
        &self,
        conn: &Connection,
        masker: &mut Masker,
        scoped_ids: &[String],
        args: &Value,
    ) -> Value {
        let query = args
            .get("query")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("");
        if query.is_empty() {
            return tool_error(
                "参数 query 不能为空".to_string(),
                json!({ "allowed": true, "masked": true, "hits": [] }),
            );
        }
        let k = args
            .get("k")
            .and_then(Value::as_u64)
            .map(|v| (v as usize).clamp(1, 20))
            .unwrap_or_else(|| self.cfg.retrieval.final_k.clamp(1, 20));

        let explicit_since = parse_ts_or_date(args.get("since"), false);
        let explicit_until = parse_ts_or_date(args.get("until"), true);
        let ti = extract_time_intent(query, Local::now());
        let since = explicit_since.or(ti.since);
        let until = explicit_until.or(ti.until);

        let emb = self.get_embedder();
        let hits = match search_enhanced(
            conn,
            emb.as_ref(),
            query,
            &self.cfg.retrieval,
            &SearchOptions {
                conv_ids: Some(scoped_ids),
                since,
                until,
                k: Some(k),
                context: None,
                bias: ti.bias,
                extra_queries: &[],
            },
        ) {
            Ok(h) => h,
            Err(e) => {
                return tool_error(
                    format!("检索记忆失败：{}", e.to_user_message()),
                    json!({ "allowed": true, "masked": true, "hits": [] }),
                );
            }
        };

        let masked_hits: Vec<Value> = hits
            .into_iter()
            .filter(|h| scoped_ids.iter().any(|id| id == &h.conv_id))
            .map(|h| {
                json!({
                    "chunkId": h.chunk_id,
                    "convId": h.conv_id,
                    "contact": masker.mask(&h.contact),
                    "startTs": h.start_ts,
                    "endTs": h.end_ts,
                    "score": (h.score * 10000.0).round() / 10000.0,
                    "text": masker.mask(&h.text),
                })
            })
            .collect();

        tool_ok(json!({
            "allowed": true,
            "masked": true,
            "scopeConvIds": scoped_ids,
            "query": masker.mask(query),
            "total": masked_hits.len(),
            "hits": masked_hits,
        }))
    }

    fn tool_get_scoped_stats(
        &self,
        conn: &Connection,
        masker: &mut Masker,
        scoped_ids: &[String],
        args: &Value,
    ) -> Value {
        let year = args.get("year").and_then(Value::as_i64).map(|y| y as i32);
        let since = parse_ts_or_date(args.get("since"), false);
        let until = parse_ts_or_date(args.get("until"), true);

        // 严禁读取全员 stats_card 缓存；必须按 scoped_ids 现场计算
        let filter = StatsFilter {
            excluded_conv_ids: Vec::new(),
            year,
            since,
            until,
            conv_ids: Some(scoped_ids.to_vec()),
            include_groups: self.cfg.privacy.include_groups,
        };
        let rep = match stats::compute(conn, &filter) {
            Ok(r) => r,
            Err(e) => {
                return tool_error(
                    format!("统计计算失败：{}", e.to_user_message()),
                    json!({ "allowed": true, "masked": true }),
                );
            }
        };

        let contacts: Vec<Value> = rep
            .contacts
            .into_iter()
            .map(|c| {
                json!({
                    "convId": c.conv_id,
                    "name": masker.mask(&c.name),
                    "messages": c.messages,
                    "mine": c.mine,
                    "theirs": c.theirs,
                    "activeDays": c.active_days,
                    "myReplyMedianSecs": c.my_reply_median,
                    "theirReplyMedianSecs": c.their_reply_median,
                    "myStarts": c.my_starts,
                    "theirStarts": c.their_starts,
                    "sharesSent": c.shares_sent,
                    "sharesReceived": c.shares_received,
                    "longestStreak": c.longest_streak,
                })
            })
            .collect();

        let words_top: Vec<(String, i64)> = rep
            .words_top
            .into_iter()
            .map(|(w, n)| (masker.mask(&w), n))
            .collect();
        let share_topics: Vec<Value> = rep
            .share_topics
            .into_iter()
            .map(|t| {
                json!({
                    "topic": masker.mask(&t.topic),
                    "sent": t.sent,
                    "received": t.received,
                })
            })
            .collect();
        let common_shares: Vec<Value> = rep
            .common_shares
            .into_iter()
            .map(|v| {
                json!({
                    "itemId": v.item_id,
                    "title": masker.mask(&v.title),
                    "author": masker.mask(&v.author),
                    "topic": masker.mask(&v.topic),
                    "countMine": v.count_mine,
                    "countTheirs": v.count_theirs,
                })
            })
            .collect();

        tool_ok(json!({
            "allowed": true,
            "masked": true,
            "scopeConvIds": scoped_ids,
            "range": {
                "year": rep.range.year,
                "since": rep.range.since,
                "until": rep.range.until,
            },
            "totals": {
                "messages": rep.totals.messages,
                "mine": rep.totals.mine,
                "theirs": rep.totals.theirs,
                "charsMine": rep.totals.chars_mine,
                "charsTheirs": rep.totals.chars_theirs,
                "activeDays": rep.totals.active_days,
                "contacts": rep.totals.contacts,
                "shares": rep.totals.shares,
            },
            "lateNightRatio": rep.late_night_ratio,
            "monthly": rep.monthly,
            "contacts": contacts,
            "wordsTop": words_top,
            "shareTopics": share_topics,
            "commonShares": common_shares,
        }))
    }

    fn tool_get_profile(
        &self,
        conn: &Connection,
        masker: &mut Masker,
        scoped_ids: &[String],
        args: &Value,
    ) -> Value {
        let year = args.get("year").and_then(Value::as_i64).map(|y| y as i32);
        // 严禁构造 ScopeType::All，且严禁回退读取 data/my_profile.md 全员画像
        let scope = ProfileScope::from_input(Some(scoped_ids), year);
        if scope.is_empty() || scope.is_all_time_global() {
            return tool_error(
                "无效的白名单画像范围".to_string(),
                json!({ "allowed": false, "masked": true }),
            );
        }

        let rec = match scopes::get_profile_record(conn, &scope) {
            Ok(r) => r,
            Err(e) => {
                return tool_error(
                    format!("读取心象快照失败：{}", e.to_user_message()),
                    json!({ "allowed": true, "masked": true }),
                );
            }
        };

        match rec {
            Some(r) => tool_ok(json!({
                "allowed": true,
                "masked": true,
                "exists": true,
                "scopeType": r.scope_type,
                "scopeConvIds": r.conv_ids,
                "year": r.year,
                "title": masker.mask(&r.title),
                "contentMd": masker.mask(&r.content_md),
                "manualNotes": masker.mask(&r.manual_notes),
                "updatedAt": r.updated_at,
            })),
            None => tool_ok(json!({
                "allowed": true,
                "masked": true,
                "exists": false,
                "scopeType": scope.scope_type.as_str(),
                "scopeConvIds": scoped_ids,
                "year": year,
                "note": "当前白名单范围尚未生成专属心象快照；为防止越权，MCP 不会回退返回全员心象。",
            })),
        }
    }

    fn tool_list_promises(
        &self,
        conn: &Connection,
        masker: &mut Masker,
        scoped_ids: &[String],
        args: &Value,
    ) -> Value {
        let category = args
            .get("category")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let status = args
            .get("status")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let limit = args
            .get("limit")
            .and_then(Value::as_u64)
            .map(|v| (v as usize).clamp(1, 200))
            .unwrap_or(50);

        let items = match memories::list_memory_items(
            conn,
            Some(scoped_ids),
            category,
            status,
            self.cfg.privacy.include_groups,
            limit,
        ) {
            Ok(list) => list,
            Err(e) => {
                return tool_error(
                    format!("读取承诺与约定清单失败：{}", e.to_user_message()),
                    json!({ "allowed": true, "masked": true, "items": [] }),
                );
            }
        };

        let masked_items: Vec<Value> = items
            .into_iter()
            .filter(|it| scoped_ids.iter().any(|id| id == &it.conv_id))
            .map(|it| {
                json!({
                    "id": it.id,
                    "convId": it.conv_id,
                    "contactName": masker.mask(&it.contact_name),
                    "category": it.category,
                    "summary": masker.mask(&it.summary),
                    "quoteMsgId": it.quote_msg_id,
                    "quoteText": masker.mask(&it.quote_text),
                    "ts": it.ts,
                    "time": it.time,
                    "status": it.status,
                })
            })
            .collect();

        tool_ok(json!({
            "allowed": true,
            "masked": true,
            "scopeConvIds": scoped_ids,
            "total": masked_items.len(),
            "items": masked_items,
        }))
    }
}

fn load_readonly_masker(conn: &Connection) -> Masker {
    if db::table_exists(conn, "mask_map").unwrap_or(false) {
        Masker::load(conn).unwrap_or_default()
    } else {
        Masker::default()
    }
}

fn parse_optional_conv_ids(val: Option<&Value>) -> Option<Vec<String>> {
    let v = val?;
    if v.is_null() {
        return None;
    }
    let arr = v.as_array()?;
    let ids: Vec<String> = arr
        .iter()
        .filter_map(|x| x.as_str().map(str::trim))
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect();
    Some(ids)
}

fn intersect_scope(
    whitelist: &BTreeSet<String>,
    requested: Option<&[String]>,
) -> std::result::Result<Vec<String>, String> {
    match requested {
        None => Ok(whitelist.iter().cloned().collect()),
        Some(req) => {
            if req.is_empty() {
                return Err("参数 conv_ids 为空，拒绝返回数据".to_string());
            }
            let mut out = BTreeSet::new();
            let mut rejected = Vec::new();
            for id in req {
                if whitelist.contains(id) {
                    out.insert(id.clone());
                } else {
                    rejected.push(id.clone());
                }
            }
            if !rejected.is_empty() {
                return Err(format!(
                    "以下会话不在 MCP 白名单中，已拒绝越权访问：{}",
                    rejected.join("、")
                ));
            }
            Ok(out.into_iter().collect())
        }
    }
}

fn parse_ts_or_date(val: Option<&Value>, end_of_day: bool) -> Option<i64> {
    let v = val?;
    if let Some(ts) = v.as_i64() {
        return Some(ts);
    }
    if let Some(s) = v.as_str() {
        if let Ok(ts) = s.trim().parse::<i64>() {
            return Some(ts);
        }
        return parse_iso_date(s, end_of_day);
    }
    None
}

fn jsonrpc_ok(id: Value, result: Value) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "result": result,
    })
}

fn jsonrpc_error(id: Value, code: i64, message: &str) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": {
            "code": code,
            "message": message,
        }
    })
}

fn tool_ok(payload: Value) -> Value {
    let text = serde_json::to_string_pretty(&payload).unwrap_or_else(|_| "{}".to_string());
    json!({
        "content": [{ "type": "text", "text": text }],
        "structuredContent": payload,
        "isError": false,
    })
}

fn tool_error(message: String, mut payload: Value) -> Value {
    if let Some(obj) = payload.as_object_mut() {
        obj.insert("error".to_string(), Value::String(message.clone()));
    }
    let text = serde_json::to_string_pretty(&payload).unwrap_or(message);
    json!({
        "content": [{ "type": "text", "text": text }],
        "structuredContent": payload,
        "isError": true,
    })
}

fn tool_definitions() -> Value {
    let ro = json!({
        "readOnlyHint": true,
        "destructiveHint": false,
        "idempotentHint": true,
        "openWorldHint": false
    });
    json!([
        {
            "name": "search_memories",
            "description": "在联系人白名单范围内执行本地混合检索（FTS5 + 向量 + 时间偏置），返回强制脱敏后的记忆片段。",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "query": { "type": "string", "description": "检索问题或关键词" },
                    "conv_ids": {
                        "type": "array",
                        "items": { "type": "string" },
                        "description": "可选：进一步限定在白名单子集内；不可越出白名单"
                    },
                    "since": { "type": ["string", "integer"], "description": "起始日期（YYYY-MM-DD）或 Unix 秒级时间戳" },
                    "until": { "type": ["string", "integer"], "description": "截止日期（YYYY-MM-DD）或 Unix 秒级时间戳" },
                    "k": { "type": "integer", "minimum": 1, "maximum": 20, "description": "返回条数上限" }
                },
                "required": ["query"]
            },
            "annotations": ro
        },
        {
            "name": "get_scoped_stats",
            "description": "按联系人白名单与时间条件现场计算精确统计指标（绝不使用全员缓存），结果强制脱敏。",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "year": { "type": "integer", "description": "可选：自然年，如 2025" },
                    "conv_ids": {
                        "type": "array",
                        "items": { "type": "string" },
                        "description": "可选：白名单子集"
                    },
                    "since": { "type": ["string", "integer"], "description": "起始日期或 Unix 秒级时间戳" },
                    "until": { "type": ["string", "integer"], "description": "截止日期或 Unix 秒级时间戳" }
                }
            },
            "annotations": ro
        },
        {
            "name": "get_profile",
            "description": "读取当前白名单范围对应的专属心象快照（强制脱敏，禁止回退读取全员画像或 my_profile.md）。",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "conv_ids": {
                        "type": "array",
                        "items": { "type": "string" },
                        "description": "可选：白名单子集"
                    },
                    "year": { "type": "integer", "description": "可选：年度快照年份" }
                }
            },
            "annotations": ro
        },
        {
            "name": "list_promises",
            "description": "列出白名单联系人范围内的承诺、约定、种草与推荐清单（复用 Phase 3 清单并强制脱敏）。",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "conv_ids": {
                        "type": "array",
                        "items": { "type": "string" },
                        "description": "可选：白名单子集"
                    },
                    "category": {
                        "type": "string",
                        "enum": ["promise", "plan", "wishlist", "recommendation"]
                    },
                    "status": {
                        "type": "string",
                        "enum": ["open", "done", "dismissed"]
                    },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 200 }
                }
            },
            "annotations": ro
        }
    ])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chunker::build_chunks;
    use crate::index::KeywordStore;
    use std::fs;
    use std::io::Cursor;
    use tempfile::tempdir;

    struct DummyEmbedder;
    impl Embedder for DummyEmbedder {
        fn model_id(&self) -> &str {
            "test:dummy"
        }
        fn is_remote(&self) -> bool {
            false
        }
        fn embed_documents(
            &self,
            texts: &[String],
            _on_progress: Option<crate::embedder::EmbedProgress<'_>>,
        ) -> Result<Vec<Vec<f32>>> {
            Ok(texts.iter().map(|_| vec![1.0, 0.0]).collect())
        }
        fn embed_query(&self, _text: &str) -> Result<Vec<f32>> {
            Ok(vec![1.0, 0.0])
        }
    }

    fn seed_fixture(paths: &Paths) {
        let conn = db::connect(paths).unwrap();
        // 两位联系人：douyin:alice（白名单）与 douyin:bob（白名单外）
        conn.execute(
            "INSERT INTO conversations(id, name, type, owner_id, msg_count) VALUES ('douyin:alice', '林夏', 'private', 'me', 3)",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO conversations(id, name, type, owner_id, msg_count) VALUES ('douyin:bob', '陈越', 'private', 'me', 2)",
            [],
        )
        .unwrap();

        // 写入含敏感信息（手机、邮箱、链接、微信号）与承诺的消息
        let ts_base = 1746000000i64; // 2025-04-30
        conn.execute(
            "INSERT INTO messages(id, conv_id, sender_id, sender_name, is_me, ts, type, kind, content)
             VALUES ('douyin:alice#1', 'douyin:alice', 'u_a', '林夏', 0, ?1, 0, 'text', '我答应下次请你吃西湖桂花糕，手机 13800138000，邮箱 alice@example.com')",
            params![ts_base],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO messages(id, conv_id, sender_id, sender_name, is_me, ts, type, kind, content)
             VALUES ('douyin:alice#2', 'douyin:alice', 'me', '我', 1, ?1, 0, 'text', '好呀，微信号：demo_wx99，链接 https://example.com/cake')",
            params![ts_base + 120],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO messages(id, conv_id, sender_id, sender_name, is_me, ts, type, kind, content)
             VALUES ('douyin:bob#1', 'douyin:bob', 'u_b', '陈越', 0, ?1, 0, 'text', '我答应周末带你去爬北高峰，绝密暗语 SECRET_BOB_999')",
            params![ts_base + 300],
        )
        .unwrap();

        // 建块与 FTS5 索引（不写 chunk_vectors 即可纯 FTS5 检索）
        let chunks = build_chunks(&conn, &crate::config::ChunkConfig::default(), false).unwrap();
        {
            let mut stmt = conn
                .prepare(
                    "INSERT INTO chunks(id, conv_id, contact, is_group, start_ts, end_ts, msg_count, text) \
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                )
                .unwrap();
            for ch in &chunks {
                stmt.execute(params![
                    ch.id,
                    ch.conv_id,
                    ch.contact,
                    i32::from(ch.is_group),
                    ch.start_ts,
                    ch.end_ts,
                    ch.msg_count,
                    ch.text
                ])
                .unwrap();
            }
        }
        let kw_items: Vec<(String, String)> = chunks
            .iter()
            .map(|c| (c.id.clone(), c.text.clone()))
            .collect();
        KeywordStore::new(&conn).upsert(&kw_items).unwrap();

        // 提取承诺清单
        memories::extract_memory_items_rule_based(&conn, false).unwrap();

        // 写入全员画像、旧版 my_profile.md 与全员 stats_card 缓存，以及仅针对 alice 的专属画像
        fs::write(
            paths.profile(),
            "# 全员旧版心象\n\n包含白名单外联系人陈越 SECRET_GLOBAL_FILE\n",
        )
        .unwrap();
        db::set_meta(&conn, "stats_card", "全员统计缓存含陈越 SECRET_STATS_CARD").unwrap();

        let all_scope = ProfileScope::all(None);
        scopes::upsert_profile_record(
            &conn,
            &all_scope,
            "全员心象",
            "全员画像含陈越 SECRET_GLOBAL_DB",
            "",
        )
        .unwrap();

        let alice_scope = ProfileScope::from_input(Some(&["douyin:alice".to_string()]), None);
        scopes::upsert_profile_record(
            &conn,
            &alice_scope,
            "我和林夏",
            "和林夏常聊甜品，联系 13800138000",
            "她喜欢桂花糕，邮箱 note@example.com",
        )
        .unwrap();
    }

    #[test]
    fn mcp_empty_whitelist_returns_zero_data_for_all_tools() {
        let dir = tempdir().unwrap();
        let paths = Paths::from_data_dir(dir.path());
        seed_fixture(&paths);

        let mut cfg = AppConfig::default();
        cfg.privacy.masking = false; // 即使关闭配置脱敏，MCP 仍必须强制脱敏与白名单拦截
        let server = McpServer::new(paths, cfg, McpWhitelistSpec::default())
            .with_embedder(Arc::new(DummyEmbedder));

        for (tool, args) in [
            ("search_memories", json!({ "query": "桂花糕" })),
            ("get_scoped_stats", json!({})),
            ("get_profile", json!({})),
            ("list_promises", json!({})),
        ] {
            let resp = server
                .handle_request(&json!({
                    "jsonrpc": "2.0",
                    "id": 1,
                    "method": "tools/call",
                    "params": { "name": tool, "arguments": args }
                }))
                .unwrap();
            let result = resp.get("result").unwrap();
            assert_eq!(result.get("isError").and_then(Value::as_bool), Some(true));
            let s = serde_json::to_string(&resp).unwrap();
            assert!(!s.contains("桂花糕"));
            assert!(!s.contains("SECRET_BOB_999"));
            assert!(!s.contains("SECRET_GLOBAL_DB"));
            assert!(!s.contains("SECRET_GLOBAL_FILE"));
            assert!(!s.contains("13800138000"));
        }
    }

    #[test]
    fn mcp_whitelist_mandatory_masking_and_no_global_cache_bypass() {
        let dir = tempdir().unwrap();
        let paths = Paths::from_data_dir(dir.path());
        seed_fixture(&paths);

        let mut cfg = AppConfig::default();
        cfg.privacy.masking = false; // 故意关闭配置中的脱敏，验证 MCP 强制脱敏不可关闭
        let spec = McpWhitelistSpec {
            conv_ids: vec!["douyin:alice".to_string()],
            ..Default::default()
        };
        let server = McpServer::new(paths.clone(), cfg, spec).with_embedder(Arc::new(DummyEmbedder));

        // 1. stdio 协议握手与 tools/list
        let input = concat!(
            r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}"#,
            "\n",
            r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
            "\n",
            r#"{"jsonrpc":"2.0","id":2,"method":"tools/list","params":{}}"#,
            "\n"
        );
        let mut out_buf = Vec::new();
        server
            .serve_io(Cursor::new(input.as_bytes()), &mut out_buf)
            .unwrap();
        let lines: Vec<Value> = String::from_utf8(out_buf)
            .unwrap()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        assert_eq!(lines.len(), 2); // notification 无响应
        assert_eq!(
            lines[0]["result"]["protocolVersion"].as_str(),
            Some(MCP_PROTOCOL_VERSION)
        );
        let tools = lines[1]["result"]["tools"].as_array().unwrap();
        assert_eq!(tools.len(), 4);

        // 2. search_memories：只命中白名单 alice，且手机号/邮箱/链接/微信号全脱敏
        let search_resp = server
            .handle_request(&json!({
                "jsonrpc": "2.0",
                "id": 3,
                "method": "tools/call",
                "params": { "name": "search_memories", "arguments": { "query": "桂花糕" } }
            }))
            .unwrap();
        let s_str = serde_json::to_string(&search_resp).unwrap();
        assert_eq!(search_resp["result"]["isError"].as_bool(), Some(false));
        assert!(s_str.contains("桂花糕"));
        assert!(s_str.contains("[手机号"));
        assert!(s_str.contains("[邮箱"));
        assert!(!s_str.contains("13800138000"));
        assert!(!s_str.contains("alice@example.com"));
        assert!(!s_str.contains("demo_wx99"));
        assert!(!s_str.contains("https://example.com/cake"));
        assert!(!s_str.contains("SECRET_BOB_999"));

        // 3. 越权请求白名单外 bob，必须直接拒绝
        let denied = server
            .handle_request(&json!({
                "jsonrpc": "2.0",
                "id": 4,
                "method": "tools/call",
                "params": {
                    "name": "search_memories",
                    "arguments": { "query": "北高峰", "conv_ids": ["douyin:bob"] }
                }
            }))
            .unwrap();
        assert_eq!(denied["result"]["isError"].as_bool(), Some(true));
        assert!(!serde_json::to_string(&denied).unwrap().contains("SECRET_BOB_999"));

        // 4. get_scoped_stats：仅统计 alice（2 条消息），绝不读取全员 stats_card 缓存
        let stats_resp = server
            .handle_request(&json!({
                "jsonrpc": "2.0",
                "id": 5,
                "method": "tools/call",
                "params": { "name": "get_scoped_stats", "arguments": {} }
            }))
            .unwrap();
        let sc = &stats_resp["result"]["structuredContent"];
        assert_eq!(sc["totals"]["messages"].as_i64(), Some(2));
        assert_eq!(sc["totals"]["contacts"].as_i64(), Some(1));
        assert!(!serde_json::to_string(&stats_resp).unwrap().contains("陈越"));
        assert!(!serde_json::to_string(&stats_resp).unwrap().contains("SECRET_STATS_CARD"));

        // 5. get_profile：返回脱敏后的 alice 专属画像，请求未生成的 2024 年份时不回退到全员画像
        let prof_resp = server
            .handle_request(&json!({
                "jsonrpc": "2.0",
                "id": 6,
                "method": "tools/call",
                "params": { "name": "get_profile", "arguments": {} }
            }))
            .unwrap();
        let p_str = serde_json::to_string(&prof_resp).unwrap();
        assert_eq!(prof_resp["result"]["structuredContent"]["exists"].as_bool(), Some(true));
        assert!(!p_str.contains("13800138000"));
        assert!(!p_str.contains("note@example.com"));
        assert!(!p_str.contains("SECRET_GLOBAL_DB"));
        assert!(!p_str.contains("SECRET_GLOBAL_FILE"));

        let missing_year_prof = server
            .handle_request(&json!({
                "jsonrpc": "2.0",
                "id": 7,
                "method": "tools/call",
                "params": { "name": "get_profile", "arguments": { "year": 2024 } }
            }))
            .unwrap();
        let mp_str = serde_json::to_string(&missing_year_prof).unwrap();
        assert_eq!(
            missing_year_prof["result"]["structuredContent"]["exists"].as_bool(),
            Some(false)
        );
        assert!(!mp_str.contains("SECRET_GLOBAL_DB"));
        assert!(!mp_str.contains("SECRET_GLOBAL_FILE"));

        // 6. list_promises：仅返回 alice 的承诺，脱敏手机号/邮箱，不含 bob 的北高峰承诺
        let prom_resp = server
            .handle_request(&json!({
                "jsonrpc": "2.0",
                "id": 8,
                "method": "tools/call",
                "params": { "name": "list_promises", "arguments": {} }
            }))
            .unwrap();
        let pr_str = serde_json::to_string(&prom_resp).unwrap();
        assert_eq!(prom_resp["result"]["structuredContent"]["total"].as_u64(), Some(1));
        assert!(pr_str.contains("桂花糕"));
        assert!(!pr_str.contains("13800138000"));
        assert!(!pr_str.contains("alice@example.com"));
        assert!(!pr_str.contains("北高峰"));

        // 7. 验证 MCP 严格只读：未向 mask_map 写入任何行
        let conn = db::open_readonly(&paths).unwrap().unwrap();
        let mask_rows: i64 = conn
            .query_row("SELECT COUNT(*) FROM mask_map", [], |r| r.get(0))
            .unwrap();
        assert_eq!(mask_rows, 0);

        // 8. 应用锁锁定时，MCP 立即拒绝全部只读请求；解锁后恢复
        crate::security::set_app_lock_password(&paths, None, "lock-pass-123").unwrap();
        crate::security::write_lock_state(&paths, true).unwrap();
        let blocked = server
            .handle_request(&json!({
                "jsonrpc": "2.0",
                "id": 9,
                "method": "tools/call",
                "params": { "name": "list_promises", "arguments": {} }
            }))
            .unwrap();
        assert_eq!(blocked["result"]["isError"].as_bool(), Some(true));
        assert_eq!(
            blocked["result"]["structuredContent"]["locked"].as_bool(),
            Some(true)
        );

        crate::security::write_lock_state(&paths, false).unwrap();
        let resumed = server
            .handle_request(&json!({
                "jsonrpc": "2.0",
                "id": 10,
                "method": "tools/call",
                "params": { "name": "list_promises", "arguments": {} }
            }))
            .unwrap();
        assert_eq!(resumed["result"]["isError"].as_bool(), Some(false));
    }
}
