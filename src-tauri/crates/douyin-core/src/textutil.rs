//! 中文分词工具：FTS5 索引、检索词、高频词统计共用（基于 `jieba-rs`）。

use jieba_rs::Jieba;
use std::collections::HashSet;
use std::sync::{OnceLock, RwLock};

fn stopwords() -> &'static HashSet<&'static str> {
    static SW: OnceLock<HashSet<&'static str>> = OnceLock::new();
    SW.get_or_init(|| {
        "的 了 吗 呢 吧 啊 呀 哦 噢 嗯 哈 哈哈 哈哈哈 嘿 诶 欸 么 嘛 啦 喔 哇 我 你 他 她 它 我们 你们 他们 \
         是 在 有 和 就 都 也 还 又 很 太 好 不 没 没有 这 那 这个 那个 一个 什么 怎么 为什么 然后 但是 所以 \
         因为 如果 可以 可能 知道 觉得 就是 还是 或者 而且 不是 一下 一样 这样 那样 现在 今天 明天 昨天 \
         要 会 能 想 去 来 说 看 给 让 把 被 对 到 从 跟 与 及 等 着 过 个 吗 么 上 下 里 中 图片 视频 语音 表情"
            .split_whitespace()
            .collect()
    })
}

fn jieba() -> &'static RwLock<Jieba> {
    static JB: OnceLock<RwLock<Jieba>> = OnceLock::new();
    JB.get_or_init(|| RwLock::new(Jieba::new()))
}

fn has_word_char(s: &str) -> bool {
    s.chars().any(|c| c.is_alphanumeric() || c == '_')
}

/// 把联系人昵称等加入词典，避免切碎。
pub fn add_words<I, S>(words: I)
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    if let Ok(mut jb) = jieba().write() {
        for w in words {
            let s = w.as_ref();
            if s.chars().count() >= 2 {
                jb.add_word(s, None, None);
            }
        }
    }
}

/// 索引用：搜索引擎模式，切得更细，提升召回率。
pub fn tokenize(text: &str) -> Vec<String> {
    let Ok(jb) = jieba().read() else {
        return Vec::new();
    };
    jb.cut_for_search(text, true)
        .into_iter()
        .filter(|t| has_word_char(t))
        .map(str::to_lowercase)
        .collect()
}

/// 检索 / 高频词统计用：精确模式，去掉停用词与单字。
pub fn keywords(text: &str) -> Vec<String> {
    let Ok(jb) = jieba().read() else {
        return Vec::new();
    };
    let sw = stopwords();
    let mut out = Vec::new();
    for raw in jb.cut(text, true) {
        let t = raw.trim().to_lowercase();
        if t.chars().count() >= 2 && has_word_char(&t) && !sw.contains(t.as_str()) {
            out.push(t);
        }
    }
    out
}

/// 把用户问题转为 SQLite FTS5 `MATCH` 查询表达式。
pub fn fts_query(text: &str) -> String {
    let mut seen = HashSet::new();
    let mut terms = Vec::new();
    for t in keywords(text) {
        if seen.insert(t.clone()) {
            terms.push(format!("\"{}\"", t.replace('"', "\"\"")));
        }
    }
    terms.join(" OR ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokenize_and_fts_query_work() {
        let toks = tokenize("周末一起去香山爬山吗？");
        assert!(toks.iter().any(|t| t == "周末"));
        assert!(toks.iter().any(|t| t == "爬山"));

        let q = fts_query("周末去香山爬山吗");
        assert!(q.contains("\"周末\""));
        assert!(q.contains("\"爬山\""));
        assert!(!q.contains("\"吗\""));
    }
}
