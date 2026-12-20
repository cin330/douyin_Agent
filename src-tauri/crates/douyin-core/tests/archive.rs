use base64::{engine::general_purpose::STANDARD, Engine};
use douyin_core::{
    archive::*,
    config::Paths,
    db, loader, media,
    stats::{compute, StatsFilter},
};
use serde_json::json;
use std::fs;

#[test]
fn dedup_fallback_lock_and_exclusion() {
    let tmp = tempfile::tempdir().unwrap();
    let paths = Paths::from_data_dir(tmp.path());
    let png="iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+jRZkAAAAASUVORK5CYII=";
    let file = tmp.path().join("input/chat.jsonl");
    fs::create_dir(file.parent().unwrap()).unwrap();
    fs::write(
        tmp.path().join("outside.png"),
        STANDARD.decode(png).unwrap(),
    )
    .unwrap();
    let mut rows=vec![json!({"_type":"header","meta":{"platform":"douyin","convId":"demo","name":"虚构甲","ownerId":"self","type":"private"}}).to_string()];
    for i in 0..102 {
        let media = match i {
            100 => json!({"localPath":"../outside.png"}),
            101 => json!({"inlineBase64":png,"mime":"image/svg+xml"}),
            _ => json!({"kind":"sticker","inlineBase64":png,"label":"赞"}),
        };
        rows.push(json!({"_type":"message","platformMessageId":format!("m{i}"),"sender":"self","timestamp":1767225600,"type":5,"content":"[赞]","media":media}).to_string());
    }
    fs::write(&file, rows.join("\n")).unwrap();
    let db = db::connect(&paths).unwrap();
    for _ in 0..2 {
        let report = loader::import_file(&file, &db, None);
        assert!(report.error.is_none(), "{report:?}")
    }
    let wall = list_media_wall(
        &db,
        &Query {
            limit: Some(200),
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(wall.len(), 100);
    let sha = wall[0].sha.as_ref().unwrap();
    db.execute(
        "UPDATE messages SET kind='image',content='[图片]' WHERE id=?",
        [&wall[0].msg_id],
    )
    .unwrap();
    let only_images = list_media_wall(
        &db,
        &Query {
            kind_filter: "image".into(),
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(only_images.len(), 1);
    assert_eq!(only_images[0].sha.as_ref(), Some(sha));
    assert_eq!(only_images[0].media_kind.as_deref(), Some("image"));
    assert_eq!(
        douyin_core::stats::top_stickers(&db, &StatsFilter::default()).unwrap(),
        [sha.clone()]
    );
    let dir = paths.data.join("media").join(&sha[..2]);
    assert_eq!(fs::read_dir(dir).unwrap().count(), 1);
    assert_eq!(
        media::read(&paths, sha).unwrap().0,
        STANDARD.decode(png).unwrap()
    );
    assert!(media::read(&paths, "../outside.png").is_err());
    fs::create_dir(paths.data.join("security")).unwrap();
    fs::write(paths.data.join("security/lock.state"), "").unwrap();
    assert!(media::read(&paths, sha).is_err());
    let id = wall[0].conv_id.clone();
    set_conversation_excluded(&db, &id, true, "测试").unwrap();
    assert_eq!(
        compute(&db, &StatsFilter::default())
            .unwrap()
            .totals
            .messages,
        0
    );
    assert_eq!(
        compute(
            &db,
            &StatsFilter {
                conv_ids: Some(vec![id.clone()]),
                ..Default::default()
            }
        )
        .unwrap()
        .totals
        .messages,
        102
    );
    set_conversation_excluded(&db, &id, false, "").unwrap();
    assert_eq!(
        compute(&db, &StatsFilter::default())
            .unwrap()
            .totals
            .messages,
        102
    );
}

#[test]
fn tied_timestamp_cursor_context_search_and_day() {
    let db = db::connect_in_memory().unwrap();
    db.execute_batch("INSERT INTO conversations(id,name,type) VALUES('qq:1','虚构乙','private');
 WITH RECURSIVE batch(i) AS (SELECT 1 UNION ALL SELECT i+1 FROM batch WHERE i<10000)
 INSERT INTO messages(id,conv_id,ts,type,kind,content) SELECT printf('%05d',i),'qq:1',1767225600,0,'text',printf('第%d条',i) FROM batch").unwrap();
    let mut q = Query {
        conv_id: Some("qq:1".into()),
        ..Default::default()
    };
    let days = get_conversation_day_counts(&db, &q).unwrap();
    assert_eq!(days[0].count, 10000);
    q.date_filter = days[0].date.clone();
    let now = std::time::Instant::now();
    let page = list_archive_messages(&db, &q).unwrap();
    eprintln!("10000 条跳日查询耗时 {:?}", now.elapsed());
    assert_eq!(page[0].msg_id, "09941");
    q.cursor_id = page[0].msg_id.clone();
    q.cursor_ts = Some(page[0].ts);
    assert_eq!(list_archive_messages(&db, &q).unwrap()[59].msg_id, "09940");
    q.msg_id = "05000".into();
    let context = locate_message_context(&db, &q).unwrap();
    assert_eq!(context.len(), 61);
    assert_eq!(context[30].msg_id, q.msg_id);
    let hits = search_archive_messages(
        &db,
        &Query {
            query: "第5000条".into(),
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(hits[0].previous.as_deref(), Some("第4999条"));
    assert_eq!(hits[0].next.as_deref(), Some("第5001条"));
}

#[test]
fn avatar_gender_rituals_and_offline_export() {
    use douyin_core::stats::compute_rituals;
    use std::collections::HashMap;

    let tmp = tempfile::tempdir().unwrap();
    let paths = Paths::from_data_dir(tmp.path());
    let png = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+jRZkAAAAASUVORK5CYII=";
    let avatar_dir = paths.data.join("collector/media/avatars");
    fs::create_dir_all(&avatar_dir).unwrap();
    fs::write(
        avatar_dir.join("conv_0_1_100_200.png"),
        STANDARD.decode(png).unwrap(),
    )
    .unwrap();

    let db = db::connect(&paths).unwrap();
    db.execute(
        "INSERT INTO conversations(id,name,type,owner_id,msg_count,last_ts) VALUES('douyin:0:1:100:200','虚构星野','private','100',3,1767400000)",
        [],
    )
    .unwrap();
    db.execute(
        "INSERT INTO messages(id,conv_id,sender_id,sender_name,is_me,ts,type,kind,content) VALUES
         ('m1','douyin:0:1:100:200','100','我',1,1767225600,0,'text','[早上好-太阳] 早安'),
         ('m2','douyin:0:1:100:200','200','虚构星野',0,1767312000,0,'text','[续火花] [憨笑]'),
         ('m3','douyin:0:1:100:200','100','我',1,1767398400,0,'text','[晚上好-早点睡] 晚安')",
        [],
    )
    .unwrap();

    let hydrated = hydrate_missing_avatars(&db, &paths).unwrap();
    assert_eq!(hydrated, 1);

    set_conversation_gender(&db, "douyin:0:1:100:200", "female").unwrap();
    let females = list_archive_conversations(
        &db,
        &Query {
            gender_filter: "female".into(),
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(females.len(), 1);
    assert_eq!(females[0].gender, "female");
    assert!(females[0].avatar_sha.is_some());

    let males = list_archive_conversations(
        &db,
        &Query {
            gender_filter: "male".into(),
            ..Default::default()
        },
    )
    .unwrap();
    assert!(males.is_empty());

    let rituals = compute_rituals(&db, &StatsFilter::default()).unwrap();
    assert_eq!(rituals.longest_streak_days, 3);
    assert!(rituals.morning_count >= 1);
    assert!(rituals.night_count >= 1);
    assert!(rituals.spark_count >= 1);

    let mut emoji_map = HashMap::new();
    emoji_map.insert("[憨笑]".into(), format!("data:image/png;base64,{png}"));
    let (html_name, html_bytes) =
        export_conversation_archive(&db, &paths, "douyin:0:1:100:200", "html", &emoji_map).unwrap();
    assert!(html_name.ends_with(".html"));
    let html_text = String::from_utf8(html_bytes).unwrap();
    assert!(html_text.contains("class=\"dy-emoji\""));
    assert!(html_text.contains("♀ 女"));

    let (md_name, md_bytes) =
        export_conversation_archive(&db, &paths, "douyin:0:1:100:200", "md", &emoji_map).unwrap();
    assert!(md_name.ends_with(".md"));
    let md_text = String::from_utf8(md_bytes).unwrap();
    assert!(md_text.contains("虚构星野（女）"));
}
