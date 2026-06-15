//! Auto-dream SP-2：手动周期回顾——把滚动窗口内新增文档/会话浓缩成一篇回顾文档。
//! 复用 dream_runs（report_doc_id 指向回顾文档）、LlmTask::Summary、成本护栏 dream_cost_cap。
//! FR-404 天然满足：只 INSERT documents/chunks 与（经 ingest）ai_suggest_tags，绝不改用户标签。
//! 注：本任务仅落 estimate；run_summary/handler/enqueue 在 Task 3 追加（届时补全 imports）。
use crate::app::AppCore;
use crate::db::Db;
use crate::jobs::runner::{Handler, JobCtx};
use crate::jobs::Job;
use crate::llm::{router, ChatMessage, LlmTask};
use crate::settings::Settings;
use anyhow::Result;
use serde::{Deserialize, Serialize};
use std::sync::Arc;

/// 滚动窗口周期。serde 小写上线（"week"/"month"）。
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Period {
    Week,
    Month,
}
impl Period {
    pub(crate) fn days(self) -> i64 {
        match self {
            Period::Week => 7,
            Period::Month => 30,
        }
    }
}

const PER_DOC_CHARS: usize = 200;
const MAX_INPUT_CHARS: usize = 24_000;
const PROMPT_OVERHEAD: i64 = 200;

/// 候选文档紧凑表示。
struct DocRep {
    title: String,
    summary: Option<String>,
    text: Option<String>,
}
impl DocRep {
    /// 单篇喂给 LLM 的紧凑表示：有非空摘要用摘要，否则用正文；统一截断到 PER_DOC_CHARS。
    fn rep(&self) -> String {
        let raw = match self.summary.as_deref() {
            Some(s) if !s.trim().is_empty() => s.trim(),
            _ => self.text.as_deref().unwrap_or_default(),
        };
        format!("「{}」：{}", self.title, crate::ingest::pipeline::head_chars(raw, PER_DOC_CHARS))
    }
}

#[derive(Debug, Serialize, PartialEq)]
pub struct SummaryEstimate {
    pub period: Period,
    pub docs: i64,
    pub est_tokens: i64,
    pub est_cost: Option<f64>,
}

