use chrono::{Local, TimeZone};
use douyin_core::{
    db,
    stats::{self, StatsFilter},
};

#[test]
fn monthly_leadership_and_reciprocity() {
    let db = db::connect_in_memory().unwrap();
    for (id, month, total, mine) in [
        ("a", 1, 40, 30),
        ("b", 1, 20, 10),
        ("a", 2, 30, 10),
        ("a", 4, 10, 0),
        ("b", 5, 30, 15),
        ("c", 6, 80, 80),
        ("d", 7, 48, 24),
    ] {
        db.execute(
            "INSERT OR IGNORE INTO conversations(id,name,type) VALUES(?,'同名','private')",
            [id],
        )
        .unwrap();
        let ts = Local
            .with_ymd_and_hms(2026, month, 10, 12, 0, 0)
            .unwrap()
            .timestamp();
        for i in 0..total {
            db.execute("INSERT INTO messages(id,conv_id,ts,is_me,type,kind,content) VALUES(?,?,?,?,0,'text','测试')",rusqlite::params![format!("{id}-{month}-{i}"),id,ts+i,i<mine]).unwrap();
        }
    }
    let stats = stats::compute(&db, &StatsFilter::default()).unwrap();
    let top = stats.monthly_top_contacts;
    assert_eq!(top[0].conv_id, "a");
    assert_eq!(top[0].share, 40. / 60.);
    assert_eq!(top[1].streak, 2);
    assert_eq!(top[2].streak, 1);
    let mutual = stats.most_reciprocal_contacts;
    assert_eq!(mutual.len(), 2);
    assert_eq!(mutual[0].conv_id, "a");
    assert_eq!(mutual[0].reciprocity_score, 1.0);
    assert_eq!(mutual[1].messages, 50);
}
