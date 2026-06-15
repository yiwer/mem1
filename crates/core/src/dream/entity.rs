//! Auto-dream SP-4b：逐文档 LLM 抽取概念实体 + 关系 → entities/doc_entities/entity_relations（建议→确认）。
//! 复用 tags 双表模式 + SP-1 run_dream 编排。FR-404：仅 AI 图层，绝不动 origin='user' 或已确认/拒绝行。
use crate::app::AppCore;
use crate::db::Db;
use crate::jobs::runner::{Handler, JobCtx};
use crate::jobs::Job;
use crate::llm::{router, ChatMessage, LlmTask};
use crate::settings::Settings;
use anyhow::Result;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::Arc;

const LLM_INPUT_CHARS: i64 = 3_000;
const PROMPT_OVERHEAD: i64 = 40;

/// LLM 抽取输出（容错解析）。
#[derive(Debug, Deserialize, PartialEq)]
pub struct Extracted {
    #[serde(default)]
    pub entities: Vec<ExEntity>,
    #[serde(default)]
    pub relations: Vec<ExRel>,
}
#[derive(Debug, Deserialize, PartialEq)]
pub struct ExEntity {
    pub name: String,
    #[serde(default, rename = "type")]
    pub entity_type: Option<String>,
}
#[derive(Debug, Deserialize, PartialEq)]
pub struct ExRel {
    pub src: String,
    pub dst: String,
    pub relation: String,
}

/// 剥 ```json 围栏 + 截取首个 {..最后一个} → serde 解析。坏/空 → None。
pub fn parse_extracted(raw: &str) -> Option<Extracted> {
    let s = raw.trim();
    let start = s.find('{')?;
    let end = s.rfind('}')?;
    if end <= start {
        return None;
    }
    serde_json::from_str::<Extracted>(&s[start..=end]).ok()
}

#[derive(Debug, Serialize, PartialEq)]
pub struct EntityEstimate {
    pub docs: i64,
    pub est_tokens: i64,
    pub est_cost: Option<f64>,
}

