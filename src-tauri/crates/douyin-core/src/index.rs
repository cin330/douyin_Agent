//! 向量库（扁平连续 `Vec<f32>` + 自动向量化点积 + 版本缓存）与 FTS5 关键词库。
//!
//! 完全兼容原 `app.db` 的 `chunk_vectors`（little-endian float32 BLOB）与 `chunks_fts` 表结构。

use crate::db::{get_meta, set_meta};
use crate::error::{CoreError, Result};
use crate::textutil::{fts_query, tokenize};
use rusqlite::{params, Connection, OptionalExtension};
use std::cmp::Ordering;
use std::collections::{BinaryHeap, HashMap, HashSet};
use std::sync::{Arc, Mutex, OnceLock};

const VERSION_KEY: &str = "vectors_version";

#[derive(Debug, Clone)]
pub struct VectorCache {
    pub version: String,
    pub dim: usize,
    pub ids: Vec<String>,
    /// 连续存储 N * dim 个已 L2 归一化的 f32，提升 CPU Cache 局部性与自动 SIMD 矢量化
    pub data: Vec<f32>,
}

#[derive(Clone, Copy)]
struct ScoredIdx {
    score: f32,
    idx: usize,
}

impl PartialEq for ScoredIdx {
    fn eq(&self, other: &Self) -> bool {
        self.score.to_bits() == other.score.to_bits() && self.idx == other.idx
    }
}
impl Eq for ScoredIdx {}

// 最小堆：堆顶是当前 Top-K 里分最低的元素，便于 O(N log k) 维护
impl PartialOrd for ScoredIdx {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}
impl Ord for ScoredIdx {
    fn cmp(&self, other: &Self) -> Ordering {
        other
            .score
            .total_cmp(&self.score)
            .then_with(|| other.idx.cmp(&self.idx))
    }
}

#[inline]
pub fn dot_product(a: &[f32], b: &[f32]) -> f32 {
    let mut sum0 = 0.0f32;
    let mut sum1 = 0.0f32;
    let mut sum2 = 0.0f32;
    let mut sum3 = 0.0f32;
    let chunks_a = a.chunks_exact(4);
    let chunks_b = b.chunks_exact(4);
    let rem_a = chunks_a.remainder();
    let rem_b = chunks_b.remainder();
    for (ca, cb) in chunks_a.zip(chunks_b) {
        sum0 += ca[0] * cb[0];
        sum1 += ca[1] * cb[1];
        sum2 += ca[2] * cb[2];
        sum3 += ca[3] * cb[3];
    }
    let mut sum = (sum0 + sum1) + (sum2 + sum3);
    for (x, y) in rem_a.iter().zip(rem_b.iter()) {
        sum += x * y;
    }
    sum
}

pub fn l2_normalize(v: &[f32]) -> Vec<f32> {
    let norm = v.iter().map(|x| x * x).sum::<f32>().sqrt();
    if norm > 0.0 {
        v.iter().map(|x| x / norm).collect()
    } else {
        v.to_vec()
    }
}

impl VectorCache {
    pub fn search(
        &self,
        query: &[f32],
        k: usize,
        allowed: Option<&HashSet<String>>,
    ) -> Vec<(String, f32)> {
        if self.ids.is_empty() || k == 0 || self.dim == 0 || query.len() != self.dim {
            return Vec::new();
        }
        let q = l2_normalize(query);
        let mut heap: BinaryHeap<ScoredIdx> = BinaryHeap::with_capacity(k + 1);
        for (idx, chunk_vec) in self.data.chunks_exact(self.dim).enumerate() {
            if let Some(allow) = allowed {
                if !allow.contains(&self.ids[idx]) {
                    continue;
                }
            }
            let score = dot_product(chunk_vec, &q);
            if !score.is_finite() {
                continue;
            }
            if heap.len() < k {
                heap.push(ScoredIdx { score, idx });
            } else if let Some(min_top) = heap.peek() {
                if score > min_top.score {
                    heap.pop();
                    heap.push(ScoredIdx { score, idx });
                }
            }
        }
        let mut res: Vec<ScoredIdx> = heap.into_vec();
        res.sort_by(|a, b| b.score.total_cmp(&a.score).then_with(|| a.idx.cmp(&b.idx)));
        res.into_iter()
            .map(|s| (self.ids[s.idx].clone(), s.score))
            .collect()
    }
}

fn global_cache() -> &'static Mutex<HashMap<String, Arc<VectorCache>>> {
    static CACHE: OnceLock<Mutex<HashMap<String, Arc<VectorCache>>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn db_key(conn: &Connection) -> String {
    let file: Option<String> = conn
        .query_row("PRAGMA database_list", [], |r| r.get(2))
        .ok();
    match file {
        Some(f) if !f.is_empty() => f,
        _ => format!("memory:{:p}", conn),
    }
}

