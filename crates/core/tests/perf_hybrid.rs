//! M2 出口性能门禁：500 文档 / ~5 万分块合成库，本地检索路径（不含网络）P95 < 300ms。
//! 运行：cargo test -p mem1-core --test perf_hybrid --release -- --ignored --nocapture

use mem1_core::db::Db;
use mem1_core::llm::LlmError;
use mem1_core::search::fts::SearchFilters;
use mem1_core::search::hybrid::{self, SearchMode};
use mem1_core::search::vector::{SqliteVecIndex, VectorIndex as _};
use std::time::Instant;

const DOCS: usize = 500;
const CHUNKS_PER_DOC: usize = 100;
const DIM: u32 = 1024;

fn pseudo_vec(seed: u64) -> Vec<f32> {
    // 确定性伪随机单位向量（不引 rand：线性同余 + 归一化）
    let mut x = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
    let mut v: Vec<f32> = (0..DIM)
        .map(|_| {
            x = x.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            ((x >> 33) as f32 / u32::MAX as f32) - 0.5
        })
        .collect();
    let n: f32 = v.iter().map(|a| a * a).sum::<f32>().sqrt();
    v.iter_mut().for_each(|a| *a /= n.max(f32::EPSILON));
    v
}

#[test]
#[ignore = "性能门禁：手动 --release 运行"]
fn hybrid_local_path_p95_under_300ms() {
    let dir = tempfile::tempdir().unwrap();
    let db = Db::open(&dir.path().join("k.db")).unwrap();
    let idx = SqliteVecIndex::new(db.clone());
    idx.ensure_ready(DIM).unwrap();

    let topics = ["向量检索", "知识图谱", "增量摄取", "标签治理", "离线模式"];
    let t_build = Instant::now();
    for d in 0..DOCS {
        let topic = topics[d % topics.len()];
        let (doc_id, chunk_ids) = db
            .write(move |c| {
                c.execute(
                    "INSERT INTO documents(source, title, status, uploaded_at, created_at, updated_at)
                     VALUES ('upload', ?1, 'ready', ?2, 0, 0)",
                    rusqlite::params![format!("文档{d}"), d as i64],
                )?;
                let doc = c.last_insert_rowid();
                let mut ids = Vec::with_capacity(CHUNKS_PER_DOC);
                let mut stmt = c.prepare(
                    "INSERT INTO chunks(doc_id, seq, text, fts_tokens, char_start, char_end)
                     VALUES (?1, ?2, ?3, ?4, 0, 100)",
                )?;
                for i in 0..CHUNKS_PER_DOC {
                    let text = format!("{topic} 第{i}段 性能测试语料 编号{d}");
                    let toks = mem1_core::ingest::tokenize::fts_tokens(&text);
                    stmt.execute(rusqlite::params![doc, i as i64, text, toks])?;
                    ids.push(c.last_insert_rowid());
                }
                Ok((doc, ids))
            })
            .unwrap();
        let items: Vec<(i64, Vec<f32>)> = chunk_ids
            .iter()
            .enumerate()
            .map(|(i, id)| (*id, pseudo_vec((d * CHUNKS_PER_DOC + i) as u64)))
            .collect();
        idx.upsert_doc(doc_id, &items).unwrap();
    }
    println!("build: {:?} ({} chunks)", t_build.elapsed(), DOCS * CHUNKS_PER_DOC);

    // 查询向量本地预生成（模拟 LRU 命中后的纯本地路径——口径见 A1/§7.4）
    let qv = pseudo_vec(424242);
    let embed = move |_q: &str| -> Result<Vec<f32>, LlmError> { Ok(qv.clone()) };

    let mut times: Vec<u128> = vec![];
    for i in 0..40 {
        let q = format!("{} 性能", topics[i % topics.len()]);
        let t = Instant::now();
        let out = hybrid::search(
            &db, &idx, &embed, &q, SearchMode::Hybrid, &SearchFilters::default(), 20,
        )
        .unwrap();
        times.push(t.elapsed().as_millis());
        assert!(!out.groups.is_empty());
    }
    times.sort_unstable();
    // P95 = 升序第 ceil(0.95n) 个（n=40 → 下标 37）；截断除法会偏到 P97.5（评审修复）
    let p95 = times[(times.len() * 95).div_ceil(100).saturating_sub(1)];
    println!("hybrid 本地路径 times(ms)={times:?} p95={p95}ms");
    assert!(p95 < 300, "M2 出口：本地检索 P95 必须 < 300ms，实测 {p95}ms");
}
