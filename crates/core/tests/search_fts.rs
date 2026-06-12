use mem1_core::db::documents::DateDim;
use mem1_core::db::Db;
use mem1_core::search::fts::{self, SearchFilters};

fn open_db() -> (tempfile::TempDir, Db) {
    let dir = tempfile::tempdir().unwrap();
    let db = Db::open(&dir.path().join("k.db")).unwrap();
    (dir, db)
}

/// 直接造一份「已摄取」文档：documents + chunks（fts_tokens 用真实 jieba 切词）
fn seed(db: &Db, title: &str, source: &str, uploaded_at: i64, chunk_texts: &[&str]) -> i64 {
    use mem1_core::ingest::tokenize;
    let (title, source) = (title.to_string(), source.to_string());
    let chunks: Vec<(String, String)> = chunk_texts
        .iter()
        .map(|t| (t.to_string(), tokenize::fts_tokens(t)))
        .collect();
    db.write(move |c| {
        c.execute(
            "INSERT INTO documents(source, title, status, uploaded_at, created_at, updated_at)
             VALUES (?1, ?2, 'ready', ?3, ?3, ?3)",
            rusqlite::params![source, title, uploaded_at],
        )?;
        let id = c.last_insert_rowid();
        let mut start = 0i64;
        for (i, (text, toks)) in chunks.iter().enumerate() {
            let len = text.chars().count() as i64;
            c.execute(
                "INSERT INTO chunks(doc_id, seq, text, fts_tokens, char_start, char_end)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                rusqlite::params![id, i as i64, text, toks, start, start + len],
            )?;
            start += len;
        }
        Ok(id)
    })
    .unwrap()
}

fn no_filters() -> SearchFilters {
    SearchFilters { date_dim: DateDim::Uploaded, ..Default::default() }
}

#[test]
fn chinese_and_query_hits_and_groups_by_doc() {
    let (_d, db) = open_db();
    let a = seed(&db, "检索笔记", "upload", 1_000,
        &["向量检索的原理是相似度计算。", "另一段：混合检索融合关键词。"]);
    seed(&db, "无关", "upload", 1_000, &["今天天气很好。"]);

    let groups = fts::search(&db, "向量 检索", &no_filters(), 20).unwrap();
    assert_eq!(groups.len(), 1, "无关文档不应命中且同文档需聚合");
    assert_eq!(groups[0].doc_id, a);
    assert!(groups[0].total_hits >= 1);
    let s = &groups[0].best;
    assert!(s.snippet.text.contains("向量"), "{}", s.snippet.text);
    assert!(!s.snippet.highlights.is_empty(), "应有高亮区间");
    // 高亮区间必须落在 snippet 内且确为查询词
    let sc: Vec<char> = s.snippet.text.chars().collect();
    for &(h0, h1) in &s.snippet.highlights {
        let frag: String = sc[h0..h1].iter().collect();
        assert!(["向量", "检索"].contains(&frag.as_str()), "{frag}");
    }
}

#[test]
fn zero_result_and_query_falls_back_to_or() {
    let (_d, db) = open_db();
    seed(&db, "只有向量", "upload", 1_000, &["向量空间模型简介。"]);
    // AND（向量+图谱）零命中 → OR 降级应命中"向量"
    let groups = fts::search(&db, "向量 图谱", &no_filters(), 20).unwrap();
    assert_eq!(groups.len(), 1);
    assert!(groups[0].fallback_or, "应标记 OR 降级");
}

#[test]
fn source_filter_excludes() {
    let (_d, db) = open_db();
    seed(&db, "A", "upload", 1_000, &["检索内容。"]);
    let f = SearchFilters { sources: vec!["note".into()], ..no_filters() };
    assert!(fts::search(&db, "检索", &f, 20).unwrap().is_empty());
}

#[test]
fn date_range_filter_applies_on_selected_dim() {
    let (_d, db) = open_db();
    seed(&db, "早", "upload", 1_000, &["检索早期文档。"]);
    let late = seed(&db, "晚", "upload", 100_000, &["检索近期文档。"]);
    let f = SearchFilters { date_from_ms: Some(50_000), ..no_filters() };
    let groups = fts::search(&db, "检索", &f, 20).unwrap();
    assert_eq!(groups.len(), 1);
    assert_eq!(groups[0].doc_id, late);
}

#[test]
fn empty_query_returns_empty() {
    let (_d, db) = open_db();
    assert!(fts::search(&db, "  ，。 ", &no_filters(), 20).unwrap().is_empty());
}

#[test]
fn snippet_survives_non_length_preserving_lowercase() {
    let (_d, db) = open_db();
    // İ (U+0130) 小写展开为两个 char——旧实现索引错位/panic
    seed(&db, "土耳其混排", "upload", 1_000,
        &["İstanbul 项目使用 Rust tokio 运行时。"]);
    let groups = fts::search(&db, "tokio", &no_filters(), 20).unwrap();
    assert_eq!(groups.len(), 1);
    let s = &groups[0].best.snippet;
    let sc: Vec<char> = s.text.chars().collect();
    for &(h0, h1) in &s.highlights {
        let frag: String = sc[h0..h1].iter().collect();
        assert_eq!(frag.to_lowercase(), "tokio", "高亮必须精确落在查询词上: {frag}");
    }

    // 长 İ 前缀：旧实现必 panic（slice 越界）
    seed(&db, "panic 触发器", "upload", 1_000,
        &[&format!("{}END 标记词在窗口外", "İ".repeat(200))]);
    let groups = fts::search(&db, "end", &no_filters(), 20).unwrap();
    assert!(!groups.is_empty(), "不得 panic 且应命中");
}