fn vec_to_bytes(v: &[f32]) -> Vec<u8> {
    let mut out = Vec::with_capacity(v.len() * 4);
    for &x in v {
        out.extend_from_slice(&x.to_le_bytes());
    }
    out
}

fn bytes_to_f32s(blob: &[u8], out: &mut Vec<f32>) {
    for chunk in blob.chunks_exact(4) {
        out.push(f32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]));
    }
}

pub struct VectorStore<'a> {
    conn: &'a Connection,
}

impl<'a> VectorStore<'a> {
    pub fn new(conn: &'a Connection) -> Self {
        Self { conn }
    }

    fn bump_version(&self) -> Result<()> {
        let cur: i64 = get_meta(self.conn, VERSION_KEY)?
            .and_then(|s| s.parse().ok())
            .unwrap_or(0);
        set_meta(self.conn, VERSION_KEY, &(cur + 1).to_string())
    }

    pub fn dim(&self) -> Result<Option<usize>> {
        let blob: Option<Vec<u8>> = self
            .conn
            .query_row("SELECT vec FROM chunk_vectors LIMIT 1", [], |r| r.get(0))
            .optional()?;
        Ok(blob.map(|b| b.len() / 4))
    }

    pub fn count(&self) -> Result<usize> {
        let n: i64 = self
            .conn
            .query_row("SELECT COUNT(*) FROM chunk_vectors", [], |r| r.get(0))?;
        Ok(n as usize)
    }

    pub fn existing_ids(&self) -> Result<HashSet<String>> {
        let mut stmt = self.conn.prepare("SELECT chunk_id FROM chunk_vectors")?;
        let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
        let mut out = HashSet::new();
        for r in rows {
            out.insert(r?);
        }
        Ok(out)
    }

    pub fn upsert(&self, ids: &[String], vectors: &[Vec<f32>]) -> Result<()> {
        if ids.is_empty() {
            return Ok(());
        }
        if ids.len() != vectors.len() {
            return Err(CoreError::Embedding("向量条数与块 ID 数量不一致".to_string()));
        }
        let new_dim = vectors[0].len();
        if let Some(cur) = self.dim()? {
            if cur != new_dim {
                return Err(CoreError::Embedding(format!(
                    "向量维度不一致（库里 {}，新的 {}），换了 Embedding 模型后请重建知识库",
                    cur, new_dim
                )));
            }
        }
        self.conn.execute_batch("SAVEPOINT sp_vec_upsert")?;
        let res: Result<()> = (|| {
            let mut stmt = self
                .conn
                .prepare("INSERT OR REPLACE INTO chunk_vectors(chunk_id, vec) VALUES (?1, ?2)")?;
            for (id, vec) in ids.iter().zip(vectors.iter()) {
                let norm = l2_normalize(vec);
                let bytes = vec_to_bytes(&norm);
                stmt.execute(params![id, bytes])?;
            }
            self.bump_version()?;
            Ok(())
        })();
        match res {
            Ok(()) => {
                self.conn.execute_batch("RELEASE SAVEPOINT sp_vec_upsert")?;
                Ok(())
            }
            Err(e) => {
                let _ = self
                    .conn
                    .execute_batch("ROLLBACK TO SAVEPOINT sp_vec_upsert; RELEASE SAVEPOINT sp_vec_upsert");
                Err(e)
            }
        }
    }

    pub fn delete(&self, ids: &[String]) -> Result<()> {
        if ids.is_empty() {
            return Ok(());
        }
        let mut stmt = self
            .conn
            .prepare("DELETE FROM chunk_vectors WHERE chunk_id = ?1")?;
        for id in ids {
            stmt.execute(params![id])?;
        }
        self.bump_version()?;
        Ok(())
    }

    pub fn clear(&self) -> Result<()> {
        self.conn.execute("DELETE FROM chunk_vectors", [])?;
        self.bump_version()?;
        Ok(())
    }

    pub fn load_cache(&self) -> Result<Arc<VectorCache>> {
        let key = db_key(self.conn);
        let version = get_meta(self.conn, VERSION_KEY)?.unwrap_or_else(|| "0".to_string());
        if let Ok(map) = global_cache().lock() {
            if let Some(hit) = map.get(&key) {
                if hit.version == version {
                    return Ok(Arc::clone(hit));
                }
            }
        }

        let mut stmt = self
            .conn
            .prepare("SELECT chunk_id, vec FROM chunk_vectors")?;
        let mut rows = stmt.query([])?;
        let mut ids = Vec::new();
        let mut data = Vec::new();
        let mut dim = 0usize;
        while let Some(row) = rows.next()? {
            let cid: String = row.get(0)?;
            let blob: Vec<u8> = row.get(1)?;
            let row_dim = blob.len() / 4;
            if dim == 0 {
                dim = row_dim;
            }
            if row_dim == dim && dim > 0 {
                ids.push(cid);
                bytes_to_f32s(&blob, &mut data);
            }
        }
        let cache = Arc::new(VectorCache {
            version,
            dim,
            ids,
            data,
        });
        if let Ok(mut map) = global_cache().lock() {
            map.insert(key, Arc::clone(&cache));
        }
        Ok(cache)
    }