/// 估费：缺口文档数（有正文且无 confirmed/suggested 实体行）、token 估、费用（按 Tagging 绑定模型定价）。
pub fn entity_estimate(db: &Db, settings: &Settings) -> Result<EntityEstimate> {
    let (docs, est_tokens): (i64, i64) = db.read(|c| {
        Ok(c.query_row(
            "SELECT count(*), COALESCE(SUM(MIN(length(text), ?1) + ?2), 0)
             FROM documents d WHERE d.text IS NOT NULL
             AND NOT EXISTS (SELECT 1 FROM doc_entities de
                             WHERE de.doc_id = d.id AND de.status IN ('confirmed','suggested'))",
            [LLM_INPUT_CHARS, PROMPT_OVERHEAD],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?)
    })?;
    let est_cost = settings
        .task_models
        .tagging
        .as_ref()
        .and_then(|b| settings.price_table.get(&b.model))
        .map(|p| est_tokens as f64 / 1_000_000.0 * p.prompt_per_1m);
    Ok(EntityEstimate { docs, est_tokens, est_cost })
}

// ─── run_entity 编排 ─────────────────────────────────────────────────────────

#[derive(Debug, Default, PartialEq)]
pub struct EntityStats {
    pub processed: usize,
    pub entities: usize,
    pub relations: usize,
    pub docs_with: usize,
    pub aborted_at_cap: bool,
}

/// 缺口文档：有正文且无 confirmed/suggested 实体行（rejected-only 仍纳入），按 id。
fn eligible_doc_ids(db: &Db) -> Result<Vec<i64>> {
    db.read(|c| {
        let mut s = c.prepare(
            "SELECT id FROM documents d WHERE d.text IS NOT NULL
             AND NOT EXISTS (SELECT 1 FROM doc_entities de
                             WHERE de.doc_id = d.id AND de.status IN ('confirmed','suggested'))
             ORDER BY id",
        )?;
        Ok(s.query_map([], |r| r.get(0))?.collect::<rusqlite::Result<Vec<i64>>>()?)
    })
}

/// 抽取单文档并落库（一写事务）。返回 (新增实体提及数, 新增关系数)。
fn extract_doc(
    core: &AppCore,
    resolved: &router::Resolved,
    run_id: i64,
    doc_id: i64,
    text: &str,
) -> Result<(usize, usize)> {
    let prompt = format!(
        "从以下内容提取概念实体（每个含 name 与 type，type 如 人物/组织/概念/项目）及实体间有向关系，\
输出 JSON：{{\"entities\":[{{\"name\":\"..\",\"type\":\"..\"}}],\"relations\":[{{\"src\":\"..\",\"dst\":\"..\",\"relation\":\"..\"}}]}}，\
relation 用简短中文动词短语，src/dst 必须是 entities 里的 name。只输出 JSON，不要解释或代码块标记。\n\n内容：\n{}",
        crate::ingest::pipeline::head_chars(text, 3000)
    );
    let raw = match core.llm.chat_once(
        resolved,
        "entity",
        &[ChatMessage { role: "user".into(), content: prompt }],
        Some(4096),
    ) {
        Ok(t) => t,
        Err(e) => {
            tracing::warn!(doc_id, "实体抽取 LLM 失败（跳过）: {e:#}");
            return Ok((0, 0));
        }
    };
    let Some(ex) = parse_extracted(&raw) else {
        tracing::warn!(doc_id, "实体抽取解析失败（跳过）");
        return Ok((0, 0));
    };
    let now = crate::jobs::now_ms();
    core.db.write(move |c| {
        let tx = c.transaction()?;
        // 实体：trim 非空 → INSERT OR IGNORE entities → SELECT id。
        let mut name_to_id: HashMap<String, i64> = HashMap::new();
        let mut ents = 0usize;
        for e in &ex.entities {
            let name = e.name.trim();
            if name.is_empty() {
                continue;
            }
            tx.execute(
                "INSERT OR IGNORE INTO entities(name, entity_type, created_at) VALUES (?1, ?2, ?3)",
                rusqlite::params![name, e.entity_type.as_deref(), now],
            )?;
            let eid: i64 =
                tx.query_row("SELECT id FROM entities WHERE name=?1", [name], |r| r.get(0))?;
            name_to_id.insert(name.to_string(), eid);
            ents += tx.execute(
                "INSERT OR IGNORE INTO doc_entities(doc_id, entity_id, origin, status, run_id, created_at)
                 VALUES (?1, ?2, 'ai', 'suggested', ?3, ?4)",
                rusqlite::params![doc_id, eid, run_id, now],
            )?;
        }
        // 关系：两端必须在本次实体集内（否则丢弃悬空关系）。
        let mut rels = 0usize;
        for r in &ex.relations {
            let (src, dst, rel) = (r.src.trim(), r.dst.trim(), r.relation.trim());
            if rel.is_empty() {
                continue;
            }
            let (Some(&sid), Some(&did)) = (name_to_id.get(src), name_to_id.get(dst)) else {
                continue;
            };
            rels += tx.execute(
                "INSERT OR IGNORE INTO entity_relations(src_entity_id, dst_entity_id, relation, origin, status, doc_id, run_id, created_at)
                 VALUES (?1, ?2, ?3, 'ai', 'suggested', ?4, ?5, ?6)",
                rusqlite::params![sid, did, rel, doc_id, run_id, now],
            )?;
        }
        tx.commit()?;
        Ok((ents, rels))
    })
}

/// 一次实体抽取 run：缺口文档逐篇 LLM 抽取实体+关系，成本护栏边界兜底，记 dream_runs(kind='entity')。
pub fn run_entity(core: &AppCore) -> Result<EntityStats> {
    let run_start = crate::jobs::now_ms();
    let run_id = core.db.write(move |c| {
        c.execute(
            "INSERT INTO dream_runs(started_at, status, kind) VALUES (?1, 'running', 'entity')",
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
            return Ok(EntityStats::default());
        }
    };
    let cap = core.settings.lock().unwrap().dream_cost_cap;
    let price = core.settings.lock().unwrap().price_table.get(&resolved.model).cloned();

    let ids = eligible_doc_ids(&core.db)?;
    let mut stats = EntityStats::default();
    for id in ids {
        let text: Option<String> = core.db.read(move |c| {
            use rusqlite::OptionalExtension;
            Ok(c.query_row("SELECT text FROM documents WHERE id=?1", [id], |r| r.get(0))
                .optional()?)
        })?;
        let Some(text) = text else { continue };
        stats.processed += 1;
        match extract_doc(core, &resolved, run_id, id, &text) {
            Ok((e, r)) => {
                stats.entities += e;
                stats.relations += r;
                if e > 0 || r > 0 {
                    stats.docs_with += 1;
                }
            }
            Err(e) => tracing::warn!(doc_id = id, "实体抽取落库失败（跳过）: {e:#}"),
        }
        if crate::dream::run_cost(&core.db, run_start, "entity", &price)? > cap {
            stats.aborted_at_cap = true;
            break;
        }
    }

    let cost = crate::dream::run_cost(&core.db, run_start, "entity", &price)?;
    let stats_json = serde_json::json!({
        "processed": stats.processed, "entities": stats.entities, "relations": stats.relations,
        "docs_with": stats.docs_with, "aborted_at_cap": stats.aborted_at_cap,
    })
    .to_string();
    let status = if stats.aborted_at_cap { "partial" } else { "ok" };
    crate::dream::finalize(&core.db, run_id, status, stats_json, cost)?;
    Ok(stats)
}

/// entity job handler（kind = "entity"）：需完整 core 跑 LLM。
pub fn entity_handler(core: Arc<AppCore>) -> Handler {
    Arc::new(move |_ctx: &JobCtx, _job: &Job| {
        run_entity(&core)?;
        Ok(())
    })
}

/// 防重入队（kind='entity'）。返回 job id；已有活跃时 None。
pub fn enqueue_entity(db: &Db) -> Result<Option<i64>> {
    let active: i64 = db.read(|c| {
        Ok(c.query_row(
            "SELECT count(*) FROM jobs WHERE kind='entity' AND status IN ('queued','running')",
            [],
            |r| r.get(0),
        )?)
    })?;
    if active > 0 {
        return Ok(None);
    }
    Ok(Some(crate::jobs::enqueue(db, "entity", &serde_json::json!({}))?))
}
