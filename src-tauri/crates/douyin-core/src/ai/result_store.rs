//! Agent 大工具结果内存缓存与分段读取（ResultStore + read_result）。
//!
//! 当本地 Agent 工具返回的文本超过单次工具结果字符预算（默认按模型窗口 20% 限幅在 2,000–12,000 字符）时，
//! 将完整结果存入本次问答专属的 `ResultStore`（上限 32 条、总计 ≤ 16 MiB），返回截断预览与元信息提示；
//! 模型可通过本地零副作用只读工具 `read_result(result_id, offset, limit, query)` 分段读取或按关键词检索。

use std::collections::VecDeque;

pub const DEFAULT_MAX_ENTRIES: usize = 32;
pub const DEFAULT_MAX_TOTAL_BYTES: usize = 16 * 1024 * 1024; // 16 MiB
pub const MIN_RESULT_BUDGET_CHARS: usize = 2_000;
pub const MAX_RESULT_BUDGET_CHARS: usize = 12_000;
pub const DEFAULT_WINDOW_CHARS: usize = 32_000;

/// 按模型上下文窗口大小（字符数）动态计算单次工具结果预算：20% 限幅在 [2,000, 12,000] 字符。
pub fn compute_result_budget(window_chars: usize) -> usize {
    (window_chars / 5).clamp(MIN_RESULT_BUDGET_CHARS, MAX_RESULT_BUDGET_CHARS)
}

#[derive(Debug, Clone)]
struct StoredEntry {
    id: String,
    tool_name: String,
    content: String,
    char_len: usize,
    byte_len: usize,
}

#[derive(Debug, Clone)]
pub struct ResultStore {
    entries: VecDeque<StoredEntry>,
    next_id: usize,
    total_bytes: usize,
    max_entries: usize,
    max_total_bytes: usize,
    default_budget: usize,
}

impl Default for ResultStore {
    fn default() -> Self {
        Self::new(compute_result_budget(DEFAULT_WINDOW_CHARS))
    }
}

impl ResultStore {
    pub fn new(default_budget: usize) -> Self {
        Self::with_limits(
            default_budget.clamp(MIN_RESULT_BUDGET_CHARS, MAX_RESULT_BUDGET_CHARS),
            DEFAULT_MAX_ENTRIES,
            DEFAULT_MAX_TOTAL_BYTES,
        )
    }

    pub fn with_limits(default_budget: usize, max_entries: usize, max_total_bytes: usize) -> Self {
        Self {
            entries: VecDeque::new(),
            next_id: 1,
            total_bytes: 0,
            max_entries: max_entries.max(1),
            max_total_bytes: max_total_bytes.max(1024),
            default_budget: default_budget.max(128),
        }
    }

