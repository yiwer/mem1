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

/// 与 seed 相同但 source 可指定，供来源过滤测试使用（chunk 文本不参与 FTS，
/// 可通过 fts_tokens 参数单独控制，此处统一用空串令 FTS 不命中）。
fn seed_src(
    db: &Db,
    idx: &SqliteVecIndex,
    source: &str,
    title: &str,
    text: &str,
    fts_toks: &str,
    vec: Vec<f32>,
) -> i64 {
    let (s, t, text_s, toks_s) = (
        source.to_string(),
        title.to_string(),
        text.to_string(),
        fts_toks.to_string(),
    );
    let char_end = text_s.chars().count() as i64;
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
                 VALUES (?1, 0, ?2, ?3, 0, ?4)",
                rusqlite::params![doc, text_s, toks_s, char_end],
            )?;
            Ok((doc, c.last_insert_rowid()))
        })
        .unwrap();
    idx.upsert_doc(doc, &[(chunk, vec)]).unwrap();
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

/// RRF 数值锚——确定性精确断言（M2-8 评审回归）
///
/// rank 口径：下文 rank 均指 rrf_fuse 内 enumerate() 的 0-based 下标，
/// 与公式 1/(K+rank+1) 对齐——rank=0 即通道内第一名，贡献 1/61。
///
/// 构造：
///   target  文本含唯一词「锚定」→ FTS 通道**唯一**命中，rank=0，贡献 1/61
///           向量 = unit(0) = 查询向量，L2=0  → 向量通道 rank=0，贡献 1/61
///   noise   文本不含「锚定」（FTS 0 命中），向量 unit(1)，L2=√2
///           → 只进向量通道，rank=1，贡献 1/62
///
/// 期望分：
///   target.best.score == 2/61  （FTS rank0 + 向量 rank0，公式 1/61+1/61）
///   noise.best.score  == 1/62  （纯向量 rank1，公式 1/62）
///
/// 误改 RRF_K（如写成 1/(60+rank) 而非 1/(K+(rank+1))）或 k 值都会在此暴露。
#[test]
fn rrf_score_matches_formula_exactly() {
    let (_d, db, idx) = open();

    // 目标文档：「锚定」独有词，向量与查询完全相同 → 双通道均 rank0
    let target = seed(&db, &idx, "数值锚目标", "锚定检索公式验证。", Some(unit(0)));

    // 干扰文档：无「锚定」词（FTS 不命中），向量正交 → 纯向量通道 rank1
    let noise = seed(&db, &idx, "纯向量干扰", "完全不同的措辞内容。", Some(unit(1)));

    let embed = |_q: &str| -> Result<Vec<f32>, LlmError> { Ok(unit(0)) };
    // 查询词「锚定」只有 target 含有；embed 返回 unit(0) 与 target 向量完全相同
    let out = hybrid::search(
        &db, &idx, &embed, "锚定", SearchMode::Hybrid, &no_filters(), 10,
    )
    .unwrap();
    assert!(!out.degraded_to_keyword);

    // target：双通道各 rank0 → 精确 2/61
    let g_target = out.groups.iter().find(|g| g.doc_id == target)
        .expect("目标文档必须命中");
    assert!(
        (g_target.best.score - 2.0 / 61.0).abs() < 1e-9,
        "target RRF 分应精确等于 2/61，实际 = {}",
        g_target.best.score
    );

    // noise：纯向量 rank1 → 精确 1/62
    let g_noise = out.groups.iter().find(|g| g.doc_id == noise)
        .expect("干扰文档（纯向量通道）也应出现在结果中");
    assert!(
        (g_noise.best.score - 1.0 / 62.0).abs() < 1e-9,
        "noise RRF 分应精确等于 1/62，实际 = {}",
        g_noise.best.score
    );
}

/// 向量通道过滤回归（评审缺口）：chunk_rows_by_ids 的来源过滤必须生效。
#[test]
fn semantic_mode_respects_source_filter() {
    let (_d, db, idx) = open();
    let note_doc = seed_src(&db, &idx, "note", "笔记来源", "内容", "内容", unit(0));
    let _upload_doc = seed_src(&db, &idx, "upload", "上传来源", "内容", "内容", unit(0));

    let embed = |_q: &str| -> Result<Vec<f32>, LlmError> { Ok(unit(0)) };
    let f = SearchFilters { sources: vec!["note".into()], ..no_filters() };
    let out = hybrid::search(&db, &idx, &embed, "任意", SearchMode::Semantic, &f, 10).unwrap();
    assert_eq!(out.groups.len(), 1, "来源过滤应只留 note");
    assert_eq!(out.groups[0].doc_id, note_doc);
}

/// hybrid 向量通道来源过滤回归（M2-8 测试加固）
///
/// 靶点：hybrid.rs Hybrid 臂把 filters 传给 vector_hits，
///       vector_hits 再传给 fts::chunk_rows_by_ids——此前向量通道带过滤路径零覆盖。
///
/// 构造：
///   doc_note   source='note'，文本含查询词「过滤」，向量 = unit(0) = 查询向量
///              → FTS + 向量双通道命中，保证结果非空、走完完整 hybrid 路径
///   doc_upload source='upload'，文本**不含**查询词（FTS 不命中），向量 = unit(0)
///              → 唯一可能进结果的通道是向量通道
///              若 chunk_rows_by_ids 的 sources 过滤失效，它就会经向量通道漏入融合结果
///
/// 过滤 sources=["note"]，断言 doc_upload 不出现。
#[test]
fn hybrid_mode_respects_source_filter() {
    let (_d, db, idx) = open();

    // doc_note：source='note'，文本含唯一词「过滤」，向量同查询 → 双通道命中
    let fts_toks_note = tokenize::fts_tokens("过滤测试内容。");
    let doc_note = seed_src(
        &db, &idx,
        "note", "笔记文档",
        "过滤测试内容。", &fts_toks_note,
        unit(0),
    );

    // doc_upload：source='upload'，文本不含「过滤」（FTS 不命中），向量同查询
    // → 只有向量通道能带它进结果，若过滤生效则不出现
    let doc_upload = seed_src(
        &db, &idx,
        "upload", "上传文档",
        "无关措辞内容。", "",   // fts_tokens 为空 → FTS 绝不命中
        unit(0),
    );

    let embed = |_q: &str| -> Result<Vec<f32>, LlmError> { Ok(unit(0)) };
    let f = SearchFilters { sources: vec!["note".into()], ..no_filters() };
    let out = hybrid::search(
        &db, &idx, &embed, "过滤", SearchMode::Hybrid, &f, 10,
    )
    .unwrap();

    // embed 可用时不得降级（降级会绕过向量通道，让过滤假性通过）
    assert!(!out.degraded_to_keyword, "embed 可用时不应降级");

    let ids: Vec<i64> = out.groups.iter().map(|g| g.doc_id).collect();
    assert_eq!(out.groups.len(), 1, "sources 过滤后应只剩 note 文档，实际: {ids:?}");
    assert_eq!(out.groups[0].doc_id, doc_note, "结果应为 doc_note");
    assert!(
        !ids.contains(&doc_upload),
        "doc_upload (source='upload') 不应经向量通道漏入结果"
    );
}