/// 窗口候选：有正文、uploaded_at>=since、且不是既有回顾文档（report_doc_id 反查排除，防递归），按 uploaded_at DESC。
fn eligible_docs(db: &Db, since: i64) -> Result<Vec<DocRep>> {
    db.read(move |c| {
        let mut s = c.prepare(
            "SELECT title, summary, text FROM documents
             WHERE text IS NOT NULL AND uploaded_at >= ?1
               AND id NOT IN (SELECT report_doc_id FROM dream_runs WHERE report_doc_id IS NOT NULL)
             ORDER BY uploaded_at DESC, id DESC",
        )?;
        let v = s
            .query_map([since], |r| {
                Ok(DocRep { title: r.get(0)?, summary: r.get(1)?, text: r.get(2)? })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(v)
    })
}

/// 按字符预算累加 reps；返回 (拼接输入, used, dropped, input_chars)。至少纳入一篇（即便超预算）。
fn build_input(reps: &[DocRep]) -> (String, usize, usize, usize) {
    let mut acc = String::new();
    let mut used = 0usize;
    let mut chars = 0usize;
    for d in reps {
        let line = d.rep();
        let n = line.chars().count();
        if used > 0 && chars + n > MAX_INPUT_CHARS {
            break;
        }
        if !acc.is_empty() {
            acc.push_str("\n\n");
        }
        acc.push_str(&line);
        chars += n;
        used += 1;
    }
    (acc, used, reps.len() - used, chars)
}

/// 估费：窗口文档数、紧凑输入 token 估（中文~1char/token）、费用（summary 绑定模型无定价→None）。
pub fn estimate_summary(db: &Db, period: Period, settings: &Settings) -> Result<SummaryEstimate> {
    let since = crate::jobs::now_ms() - period.days() * 86_400_000;
    let reps = eligible_docs(db, since)?;
    let docs = reps.len() as i64;
    let (_input, _used, _dropped, chars) = build_input(&reps);
    let est_tokens = if docs == 0 { 0 } else { chars as i64 + PROMPT_OVERHEAD };
    let est_cost = settings
        .task_models
        .summary
        .as_ref()
        .and_then(|b| settings.price_table.get(&b.model))
        .map(|p| est_tokens as f64 / 1_000_000.0 * p.prompt_per_1m);
    Ok(SummaryEstimate { period, docs, est_tokens, est_cost })
}

// zh()（Task 2 未定义，因彼时无调用者；此处补上）+ SummaryStats（run 统计）。
impl Period {
    fn zh(self) -> &'static str {
        match self {
            Period::Week => "周",
            Period::Month => "月",
        }
    }
}

#[derive(Debug, Default, PartialEq)]
pub struct SummaryStats {
    pub docs: usize,
    pub used: usize,
    pub dropped: usize,
    pub aborted_at_cap: bool,
    pub doc_id: Option<i64>,
}

/// 一次周期回顾 run：窗口内文档紧凑输入 → 单次 LLM roll-up → 落回顾文档 + 回填 report_doc_id + 入队 ingest。
/// 同步上下文（JobRunner worker）调用；async 测试用 spawn_blocking 包裹。label 由前端按本地时区算好传入。
pub fn run_summary(core: &AppCore, period: Period, label: &str) -> Result<SummaryStats> {
    let run_start = crate::jobs::now_ms();
    let run_id = core.db.write(move |c| {
        c.execute("INSERT INTO dream_runs(started_at, status, kind) VALUES (?1, 'running', 'summary')", [run_start])?;
        Ok(c.last_insert_rowid())
    })?;

    core.dream_cancel.store(false, std::sync::atomic::Ordering::Relaxed);
    // resolve summary 一次（失败 → 记 failed run，返回 Ok 避免 job 重试刷屏）
    let resolved = {
        let s = core.settings.lock().unwrap();
        router::resolve(&s, core.secrets.as_ref(), LlmTask::Summary)
    };
    let resolved = match resolved {
        Ok(r) => r,
        Err(e) => {
            let j = serde_json::json!({ "error": format!("{e:#}") }).to_string();
            crate::dream::finalize(&core.db, run_id, "failed", j, 0.0)?;
            return Ok(SummaryStats::default());
        }
    };
    let cap = core.settings.lock().unwrap().dream_cost_cap;
    let price = core.settings.lock().unwrap().price_table.get(&resolved.model).cloned();

    let since = run_start - period.days() * 86_400_000;
    let reps = eligible_docs(&core.db, since)?;
    let mut stats = SummaryStats { docs: reps.len(), ..Default::default() };

    // 空窗口：记 ok，无产出。
    if reps.is_empty() {
        crate::dream::finalize(&core.db, run_id, "ok", stats_json(&stats), 0.0)?;
        return Ok(stats);
    }

    let (input, used, dropped, chars) = build_input(&reps);
    stats.used = used;
    stats.dropped = dropped;

    // 前置成本护栏：估费 > cap → 中止，不调用 LLM、不产出文档（est_cost=None 无定价不约束）。
    if let Some(p) = &price {
        let est_cost = (chars as i64 + PROMPT_OVERHEAD) as f64 / 1_000_000.0 * p.prompt_per_1m;
        if est_cost > cap {
            stats.aborted_at_cap = true;
            crate::dream::finalize(&core.db, run_id, "partial", stats_json(&stats), 0.0)?;
            return Ok(stats);
        }
    }

    if core.dream_cancel.load(std::sync::atomic::Ordering::Relaxed) {
        stats.aborted_at_cap = true;
        crate::dream::finalize(&core.db, run_id, "partial", stats_json(&stats), 0.0)?;
        return Ok(stats);
    }

    // 单次 roll-up 调用。
    let prompt = build_prompt(period, dropped, &input);
    let raw = match core.llm.chat_once(
        &resolved,
        "periodic_summary",
        &[ChatMessage { role: "user".into(), content: prompt }],
        Some(4096),
    ) {
        Ok(t) if !t.trim().is_empty() => t,
        Ok(_) => {
            fail_run(&core.db, run_id, "摘要模型返回空内容")?;
            return Ok(stats);
        }
        Err(e) => {
            fail_run(&core.db, run_id, &format!("{e:#}"))?;
            return Ok(stats);
        }
    };

    // 落回顾文档（source='note'；无附件 → ingest stage_parse 直通，同归档会话）。
    let title = format!("{}回顾 · {}", period.zh(), label);
    let body = raw.trim().to_string();
    let doc_id = core.db.write(move |c| {
        let t = crate::jobs::now_ms();
        c.execute(
            "INSERT INTO documents(source, title, text, status, uploaded_at, created_at, updated_at)
             VALUES ('note', ?1, ?2, 'queued', ?3, ?3, ?3)",
            rusqlite::params![title, body, t],
        )?;
        Ok(c.last_insert_rowid())
    })?;
    stats.doc_id = Some(doc_id);

    // 回填 report_doc_id。
    core.db.write(move |c| {
        c.execute("UPDATE dream_runs SET report_doc_id=?2 WHERE id=?1", rusqlite::params![run_id, doc_id])?;
        Ok(())
    })?;

    // 入队 ingest（parse 直通 → chunk/fts/embed/tag/summary）。入队失败仅 warn，run 仍 ok。
    if let Err(e) = crate::jobs::enqueue(&core.db, "ingest", &serde_json::json!({ "doc_id": doc_id })) {
        tracing::warn!(doc_id, "周期回顾入队 ingest 失败（回顾仍可读，暂未进索引）: {e:#}");
    }

    let cost = crate::dream::run_cost(&core.db, run_start, "periodic_summary", &price)?;
    crate::dream::finalize(&core.db, run_id, "ok", stats_json(&stats), cost)?;
    Ok(stats)
}

fn stats_json(s: &SummaryStats) -> String {
    serde_json::json!({
        "docs": s.docs, "used": s.used, "dropped": s.dropped,
        "aborted_at_cap": s.aborted_at_cap, "doc_id": s.doc_id,
    })
    .to_string()
}

fn fail_run(db: &Db, run_id: i64, err: &str) -> Result<()> {
    let j = serde_json::json!({ "error": err }).to_string();
    crate::dream::finalize(db, run_id, "failed", j, 0.0)
}

fn build_prompt(period: Period, dropped: usize, input: &str) -> String {
    let extra = if dropped > 0 {
        format!("\n\n（另有 {dropped} 篇较早资料因篇幅未纳入，可在回顾中提示。）")
    } else {
        String::new()
    };
    format!(
        "下面是我过去一{}里新增的资料清单（每条含标题与摘要或片段）。请用中文写一篇结构化的周期回顾：\
开头一句话总览，然后按主题归纳 3–6 条要点、每条注明涉及的资料标题，结尾给出可跟进的方向。\
只输出回顾正文（Markdown），不要解释或代码块标记。\n\n资料清单：\n{}{}",
        period.zh(),
        input,
        extra
    )
}

/// dream_summary job handler：从 payload 取 period + label，跑 run_summary。
pub fn summary_handler(core: Arc<AppCore>) -> Handler {
    Arc::new(move |_ctx: &JobCtx, job: &Job| {
        let j: SummaryJob = serde_json::from_str(&job.payload)?;
        run_summary(&core, j.period, &j.label)?;
        Ok(())
    })
}

#[derive(Serialize, Deserialize)]
struct SummaryJob {
    period: Period,
    label: String,
}

/// 防重入队（kind='dream_summary'）。返回 job id；已有活跃时 None。
pub fn enqueue_summary(db: &Db, period: Period, label: &str) -> Result<Option<i64>> {
    let active: i64 = db.read(|c| {
        Ok(c.query_row(
            "SELECT count(*) FROM jobs WHERE kind='dream_summary' AND status IN ('queued','running')",
            [],
            |r| r.get(0),
        )?)
    })?;
    if active > 0 {
        return Ok(None);
    }
    let payload = serde_json::json!({ "period": period, "label": label });
    Ok(Some(crate::jobs::enqueue(db, "dream_summary", &payload)?))
}
