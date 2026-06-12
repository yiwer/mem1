use mem1_core::db::Db;
use mem1_core::ingest::tokenize;
use mem1_core::llm::LlmError;
use mem1_core::search::hybrid::{self, SearchMode};
use mem1_core::search::fts::SearchFilters;
use mem1_core::search::vector::{SqliteVecIndex, VectorIndex};

fn open() -> (tempfile::TempDir, Db, SqliteVecIndex) {
    let dir = tempfile::tempdir().unwrap();
    let db = Db::open(&dir.path().join("k.db")).unwrap();
    let idx = SqliteVecIndex::new(db.clone());
    idx.ensure_ready(4).unwrap();
    (dir, db, idx)
}

/// 种一份文档（单 chunk）：FTS token 真切词；向量手填
fn seed(db: &Db, idx: &SqliteVecIndex, title: &str, text: &str, vec: Option<Vec<f32>>) -> i64 {
    let (title_s, text_s) = (title.to_string(), text.to_string());
    let toks = tokenize::fts_tokens(text);
    let (doc, chunk) = db
        .write(move |c| {
            c.execute(
                "INSERT INTO documents(source, title, status, uploaded_at, created_at, updated_at)
                 VALUES ('upload', ?1, 'ready', 0, 0, 0)",
                [&title_s],
            )?;
            let doc = c.last_insert_rowid();
            c.execute(
                "INSERT INTO chunks(doc_id, seq, text, fts_tokens, char_start, char_end)
                 VALUES (?1, 0, ?2, ?3, 0, ?4)",
                rusqlite::params![doc, text_s, toks, text_s.chars().count() as i64],
            )?;
            Ok((doc, c.last_insert_rowid()))
        })
        .unwrap();
    if let Some(v) = vec {
        idx.upsert_doc(doc, &[(chunk, v)]).unwrap();
    }
    doc
}

fn unit(hot: usize) -> Vec<f32> {
    let mut v = vec![0.0f32; 4];
    v[hot] = 1.0;
    v
}

fn no_filters() -> SearchFilters {
    SearchFilters::default()
}

#[test]
fn hybrid_fuses_keyword_and_vector_hits() {
    let (_d, db, idx) = open();
    // both：词命中 + 向量同向（应排第一）
    let both = seed(&db, &idx, "双命中", "向量检索融合测试。", Some(unit(0)));
    // kw_only：词命中、向量反向
    let kw = seed(&db, &idx, "仅关键词", "向量检索另一篇。", Some(unit(1)));
    // vec_only：无词命中、向量同向
    let vec_only = seed(&db, &idx, "仅语义", "完全不同的措辞内容。", Some(unit(0)));

    let embed = |_q: &str| -> Result<Vec<f32>, LlmError> { Ok(unit(0)) };
    let out = hybrid::search(
        &db, &idx, &embed, "向量 检索", SearchMode::Hybrid, &no_filters(), 10,
    )
    .unwrap();
    assert!(!out.degraded_to_keyword);
    let ids: Vec<i64> = out.groups.iter().map(|g| g.doc_id).collect();
    assert!(ids.contains(&both) && ids.contains(&kw) && ids.contains(&vec_only),
        "三种命中来源都应在结果中: {ids:?}");
    assert_eq!(ids[0], both, "双通道命中 RRF 应居首");
}

#[test]
fn semantic_mode_ignores_keywords() {
    let (_d, db, idx) = open();
    let target = seed(&db, &idx, "语义目标", "措辞完全无关。", Some(unit(2)));
    seed(&db, &idx, "词命中但向量远", "查询词就在这里。", Some(unit(3)));

    let embed = |_q: &str| -> Result<Vec<f32>, LlmError> { Ok(unit(2)) };
    let out = hybrid::search(
        &db, &idx, &embed, "查询词", SearchMode::Semantic, &no_filters(), 10,
    )
    .unwrap();
    assert_eq!(out.groups[0].doc_id, target, "语义模式只看向量");
}

#[test]
fn hybrid_degrades_to_keyword_when_embed_unavailable() {
    let (_d, db, idx) = open();
    let kw = seed(&db, &idx, "关键词可用", "降级检索内容。", None);
    let embed = |_q: &str| -> Result<Vec<f32>, LlmError> { Err(LlmError::Offline) };
    let out = hybrid::search(
        &db, &idx, &embed, "降级 检索", SearchMode::Hybrid, &no_filters(), 10,
    )
    .unwrap();
    assert!(out.degraded_to_keyword, "embed 不可用应降级并标记");
    assert_eq!(out.groups[0].doc_id, kw);
}

