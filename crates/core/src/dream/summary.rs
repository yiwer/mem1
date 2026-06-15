//! Auto-dream SP-2：手动周期回顾——把滚动窗口内新增文档/会话浓缩成一篇回顾文档。
//! 复用 dream_runs（report_doc_id 指向回顾文档）、LlmTask::Summary、成本护栏 dream_cost_cap。
//! FR-404 天然满足：只 INSERT documents/chunks 与（经 ingest）ai_suggest_tags，绝不改用户标签。
//! 注：本任务仅落 estimate；run_summary/handler/enqueue 在 Task 3 追加（届时补全 imports）。
use crate::db::Db;
use crate::settings::Settings;
use anyhow::Result;
use serde::{Deserialize, Serialize};

/// 滚动窗口周期。serde 小写上线（"week"/"month"）。
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Period {
    Week,
    Month,
}
impl Period {
    fn days(self) -> i64 {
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
