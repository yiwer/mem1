//! Auto-dream SP-4c：向量预筛同主题文档对 → 逐对 LLM 判矛盾 → contradictions（建议→忽略）。
//! 复用 SP-4a dedup 质心预筛 + SP-4b entity 逐项 LLM 编排。
//! FR-404：仅写自己的 AI 层表 contradictions，绝不碰 documents/doc_tags/用户数据。
//! 省钱：判过的对落库记账，candidate_pairs 排除已判对，每对一生只判一次。
use crate::app::AppCore;
use crate::db::Db;
use crate::jobs::runner::{Handler, JobCtx};
use crate::jobs::Job;
use crate::llm::{router, ChatMessage, LlmTask};
use crate::settings::Settings;
use anyhow::Result;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::sync::Arc;

/// 同主题阈值：质心余弦 ≥ 此值视为候选对（比 dedup 0.92 低——矛盾只需同主题）。
pub const CONTRA_TAU: f32 = 0.80;
const CONTRA_INPUT_CHARS: usize = 1500;
const PROMPT_OVERHEAD: i64 = 40;

/// LLM 矛盾判定输出（容错解析）。
#[derive(Debug, Deserialize, PartialEq)]
pub struct Verdict {
    #[serde(default)]
    pub contradicts: bool,
    #[serde(default)]
    pub confidence: f64,
    #[serde(default)]
    pub summary: String,
}

/// 剥 ```json 围栏 + 截取首个 {..最后一个} → serde 解析。坏/空 → None。
pub fn parse_verdict(raw: &str) -> Option<Verdict> {
    let s = raw.trim();
    let start = s.find('{')?;
    let end = s.rfind('}')?;
    if end <= start {
        return None;
    }
    serde_json::from_str::<Verdict>(&s[start..=end]).ok()
}

/// 候选对：质心余弦 ≥ CONTRA_TAU 的规范对 (a<b)，排除已在 contradictions 表的对（任何 status），按相似度降序。
pub fn candidate_pairs(db: &Db) -> Result<Vec<(i64, i64, f64)>> {
    let centroids = crate::graph::build::doc_centroids(db)?;
    let mut pairs = crate::graph::build::similar_edges(&centroids, usize::MAX, CONTRA_TAU);
    let judged: HashSet<(i64, i64)> = db.read(|c| {
        let mut s = c.prepare("SELECT doc_a, doc_b FROM contradictions")?;
        Ok(s.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?)))?
            .collect::<rusqlite::Result<HashSet<(i64, i64)>>>()?)
    })?;
    pairs.retain(|(a, b, _)| !judged.contains(&(*a, *b)));
    pairs.sort_by(|x, y| y.2.partial_cmp(&x.2).unwrap_or(std::cmp::Ordering::Equal));
    Ok(pairs)
}

#[derive(Debug, Serialize, PartialEq)]
pub struct ContradictionEstimate {
    pub pairs: i64,
    pub est_tokens: i64,
    pub est_cost: Option<f64>,
}

/// 估费：未判候选对数、token 估、费用（按 Tagging 绑定模型定价）。
pub fn contradiction_estimate(db: &Db, settings: &Settings) -> Result<ContradictionEstimate> {
    let pairs = candidate_pairs(db)?.len() as i64;
    let est_tokens = pairs * (2 * CONTRA_INPUT_CHARS as i64 + PROMPT_OVERHEAD);
    let est_cost = settings
        .task_models
        .tagging
        .as_ref()
        .and_then(|b| settings.price_table.get(&b.model))
        .map(|p| est_tokens as f64 / 1_000_000.0 * p.prompt_per_1m);
    Ok(ContradictionEstimate { pairs, est_tokens, est_cost })
}

// ─── run_contradiction 编排 ───────────────────────────────────────────────────

/// 每 run 最多判定的对数（即便未超 cap 也兜底；剩余候选下次 run 继续）。
const MAX_PAIRS_PER_RUN: usize = 200;

