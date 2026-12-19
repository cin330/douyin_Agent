//! 持久化正则脱敏器与流式还原器（与原 `core/masking.py` 逐规则、逐占位符一致）。
//!
//! 规则顺序：url → email → idcard → phone → bankcard（Luhn 校验）→ wechat。
//! 同一个原值在整库中始终映射到同一个占位符（持久化到 `mask_map` 表）。

use crate::error::Result;
use regex::Regex;
use rusqlite::{params, Connection};
use std::collections::HashMap;
use std::sync::OnceLock;

struct MaskPatterns {
    url: Regex,
    email: Regex,
    idcard: Regex,
    phone: Regex,
    bankcard: Regex,
    wechat: Regex,
    placeholder: Regex,
}

fn patterns() -> &'static MaskPatterns {
    static PAT: OnceLock<MaskPatterns> = OnceLock::new();
    PAT.get_or_init(|| MaskPatterns {
        url: Regex::new(r"https?://[^\s，。！？、）)\]】]+").unwrap(),
        email: Regex::new(r"[A-Za-z0-9._%+-]+@[A-Za-z0-9-]+(?:\.[A-Za-z0-9-]+)*\.[A-Za-z]{2,}")
            .unwrap(),
        idcard: Regex::new(
            r"[1-9]\d{5}(?:19|20)\d{2}(?:0[1-9]|1[0-2])(?:0[1-9]|[12]\d|3[01])\d{3}[\dXx]",
        )
        .unwrap(),
        phone: Regex::new(r"(?:\+?86[- ]?)?1[3-9]\d[- ]?\d{4}[- ]?\d{4}").unwrap(),
        bankcard: Regex::new(r"\d{16,19}").unwrap(),
        wechat: Regex::new(
            r"(?:微信|威信|v信|vx|VX|Vx|wx|WX|wechat|WeChat)(?:号)?[\s:：]*([A-Za-z][-_A-Za-z0-9]{5,19})",
        )
        .unwrap(),
        placeholder: Regex::new(r"\[(链接|邮箱|身份证|手机号|银行卡|微信号)(\d+)\]").unwrap(),
    })
}

fn luhn_ok(digits: &str) -> bool {
    let mut total = 0u32;
    for (i, ch) in digits.chars().rev().enumerate() {
        let Some(mut d) = ch.to_digit(10) else {
            return false;
        };
        if i % 2 == 1 {
            d = if d > 4 { d * 2 - 9 } else { d * 2 };
        }
        total += d;
    }
    total % 10 == 0
}

fn prev_char(s: &str, byte_idx: usize) -> Option<char> {
    s[..byte_idx].chars().next_back()
}

fn next_char(s: &str, byte_idx: usize) -> Option<char> {
    s[byte_idx..].chars().next()
}

fn is_ascii_alnum(c: char) -> bool {
    c.is_ascii_alphanumeric()
}

fn is_ascii_digit(c: char) -> bool {
    c.is_ascii_digit()
}

#[derive(Debug, Clone, Default)]
pub struct Masker {
    to_ph: HashMap<String, String>,
    to_orig: HashMap<String, String>,
    counter: HashMap<String, usize>,
    pending: Vec<(String, String, String)>,
}

