use mem1_core::db::tags;
use mem1_core::db::Db;

fn open_with_doc() -> (tempfile::TempDir, Db, i64) {
    let dir = tempfile::tempdir().unwrap();
    let db = Db::open(&dir.path().join("k.db")).unwrap();
    let id = db
        .write(|c| {
            c.execute(
                "INSERT INTO documents(source, title, uploaded_at, created_at, updated_at)
                 VALUES ('upload', 'x', 0, 0, 0)",
                [],
            )?;
            Ok(c.last_insert_rowid())
        })
        .unwrap();
    (dir, db, id)
}

fn user_tag_names(db: &Db, doc: i64) -> Vec<String> {
    let mut v: Vec<String> = tags::tags_of_doc(db, doc)
        .unwrap()
        .into_iter()
        .filter(|t| t.origin == "user")
        .map(|t| t.name)
        .collect();
    v.sort();
    v
}

#[test]
fn user_set_tags_is_declarative() {
    let (_d, db, doc) = open_with_doc();
    tags::user_set_tags(&db, doc, &["rust".into(), "db".into()]).unwrap();
    assert_eq!(user_tag_names(&db, doc), ["db", "rust"]);
    // 重新声明：去掉 db、加上 web —— 结果即声明集合
    tags::user_set_tags(&db, doc, &["rust".into(), "web".into()]).unwrap();
    assert_eq!(user_tag_names(&db, doc), ["rust", "web"]);
    // 空集合清空
    tags::user_set_tags(&db, doc, &[]).unwrap();
    assert!(user_tag_names(&db, doc).is_empty());
}

/// FR-104 / FR-404 不变量：AI 建议绝不改变用户标签集合。
#[test]
fn ai_suggest_never_touches_user_tags() {
    let (_d, db, doc) = open_with_doc();
    tags::user_set_tags(&db, doc, &["rust".into(), "db".into()]).unwrap();
    let before = user_tag_names(&db, doc);

    let added = tags::ai_suggest_tags(&db, doc, &["rust".into(), "ml".into()]).unwrap();
    assert_eq!(added, 1, "rust 已是用户标签应跳过，仅 ml 入建议");

    assert_eq!(user_tag_names(&db, doc), before, "用户标签集合零变化");
    let all = tags::tags_of_doc(&db, doc).unwrap();
    let ml = all.iter().find(|t| t.name == "ml").unwrap();
    assert_eq!((ml.origin.as_str(), ml.status.as_str()), ("ai", "suggested"));
    assert!(
        !all.iter().any(|t| t.name == "rust" && t.origin == "ai"),
        "已有用户标签不应再生成 AI 建议行"
    );
}

#[test]
fn ai_suggest_is_idempotent() {
    let (_d, db, doc) = open_with_doc();
    assert_eq!(tags::ai_suggest_tags(&db, doc, &["ml".into()]).unwrap(), 1);
    assert_eq!(tags::ai_suggest_tags(&db, doc, &["ml".into()]).unwrap(), 0);
}

#[test]
fn resolve_suggestion_confirm_and_reject() {
    let (_d, db, doc) = open_with_doc();
    tags::ai_suggest_tags(&db, doc, &["ml".into(), "nlp".into()]).unwrap();
    let all = tags::tags_of_doc(&db, doc).unwrap();
    let ml_id = all.iter().find(|t| t.name == "ml").unwrap().tag_id;
    let nlp_id = all.iter().find(|t| t.name == "nlp").unwrap().tag_id;

    assert!(tags::user_resolve_suggestion(&db, doc, ml_id, true).unwrap(), "confirm 应命中返回 true");
    assert!(tags::user_resolve_suggestion(&db, doc, nlp_id, false).unwrap(), "reject 应命中返回 true");

    let all = tags::tags_of_doc(&db, doc).unwrap();
    assert_eq!(all.iter().find(|t| t.tag_id == ml_id).unwrap().status, "confirmed");
    assert_eq!(all.iter().find(|t| t.tag_id == nlp_id).unwrap().status, "rejected");
}

#[test]
fn all_tags_lists_with_usage_count() {
    let (_d, db, doc) = open_with_doc();
    tags::user_set_tags(&db, doc, &["rust".into()]).unwrap();
    let listed = tags::all_tags(&db).unwrap();
    let rust = listed.iter().find(|t| t.name == "rust").unwrap();
    assert_eq!(rust.count, 1);
}

#[test]
fn tag_names_are_normalized_no_commas() {
    let (_d, db, doc) = open_with_doc();
    tags::user_set_tags(&db, doc, &["机器学习,深度学习".into(), "  rust  ".into(), "rust".into()])
        .unwrap();
    let names = user_tag_names(&db, doc);
    assert_eq!(names, ["rust", "机器学习 深度学习"], "逗号应被替换、空白应被 trim、重复应去除");
}

// Ruling 1: 用户手动设置应收编同名 AI 待确认建议
#[test]
fn user_set_resolves_sibling_ai_suggestion() {
    let (_d, db, doc) = open_with_doc();
    tags::ai_suggest_tags(&db, doc, &["rust".into()]).unwrap();
    tags::user_set_tags(&db, doc, &["rust".into()]).unwrap();
    let all = tags::tags_of_doc(&db, doc).unwrap();
    let ai_row = all.iter().find(|t| t.name == "rust" && t.origin == "ai").unwrap();
    assert_eq!(ai_row.status, "confirmed", "用户手动设置应收编同名 AI 建议");
    assert!(all.iter().any(|t| t.name == "rust" && t.origin == "user"));
}

// Ruling 2: all_tags 不返回孤儿标签（count=0）
#[test]
fn all_tags_excludes_orphans() {
    let (_d, db, doc) = open_with_doc();
    tags::user_set_tags(&db, doc, &["lonely".into()]).unwrap();
    tags::user_set_tags(&db, doc, &[]).unwrap(); // 解除引用 → lonely 成孤儿
    assert!(tags::all_tags(&db).unwrap().is_empty(), "孤儿标签不应出现在列表");
}

// Ruling 3: user_resolve_suggestion 返回是否命中
#[test]
fn resolve_on_missing_or_user_row_is_noop_false() {
    let (_d, db, doc) = open_with_doc();
    tags::user_set_tags(&db, doc, &["rust".into()]).unwrap();
    let all = tags::tags_of_doc(&db, doc).unwrap();
    let rust_id = all[0].tag_id;
    // 对 user 行 / 不存在的 ai 行调用 → false 且不改变任何行
    assert!(!tags::user_resolve_suggestion(&db, doc, rust_id, true).unwrap());
    let after = tags::tags_of_doc(&db, doc).unwrap();
    assert_eq!(after[0].status, "confirmed");
    assert_eq!(after[0].origin, "user");
}

// Ruling 4: 拒绝后不复活——重新 suggest 应静默跳过
#[test]
fn rejected_suggestion_is_not_revived_by_resuggest() {
    let (_d, db, doc) = open_with_doc();
    tags::ai_suggest_tags(&db, doc, &["ml".into()]).unwrap();
    let id = tags::tags_of_doc(&db, doc).unwrap()[0].tag_id;
    assert!(tags::user_resolve_suggestion(&db, doc, id, false).unwrap());
    assert_eq!(tags::ai_suggest_tags(&db, doc, &["ml".into()]).unwrap(), 0);
    assert_eq!(tags::tags_of_doc(&db, doc).unwrap()[0].status, "rejected", "拒绝态应保持");
}
