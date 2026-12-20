//! 随手帮回只用本机向量，索引或模型不可用时仍可按活跃度选择。
use crate::{embedder::Embedder, error::Result, index::VectorStore};
use rusqlite::Connection;
use std::collections::HashMap;

pub fn recommend(
    conn: &Connection,
    emb: &dyn Embedder,
    text: &str,
    now: i64,
) -> Result<Vec<(String, String)>> {
    let mut scores = HashMap::<String, f32>::new();
    let store = VectorStore::new(conn);
    if !emb.is_remote() && store.count().unwrap_or(0) > 0 {
        if let Ok(hits) = emb
            .embed_query(text)
            .and_then(|v| store.search(&v, 64, None))
        {
            let mut lookup =
                conn.prepare("SELECT conv_id FROM chunks WHERE id=?1 AND is_group=0")?;
            for (chunk, score) in hits {
                if let Ok(id) = lookup.query_row([chunk], |r| r.get::<_, String>(0)) {
                    scores.entry(id).or_insert(score.max(0.));
                }
            }
        }
    }
    let mut query = conn.prepare(
        "SELECT id,name,coalesce(last_ts,0),
       (SELECT count(*) FROM messages WHERE conv_id=c.id AND ts>=?1)
       FROM conversations c WHERE type!='group' ORDER BY last_ts DESC,id",
    )?;
    let mut rows = query
        .query_map([now - 30 * 86400], |r| {
            let id: String = r.get(0)?;
            let age = now.saturating_sub(r.get(2)?).max(0) as f32 / 86400.;
            let count: i64 = r.get(3)?;
            let score = 0.65 * scores.get(&id).copied().unwrap_or_default()
                + 0.25 / (1. + age / 7.)
                + 0.10 * (count as f32 / 100.).min(1.);
            Ok((score, (id, r.get(1)?)))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    rows.sort_by(|a, b| b.0.total_cmp(&a.0));
    Ok(rows.into_iter().map(|(_, contact)| contact).collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{db, embedder::EmbedProgress};
    struct Mock(bool);
    impl Embedder for Mock {
        fn model_id(&self) -> &str {
            "mock"
        }
        fn is_remote(&self) -> bool {
            self.0
        }
        fn embed_query(&self, _: &str) -> Result<Vec<f32>> {
            assert!(!self.0, "剪贴板不能用于远程向量化");
            Ok(vec![1., 0.])
        }
        fn embed_documents(
            &self,
            _: &[String],
            _: Option<EmbedProgress<'_>>,
        ) -> Result<Vec<Vec<f32>>> {
            unreachable!()
        }
    }
    #[test]
    fn rank_local_hits_then_fallback_to_activity() {
        let conn = db::connect_in_memory().unwrap();
        conn.execute_batch("INSERT INTO conversations(id,name,type,last_ts) VALUES
        ('c1','甲','private',100),('c2','乙','private',4000000),('c3','群','group',4000001);
        INSERT INTO chunks(id,conv_id,contact,start_ts,end_ts,msg_count,text) VALUES('hit','c1','甲',10,100,2,'样例')").unwrap();
        let rank = |remote| recommend(&conn, &Mock(remote), "样例", 4000001).unwrap();
        assert_eq!(rank(false).len(), 2);
        assert_eq!(rank(false)[0].0, "c2");
        VectorStore::new(&conn)
            .upsert(&["hit".into()], &[vec![1., 0.]])
            .unwrap();
        assert_eq!(rank(false)[0].0, "c1");
        assert_eq!(rank(true)[0].0, "c2");
    }
}