impl Masker {
    pub fn load(conn: &Connection) -> Result<Self> {
        let mut m = Self::default();
        let ph_re = &patterns().placeholder;
        let mut stmt = conn.prepare("SELECT placeholder, original, kind FROM mask_map")?;
        let rows = stmt.query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
            ))
        })?;
        for row in rows {
            let (ph, orig, kind) = row?;
            m.remember(&ph, &orig);
            if let Some(caps) = ph_re.captures(&ph) {
                if let Some(num) = caps.get(2).and_then(|x| x.as_str().parse::<usize>().ok()) {
                    let entry = m.counter.entry(kind).or_insert(0);
                    if num > *entry {
                        *entry = num;
                    }
                }
            }
        }
        Ok(m)
    }

    fn remember(&mut self, ph: &str, orig: &str) {
        self.to_ph.insert(orig.to_string(), ph.to_string());
        self.to_orig.insert(ph.to_string(), orig.to_string());
    }

    fn placeholder(&mut self, kind: &str, label: &str, original: &str) -> String {
        if let Some(ph) = self.to_ph.get(original) {
            return ph.clone();
        }
        let next = self.counter.entry(kind.to_string()).or_insert(0);
        *next += 1;
        let ph = format!("[{}{}]", label, *next);
        self.remember(&ph, original);
        self.pending
            .push((ph.clone(), original.to_string(), kind.to_string()));
        ph
    }

    fn replace_rule<F>(&mut self, text: &str, re: &Regex, kind: &str, label: &str, check: F) -> String
    where
        F: Fn(&str, usize, usize, &str) -> bool,
    {
        let mut out = String::with_capacity(text.len());
        let mut last = 0;
        for m in re.find_iter(text) {
            if !check(text, m.start(), m.end(), m.as_str()) {
                continue;
            }
            out.push_str(&text[last..m.start()]);
            let ph = self.placeholder(kind, label, m.as_str());
            out.push_str(&ph);
            last = m.end();
        }
        out.push_str(&text[last..]);
        out
    }

    pub fn mask(&mut self, input: &str) -> String {
        let p = patterns();
        // 1. url
        let s = self.replace_rule(input, &p.url, "url", "链接", |_, _, _, _| true);
        // 2. email
        let s = self.replace_rule(&s, &p.email, "email", "邮箱", |_, _, _, _| true);
        // 3. idcard（前后不能紧邻 ASCII 字母数字）
        let s = self.replace_rule(&s, &p.idcard, "idcard", "身份证", |t, st, en, _| {
            !prev_char(t, st).is_some_and(is_ascii_alnum)
                && !next_char(t, en).is_some_and(is_ascii_alnum)
        });
        // 4. phone（前后不能紧邻数字）
        let s = self.replace_rule(&s, &p.phone, "phone", "手机号", |t, st, en, _| {
            !prev_char(t, st).is_some_and(is_ascii_digit)
                && !next_char(t, en).is_some_and(is_ascii_digit)
        });
        // 5. bankcard（前后不能紧邻数字 + Luhn 校验）
        let s = self.replace_rule(&s, &p.bankcard, "bankcard", "银行卡", |t, st, en, v| {
            !prev_char(t, st).is_some_and(is_ascii_digit)
                && !next_char(t, en).is_some_and(is_ascii_digit)
                && luhn_ok(v)
        });
        // 6. wechat（只替换第 1 捕获组）
        let mut out = String::with_capacity(s.len());
        let mut last = 0;
        for caps in p.wechat.captures_iter(&s) {
            let Some(full) = caps.get(0) else { continue };
            let Some(g1) = caps.get(1) else { continue };
            out.push_str(&s[last..g1.start()]);
            let ph = self.placeholder("wechat", "微信号", g1.as_str());
            out.push_str(&ph);
            out.push_str(&s[g1.end()..full.end()]);
            last = full.end();
        }
        out.push_str(&s[last..]);
        out
    }

    pub fn unmask(&self, text: &str) -> String {
        patterns()
            .placeholder
            .replace_all(text, |caps: &regex::Captures| {
                let full = caps.get(0).map(|m| m.as_str()).unwrap_or("");
                self.to_orig
                    .get(full)
                    .cloned()
                    .unwrap_or_else(|| full.to_string())
            })
            .into_owned()
    }

    pub fn save(&mut self, conn: &Connection) -> Result<()> {
        if self.pending.is_empty() {
            return Ok(());
        }
        let pending = std::mem::take(&mut self.pending);
        let mut stmt = conn.prepare(
            "INSERT OR IGNORE INTO mask_map (placeholder, original, kind) VALUES (?1, ?2, ?3)",
        )?;
        for (ph, orig, kind) in pending {
            stmt.execute(params![ph, orig, kind])?;
        }
        Ok(())
    }
}

/// 流式输出还原器：占位符跨分片被切开时暂存未闭合尾部，闭合后再统一还原。
pub struct StreamUnmasker {
    masker: Option<Masker>,
    buf: String,
}

impl StreamUnmasker {
    pub fn new(masker: Option<Masker>) -> Self {
        Self {
            masker,
            buf: String::new(),
        }
    }

    pub fn masker_mut(&mut self) -> Option<&mut Masker> {
        self.masker.as_mut()
    }

    pub fn feed(&mut self, delta: &str) -> String {
        let Some(masker) = &self.masker else {
            return delta.to_string();
        };
        self.buf.push_str(delta);
        if let Some(cut) = self.buf.rfind('[') {
            let tail = &self.buf[cut..];
            if !tail.contains(']') && tail.chars().count() <= 8 {
                let ready = self.buf[..cut].to_string();
                self.buf = tail.to_string();
                return masker.unmask(&ready);
            }
        }
        let ready = std::mem::take(&mut self.buf);
        masker.unmask(&ready)
    }

    pub fn flush(&mut self) -> String {
        let rest = std::mem::take(&mut self.buf);
        match &self.masker {
            Some(m) => m.unmask(&rest),
            None => rest,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db;

    #[test]
    fn mask_unmask_and_stream_split_work() {
        let conn = db::connect_in_memory().unwrap();
        let mut m = Masker::load(&conn).unwrap();
        let raw = "联系我手机 13800138000，邮箱 test@example.com，微信号：demo_wx01，网址 https://example.com/a";
        let masked = m.mask(raw);
        assert!(masked.contains("[手机号1]"));
        assert!(masked.contains("[邮箱1]"));
        assert!(masked.contains("[微信号1]"));
        assert!(masked.contains("[链接1]"));
        assert_eq!(m.unmask(&masked), raw);

        // 持久化并重新加载，确保复用同一个占位符
        m.save(&conn).unwrap();
        let mut m2 = Masker::load(&conn).unwrap();
        assert_eq!(m2.mask("再发一次 13800138000"), "再发一次 [手机号1]");

        // 跨分片流式还原
        let mut su = StreamUnmasker::new(Some(m2));
        let mut restored = String::new();
        for piece in ["请拨打[手", "机号1", "]联系"] {
            restored.push_str(&su.feed(piece));
        }
        restored.push_str(&su.flush());
        assert_eq!(restored, "请拨打13800138000联系");
    }
}