#[derive(Debug, Default, PartialEq)]
pub struct ContradictionStats {
    pub pairs_judged: usize,
    pub found: usize,
    pub aborted_at_cap: bool,
}

fn load_text(db: &Db, id: i64) -> Result<Option<String>> {
    db.read(move |c| {
        use rusqlite::OptionalExtension;
        Ok(c.query_row("SELECT text FROM documents WHERE id=?1", [id], |r| r.get(0)).optional()?)
    })
}

/// 判定单对并落库（先 chat_once 再单写，绝不在 db.write 内调 LLM）。
/// 返回 Some(contradicts) 已判+落库；None 跳过（LLM/解析失败）。
fn judge_pair(
    core: &AppCore,
    resolved: &router::Resolved,
    run_id: i64,
    a: i64,
    b: i64,
    text_a: &str,
    text_b: &str,
) -> Result<Option<bool>> {
    let prompt = format!(
        "判断以下两篇内容是否表达【相互矛盾的观点/结论】（仅措辞不同不算矛盾）。\
输出 JSON：{{\"contradicts\":true/false,\"confidence\":0~1,\"summary\":\"一句话说明冲突点；不矛盾留空\"}}。只输出 JSON，不要解释或代码块标记。\n\n【内容A】\n{}\n\n【内容B】\n{}",
        crate::ingest::pipeline::head_chars(text_a, CONTRA_INPUT_CHARS),
        crate::ingest::pipeline::head_chars(text_b, CONTRA_INPUT_CHARS),
    );
    // chat_once 必须在 db.write 之外（单写 actor 死锁红线）
    let raw = match core.llm.chat_once(
        resolved,
        "contradiction",
        &[ChatMessage { role: "user".into(), content: prompt }],
        Some(512),
    ) {
        Ok(t) => t,
        Err(e) => {
            tracing::warn!(a, b, "矛盾判定 LLM 失败（跳过）: {e:#}");
            return Ok(None);
        }
    };
    let Some(v) = parse_verdict(&raw) else {
        tracing::warn!(a, b, "矛盾判定解析失败（跳过）");
        return Ok(None);
    };
    let now = crate::jobs::now_ms();
    let status = if v.contradicts { "suggested" } else { "none" };
    core.db.write(move |c| {
        c.execute(
            "INSERT OR IGNORE INTO contradictions(doc_a, doc_b, status, confidence, summary, run_id, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            rusqlite::params![a, b, status, v.confidence, v.summary, run_id, now],
        )?;
        Ok(())
    })?;
    Ok(Some(v.contradicts))
}

/// 一次矛盾检测 run：候选对逐对 LLM 判定，成本护栏 + 配对上限兜底，记 dream_runs(kind='contradiction')。
pub fn run_contradiction(core: &AppCore) -> Result<ContradictionStats> {
    let run_start = crate::jobs::now_ms();
    let run_id = core.db.write(move |c| {
        c.execute(
            "INSERT INTO dream_runs(started_at, status, kind) VALUES (?1, 'running', 'contradiction')",
            [run_start],
        )?;
        Ok(c.last_insert_rowid())
    })?;

    let resolved = {
        let s = core.settings.lock().unwrap();
        router::resolve(&s, core.secrets.as_ref(), LlmTask::Tagging)
    };
    let resolved = match resolved {
        Ok(r) => r,
        Err(e) => {
            let j = serde_json::json!({ "error": format!("{e:#}") }).to_string();
            crate::dream::finalize(&core.db, run_id, "failed", j, 0.0)?;
            return Ok(ContradictionStats::default());
        }
    };
    let cap = core.settings.lock().unwrap().dream_cost_cap;
    let price = core.settings.lock().unwrap().price_table.get(&resolved.model).cloned();

    let pairs = candidate_pairs(&core.db)?;
    let mut stats = ContradictionStats::default();
    for (a, b, _sim) in pairs {
        let (Some(ta), Some(tb)) = (load_text(&core.db, a)?, load_text(&core.db, b)?) else {
            continue;
        };
        // 单对落库失败也只 warn 跳过（与 run_entity 一致），不让整个 run 中断、留悬挂 'running'。
        match judge_pair(core, &resolved, run_id, a, b, &ta, &tb) {
            Ok(Some(contradicts)) => {
                stats.pairs_judged += 1;
                if contradicts {
                    stats.found += 1;
                }
            }
            Ok(None) => {}
            Err(e) => tracing::warn!(a, b, "矛盾判定落库失败（跳过）: {e:#}"),
        }
        if crate::dream::run_cost(&core.db, run_start, "contradiction", &price)? > cap {
            stats.aborted_at_cap = true;
            break;
        }
        if stats.pairs_judged >= MAX_PAIRS_PER_RUN {
            break;
        }
    }

    let cost = crate::dream::run_cost(&core.db, run_start, "contradiction", &price)?;
    let stats_json = serde_json::json!({
        "pairs_judged": stats.pairs_judged,
        "found": stats.found,
        "aborted_at_cap": stats.aborted_at_cap,
    })
    .to_string();
    let status = if stats.aborted_at_cap { "partial" } else { "ok" };
    crate::dream::finalize(&core.db, run_id, status, stats_json, cost)?;
    Ok(stats)
}