    pub fn preload(&self) -> Result<usize> {
        Ok(self.load_cache()?.ids.len())
    }

    pub fn search(
        &self,
        query_vec: &[f32],
        k: usize,
        allowed: Option<&HashSet<String>>,
    ) -> Result<Vec<(String, f32)>> {
        let cache = self.load_cache()?;
        Ok(cache.search(query_vec, k, allowed))
    }
}

pub struct KeywordStore<'a> {
    conn: &'a Connection,
}

impl<'a> KeywordStore<'a> {
    pub fn new(conn: &'a Connection) -> Self {
        Self { conn }
    }

    pub fn upsert(&self, items: &[(String, String)]) -> Result<()> {
        if items.is_empty() {
            return Ok(());
        }
        let ids: Vec<String> = items.iter().map(|(cid, _)| cid.clone()).collect();
        self.delete(&ids)?;
        let mut stmt = self
            .conn
            .prepare("INSERT INTO chunks_fts(chunk_id, tokens) VALUES (?1, ?2)")?;
        for (cid, text) in items {
            let toks = tokenize(text).join(" ");
            stmt.execute(params![cid, toks])?;
        }
        Ok(())
    }

    pub fn delete(&self, ids: &[String]) -> Result<()> {
        if ids.is_empty() {
            return Ok(());
        }
        let mut stmt = self
            .conn
            .prepare("DELETE FROM chunks_fts WHERE chunk_id = ?1")?;
        for id in ids {
            stmt.execute(params![id])?;
        }
        Ok(())
    }

    pub fn clear(&self) -> Result<()> {
        self.conn.execute("DELETE FROM chunks_fts", [])?;
        Ok(())
    }

    pub fn existing_ids(&self) -> Result<HashSet<String>> {
        let mut stmt = self.conn.prepare("SELECT chunk_id FROM chunks_fts")?;
        let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
        let mut out = HashSet::new();
        for r in rows {
            out.insert(r?);
        }
        Ok(out)
    }

    pub fn search(
        &self,
        query: &str,
        k: usize,
        allowed: Option<&HashSet<String>>,
    ) -> Result<Vec<(String, f32)>> {
        let match_expr = fts_query(query);
        if match_expr.is_empty() || k == 0 {
            return Ok(Vec::new());
        }
        let limit = if allowed.is_none() { k } else { k * 20 } as i64;
        let mut stmt = self.conn.prepare(
            "SELECT chunk_id, bm25(chunks_fts) AS score FROM chunks_fts \
             WHERE chunks_fts MATCH ?1 ORDER BY score LIMIT ?2",
        )?;
        let rows = stmt.query_map(params![match_expr, limit], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, f64>(1)?))
        })?;
        let mut hits = Vec::new();
        for row in rows {
            let (cid, bm25) = row?;
            if allowed.is_none_or(|a| a.contains(&cid)) {
                hits.push((cid, (-bm25) as f32));
                if hits.len() >= k {
                    break;
                }
            }
        }
        Ok(hits)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db;

    #[test]
    fn vector_and_keyword_stores_roundtrip_and_invalidate() {
        let conn = db::connect_in_memory().unwrap();
        let vs = VectorStore::new(&conn);
        let ks = KeywordStore::new(&conn);

        vs.upsert(
            &["c1".into(), "c2".into()],
            &[vec![1.0, 0.0, 0.0], vec![0.0, 1.0, 0.0]],
        )
        .unwrap();
        assert_eq!(vs.count().unwrap(), 2);
        let hits = vs.search(&[0.9, 0.1, 0.0], 2, None).unwrap();
        assert_eq!(hits[0].0, "c1");

        // 更新后版本号递增，缓存应自动失效
        vs.upsert(&["c3".into()], &[vec![0.99, 0.01, 0.0]]).unwrap();
        let hits2 = vs.search(&[1.0, 0.0, 0.0], 3, None).unwrap();
        assert_eq!(hits2.len(), 3);

        ks.upsert(&[
            ("c1".into(), "周末去香山爬山看红叶".into()),
            ("c2".into(), "明天考试复习线性代数".into()),
        ])
        .unwrap();
        let khits = ks.search("香山爬山", 5, None).unwrap();
        assert_eq!(khits[0].0, "c1");
    }
}