    pub fn budget(&self) -> usize {
        self.default_budget
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn total_bytes(&self) -> usize {
        self.total_bytes
    }

    /// 若 `raw` 字符数不超过预算则原样返回；否则缓存完整文本并返回截断预览 + `read_result` 引导。
    pub fn store_or_passthrough(&mut self, tool_name: &str, raw: String) -> String {
        self.store_or_passthrough_with_budget(tool_name, raw, self.default_budget)
    }

    pub fn store_or_passthrough_with_budget(
        &mut self,
        tool_name: &str,
        raw: String,
        budget: usize,
    ) -> String {
        let budget = budget.max(128);
        let char_len = raw.chars().count();
        if char_len <= budget {
            return raw;
        }

        let id = self.put(tool_name, raw);
        let stored = self.get_entry(&id).expect("刚写入的条目应存在");
        let preview_budget = budget.saturating_sub(180).max(64);
        let preview = slice_chars(&stored.content, 0, preview_budget);
        let next_offset = preview.chars().count();
        let suggest_limit = budget.min(4_000);
        format!(
            "{}\n\n[结果已截断：完整结果共 {} 字符，已缓存为 result_id=\"{}\"。可调用 read_result(result_id=\"{}\", offset={}, limit={}) 继续分段读取，或传入 query=\"关键词\" 在完整结果中检索]",
            preview, stored.char_len, id, id, next_offset, suggest_limit
        )
    }

    /// 直接写入完整结果，分配短 ID `r1 / r2 ...`，超限时淘汰最旧条目。
    pub fn put(&mut self, tool_name: &str, mut content: String) -> String {
        if content.len() > self.max_total_bytes {
            content = truncate_bytes_utf8(&content, self.max_total_bytes);
        }
        let byte_len = content.len();
        let char_len = content.chars().count();

        while !self.entries.is_empty()
            && (self.entries.len() >= self.max_entries
                || self.total_bytes.saturating_add(byte_len) > self.max_total_bytes)
        {
            if let Some(evicted) = self.entries.pop_front() {
                self.total_bytes = self.total_bytes.saturating_sub(evicted.byte_len);
            }
        }

        let id = format!("r{}", self.next_id);
        self.next_id += 1;
        self.total_bytes = self.total_bytes.saturating_add(byte_len);
        self.entries.push_back(StoredEntry {
            id: id.clone(),
            tool_name: tool_name.to_string(),
            content,
            char_len,
            byte_len,
        });
        id
    }

    fn get_entry(&self, result_id: &str) -> Option<&StoredEntry> {
        self.entries.iter().find(|e| e.id == result_id)
    }

    /// 供 `read_result` 本地只读工具调用：支持按字符偏移分页或按关键词检索。
    pub fn read(
        &self,
        result_id: &str,
        offset: usize,
        limit: Option<usize>,
        query: Option<&str>,
    ) -> String {
        let rid = result_id.trim();
        let Some(entry) = self.get_entry(rid) else {
            let available: Vec<&str> = self.entries.iter().map(|e| e.id.as_str()).collect();
            return if available.is_empty() {
                format!("未找到缓存结果「{}」，当前没有已缓存的大型工具结果。", rid)
            } else {
                format!(
                    "未找到缓存结果「{}」。当前可用 result_id：{}",
                    rid,
                    available.join("、")
                )
            };
        };

        let eff_limit = limit.unwrap_or(self.default_budget).clamp(128, self.default_budget);

        if let Some(q) = query.map(str::trim).filter(|s| !s.is_empty()) {
            return self.search_in_entry(entry, q, offset, eff_limit);
        }

        if offset >= entry.char_len {
            return format!(
                "[result_id={} | 来源={} | 已到达末尾（共 {} 字符）]",
                entry.id, entry.tool_name, entry.char_len
            );
        }

        let slice = slice_chars(&entry.content, offset, eff_limit);
        let slice_len = slice.chars().count();
        let end = offset + slice_len;
        let remain = entry.char_len.saturating_sub(end);
        let tail_hint = if remain > 0 {
            format!("剩余 {} 字符，下一段 offset={}", remain, end)
        } else {
            "已读完".to_string()
        };
        format!(
            "[result_id={} | 来源={} | 字符 {}..{} / {} | {}]\n{}",
            entry.id, entry.tool_name, offset, end, entry.char_len, tail_hint, slice
        )
    }

    fn search_in_entry(
        &self,
        entry: &StoredEntry,
        query: &str,
        start_match: usize,
        char_limit: usize,
    ) -> String {
        let q_lower = query.to_lowercase();
        let mut matched_lines: Vec<(usize, &str)> = Vec::new();
        for (line_no, line) in entry.content.lines().enumerate() {
            if line.to_lowercase().contains(&q_lower) {
                matched_lines.push((line_no + 1, line));
            }
        }
        if matched_lines.is_empty() {
            return format!(
                "[result_id={} | 来源={} | 未在完整结果中找到关键词「{}」]",
                entry.id, entry.tool_name, query
            );
        }

        let total_hits = matched_lines.len();
        let mut out = Vec::new();
        let mut used_chars = 0usize;
        let mut shown = 0usize;
        for &(line_no, line) in matched_lines.iter().skip(start_match) {
            let formatted = format!("L{}: {}", line_no, line);
            let f_len = formatted.chars().count() + 1;
            if !out.is_empty() && used_chars + f_len > char_limit {
                break;
            }
            if out.is_empty() && f_len > char_limit {
                out.push(format!("{}…", slice_chars(&formatted, 0, char_limit.saturating_sub(1))));
                shown += 1;
                break;
            }
            used_chars += f_len;
            shown += 1;
            out.push(formatted);
        }

        let end_idx = start_match + shown;
        let more_note = if end_idx < total_hits {
            format!("展示第 {}..{} / {} 条命中（可传 offset={} 继续）", start_match + 1, end_idx, total_hits, end_idx)
        } else {
            format!("共 {} 条命中（已全部展示）", total_hits)
        };
        format!(
            "[result_id={} | 来源={} | 关键词「{}」 | {}]\n{}",
            entry.id,
            entry.tool_name,
            query,
            more_note,
            out.join("\n")
        )
    }
}

fn slice_chars(s: &str, start_char: usize, max_chars: usize) -> String {
    s.chars().skip(start_char).take(max_chars).collect()
}

fn truncate_bytes_utf8(s: &str, max_bytes: usize) -> String {
    if s.len() <= max_bytes {
        return s.to_string();
    }
    let mut end = max_bytes;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    s[..end].to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn budget_clamps_to_2000_12000_range() {
        assert_eq!(compute_result_budget(1_000), 2_000);
        assert_eq!(compute_result_budget(20_000), 4_000);
        assert_eq!(compute_result_budget(128_000), 12_000);
    }

    #[test]
    fn large_result_is_stored_and_paginated_or_queried() {
        let mut store = ResultStore::with_limits(300, 4, 16 * 1024);
        let short = store.store_or_passthrough("search_memories", "短结果".to_string());
        assert_eq!(short, "短结果");
        assert!(store.is_empty());

        let long_lines: Vec<String> = (1..=40)
            .map(|i| {
                if i == 25 {
                    format!("第{:02}行：周末约好去湖边吃火锅和看日落", i)
                } else {
                    format!("第{:02}行：这是一段用于测试分段读取的普通模拟聊天记录内容", i)
                }
            })
            .collect();
        let raw = long_lines.join("\n");
        let truncated = store.store_or_passthrough("search_memories", raw.clone());
        assert!(truncated.contains("result_id=\"r1\""));
        assert!(truncated.contains("read_result"));
        assert_eq!(store.len(), 1);

        // 分段读取
        let page2 = store.read("r1", 120, Some(200), None);
        assert!(page2.contains("字符 120..320"));
        assert!(page2.contains("第"));

        // 关键词检索
        let hit = store.read("r1", 0, Some(300), Some("火锅"));
        assert!(hit.contains("L25:"));
        assert!(hit.contains("湖边吃火锅"));

        // 缺失 ID 友好提示
        let missing = store.read("r99", 0, Some(200), None);
        assert!(missing.contains("r1"));
    }

    #[test]
    fn store_enforces_entry_and_byte_limits() {
        let mut store = ResultStore::with_limits(200, 2, 1024);
        let id1 = store.put("t1", "a".repeat(400));
        let id2 = store.put("t2", "b".repeat(400));
        assert_eq!(id1, "r1");
        assert_eq!(id2, "r2");
        assert_eq!(store.len(), 2);

        // 写入第 3 条触发条目与字节淘汰
        let id3 = store.put("t3", "c".repeat(400));
        assert_eq!(id3, "r3");
        assert_eq!(store.len(), 2);
        assert!(store.total_bytes() <= 1024);
        assert!(store.read("r1", 0, None, None).contains("未找到"));
        assert!(store.read("r3", 0, None, None).contains("cccc"));
    }
}