/// contradiction job handler（kind = "contradiction"）：需完整 core 跑 LLM（镜像 entity_handler）。
pub fn contradiction_handler(core: Arc<AppCore>) -> Handler {
    Arc::new(move |_ctx: &JobCtx, _job: &Job| {
        run_contradiction(&core)?;
        Ok(())
    })
}

#[derive(Debug, Serialize)]
pub struct ContradictionPair {
    pub id: i64,
    pub doc_a: i64,
    pub title_a: String,
    pub doc_b: i64,
    pub title_b: String,
    pub confidence: Option<f64>,
    pub summary: Option<String>,
}

/// 待处理（suggested）的疑似矛盾对，关联两篇标题，按置信度降序。'none'/'dismissed' 不列。
pub fn list_contradictions(db: &Db, limit: u32) -> Result<Vec<ContradictionPair>> {
    let limit = limit.min(500);
    db.read(move |c| {
        let mut s = c.prepare(
            "SELECT k.id, k.doc_a, da.title, k.doc_b, dbb.title, k.confidence, k.summary
             FROM contradictions k
             JOIN documents da ON da.id = k.doc_a
             JOIN documents dbb ON dbb.id = k.doc_b
             WHERE k.status='suggested'
             ORDER BY k.confidence DESC, k.id LIMIT ?1",
        )?;
        let rows = s
            .query_map([limit], |r| {
                Ok(ContradictionPair {
                    id: r.get(0)?,
                    doc_a: r.get(1)?,
                    title_a: r.get(2)?,
                    doc_b: r.get(3)?,
                    title_b: r.get(4)?,
                    confidence: r.get(5)?,
                    summary: r.get(6)?,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    })
}

/// 「忽略」一对：suggested → dismissed。返回是否命中（幂等：非 suggested → false）。
pub fn dismiss_contradiction(db: &Db, id: i64) -> Result<bool> {
    db.write(move |c| {
        let n = c.execute(
            "UPDATE contradictions SET status='dismissed' WHERE id=?1 AND status='suggested'",
            [id],
        )?;
        Ok(n > 0)
    })
}

/// 防重入队（kind='contradiction'）。返回 job id；已有活跃时 None。
pub fn enqueue_contradiction(db: &Db) -> Result<Option<i64>> {
    let active: i64 = db.read(|c| {
        Ok(c.query_row(
            "SELECT count(*) FROM jobs WHERE kind='contradiction' AND status IN ('queued','running')",
            [],
            |r| r.get(0),
        )?)
    })?;
    if active > 0 {
        return Ok(None);
    }
    Ok(Some(crate::jobs::enqueue(db, "contradiction", &serde_json::json!({}))?))
}