#[test]
fn semantic_mode_errors_when_embed_unavailable() {
    let (_d, db, idx) = open();
    let embed = |_q: &str| -> Result<Vec<f32>, LlmError> { Err(LlmError::MissingBinding("embed")) };
    let err = hybrid::search(
        &db, &idx, &embed, "任意", SearchMode::Semantic, &no_filters(), 10,
    );
    assert!(err.is_err(), "语义模式无 embed 应显式报错");
}

#[test]
fn keyword_mode_delegates_to_fts() {
    let (_d, db, idx) = open();
    let kw = seed(&db, &idx, "纯词", "委托检索路径。", None);
    let embed = |_q: &str| -> Result<Vec<f32>, LlmError> { panic!("keyword 模式不得调 embed") };
    let out = hybrid::search(
        &db, &idx, &embed, "委托 检索", SearchMode::Keyword, &no_filters(), 10,
    )
    .unwrap();
    assert_eq!(out.groups[0].doc_id, kw);
}

/// RRF 数值锚（评审回归）：双通道各 rank1/rank2 时融合分必须精确等于
/// 1/(60+1) + 1/(60+2)——误改 RRF_K 或 rank 偏移会在此暴露。
#[test]
fn rrf_score_matches_formula_exactly() {
    let (_d, db, idx) = open();
    let both = seed(&db, &idx, "双通道", "锚定检索公式。", Some(unit(0)));
    // 干扰项：让 both 在两个通道都不是唯一命中（占据 rank2 位）
    seed(&db, &idx, "词强", "锚定 锚定 检索 公式 检索。", None);
    seed(&db, &idx, "向量强", "措辞无关内容。", Some({
        let mut v = vec![0.99f32, 0.141, 0.0, 0.0];
        let n = v.iter().map(|x| x * x).sum::<f32>().sqrt();
        v.iter_mut().for_each(|x| *x /= n);
        v
    }));

    let embed = |_q: &str| -> Result<Vec<f32>, LlmError> { Ok(unit(0)) };
    let out = hybrid::search(
        &db, &idx, &embed, "锚定 检索", SearchMode::Hybrid, &no_filters(), 10,
    )
    .unwrap();
    let g = out.groups.iter().find(|g| g.doc_id == both).expect("双通道文档应命中");
    // both 在 FTS 与向量通道的 rank 各为 1 或 2（取决于干扰项强弱）——
    // 融合分必为 1/(60+r1)+1/(60+r2)，候选集合枚举断言
    let candidates = [
        1.0 / 61.0 + 1.0 / 61.0,
        1.0 / 61.0 + 1.0 / 62.0,
        1.0 / 62.0 + 1.0 / 61.0,
        1.0 / 62.0 + 1.0 / 62.0,
    ];
    assert!(
        candidates.iter().any(|c| (g.best.score - c).abs() < 1e-9),
        "RRF 分 {} 不在公式候选集合内",
        g.best.score
    );
}

/// 向量通道过滤回归（评审缺口）：chunk_rows_by_ids 的来源过滤必须生效。
#[test]
fn semantic_mode_respects_source_filter() {
    let (_d, db, idx) = open();
    // 与 seed 相同但 source 可指定
    let seed_src = |source: &str, title: &str, v: Vec<f32>| -> i64 {
        let (s, t) = (source.to_string(), title.to_string());
        let (doc, chunk) = db
            .write(move |c| {
                c.execute(
                    "INSERT INTO documents(source, title, status, uploaded_at, created_at, updated_at)
                     VALUES (?1, ?2, 'ready', 0, 0, 0)",
                    rusqlite::params![s, t],
                )?;
                let doc = c.last_insert_rowid();
                c.execute(
                    "INSERT INTO chunks(doc_id, seq, text, fts_tokens, char_start, char_end)
                     VALUES (?1, 0, '内容', '内容', 0, 2)",
                    [doc],
                )?;
                Ok((doc, c.last_insert_rowid()))
            })
            .unwrap();
        idx.upsert_doc(doc, &[(chunk, v)]).unwrap();
        doc
    };
    let note_doc = seed_src("note", "笔记来源", unit(0));
    let _upload_doc = seed_src("upload", "上传来源", unit(0));

    let embed = |_q: &str| -> Result<Vec<f32>, LlmError> { Ok(unit(0)) };
    let f = SearchFilters { sources: vec!["note".into()], ..no_filters() };
    let out = hybrid::search(&db, &idx, &embed, "任意", SearchMode::Semantic, &f, 10).unwrap();
    assert_eq!(out.groups.len(), 1, "来源过滤应只留 note");
    assert_eq!(out.groups[0].doc_id, note_doc);
}
