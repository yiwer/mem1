//! RAG 问答（§8）：上下文构建（[S#] 协议）、提示词、流式编排（answer_stream 在本文件下方）。

use super::fts::{ChunkHit, SearchFilters};
use super::hybrid;
use crate::app::AppCore;
use crate::llm::{router, ChatMessage, LlmTask};
use anyhow::Result;
use serde::Serialize;

/// 上下文字符预算（§8.1：≤6,000 字符，标量值计数）
pub const CONTEXT_CHAR_BUDGET: usize = 6_000;
/// 入选 chunk 上限（§8.1：hybrid top 10）
pub const TOP_CHUNKS: usize = 10;
const EXCERPT_CHARS: usize = 160;

/// 出处引用（[S#] → 文档定位）。char_start/end 为 chunk 在 documents.text
/// 中的标量值区间（A2 口径：跳转详情页原文模式高亮）。
#[derive(Debug, Clone, Serialize)]
pub struct SourceRef {
    pub s_no: usize,
    pub doc_id: i64,
    pub chunk_id: i64,
    pub title: String,
    pub source: String,
    pub uploaded_at: i64,
    pub char_start: i64,
    pub char_end: i64,
    pub excerpt: String,
}

pub(crate) struct BuiltContext {
    pub sources: Vec<SourceRef>,
    pub context_block: String,
}

fn head_chars(s: &str, n: usize) -> String {
    s.chars().take(n).collect()
}

/// 把 ms 时间戳转 UTC 日历日 ISO 串（civil_from_days，Howard Hinnant 算法）。
/// core 无 chrono 依赖——上下文元信息里的「日期」只需日粒度。
pub(crate) fn epoch_ms_to_iso_date(ms: i64) -> String {
    let days = ms.div_euclid(86_400_000);
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    format!("{y:04}-{m:02}-{d:02}")
}

/// [S#] 上下文构建（§8.2）：编号、元信息行、字符预算。
/// 预算规则：逐块累加，放不下即停（至少保 1 块——首块超预算则按字符截断）。
pub(crate) fn build_context(hits: &[ChunkHit], char_budget: usize) -> BuiltContext {
    let mut sources = Vec::new();
    let mut ctx = String::new();
    let mut used = 0usize;
    for (i, h) in hits.iter().enumerate() {
        let s_no = i + 1;
        let head = format!(
            "[S{s_no}] 《{}》（{} · {}）\n",
            h.title,
            h.source,
            epoch_ms_to_iso_date(h.uploaded_at)
        );
        let head_len = head.chars().count();
        let text_len = h.text.chars().count();
        let sep = 2; // "\n\n"
        let block_text = if sources.is_empty() && head_len + text_len + sep > char_budget {
            // 首块独自超预算：截断正文保住至少一条资料
            head_chars(&h.text, char_budget.saturating_sub(head_len + sep))
        } else if used + head_len + text_len + sep > char_budget {
            break;
        } else {
            h.text.clone()
        };
        used += head_len + block_text.chars().count() + sep;
        ctx.push_str(&head);
        ctx.push_str(&block_text);
        ctx.push_str("\n\n");
        sources.push(SourceRef {
            s_no,
            doc_id: h.doc_id,
            chunk_id: h.chunk_id,
            title: h.title.clone(),
            source: h.source.clone(),
            uploaded_at: h.uploaded_at,
            char_start: h.char_start,
            char_end: h.char_end,
            excerpt: head_chars(&h.text, EXCERPT_CHARS),
        });
    }
    BuiltContext { sources, context_block: ctx }
}

/// 提示词（§8.2）：仅依据资料、逐句标 [S#]、不足则「（推断）」开头。
pub(crate) fn build_messages(question: &str, context_block: &str) -> Vec<ChatMessage> {
    let system = "你是个人知识库助手。严格遵守：\
1) 仅依据下方提供的资料回答，不得编造资料中不存在的内容；\
2) 每个论断句句末标注其来源编号，格式如 [S1]，可标多个如 [S1][S3]；\
3) 资料不足以支撑、但你认为值得补充的内容，必须以「（推断）」开头；\
4) 若资料完全无法回答问题，直接说明资料不足；\
5) 用与问题相同的语言回答。";
    vec![
        ChatMessage { role: "system".into(), content: system.into() },
        ChatMessage {
            role: "user".into(),
            content: format!("资料：\n\n{context_block}问题：{question}"),
        },
    ]
}

/// 问答流事件（src-tauri 经 Channel 原样透传，§4.2 DTO 在 core 定义）。
/// 方案 A（serde tag="kind"）：struct 变体保证 tag + 字段可平铺序列化。
/// 精确形状：{"kind":"sources","sources":[...]} / {"kind":"delta","text":"..."} /
///           {"kind":"done",...} / {"kind":"error",...}
#[derive(Debug, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum QaEvent {
    Sources { sources: Vec<SourceRef> },
    Delta { text: String },
    Done { degraded_to_keyword: bool, model: String },
    Error { message: String },
}

/// 流式问答编排（§8.1）。事件序：Sources → Delta* → (Done | Error)。
/// 配置类失败（离线/未绑定 qa）以 Error 事件呈现并返回 Ok——
/// UI 在对话流里展示，不走 invoke 错误通道（口径：单一呈现路径）。
/// on_event 返回 false → 尽快中止。注意：Tauri Channel 消费方在 webview
/// 刷新/导航后 send 仍 Ok（事件循环静默丢弃，评审实证）——false 实际只在
/// app 退出等通道真失效时出现，不能依赖它做页面级取消。
/// 问题长度护栏：上下文有 6000 预算，问题本身也不该无界（极端长问题徒增 token 成本）
const QUESTION_CHAR_CAP: usize = 2_000;

pub fn answer_stream(
    core: &AppCore,
    question: &str,
    filters: &SearchFilters,
    on_event: &mut dyn FnMut(QaEvent) -> bool,
) -> Result<()> {
    let question = &head_chars(question.trim(), QUESTION_CHAR_CAP);
    // qa 绑定 / 离线闸门（块作用域：锁不跨网络）
    let resolved = {
        let settings = core.settings.lock().unwrap();
        match router::resolve(&settings, core.secrets.as_ref(), LlmTask::Qa) {
            Ok(r) => r,
            Err(e) => {
                on_event(QaEvent::Error { message: e.to_string() });
                return Ok(());
            }
        }
    };

    // 查询向量化闭包：embed 绑定独立 resolve；失败 → fused_top_chunks 内部降级关键词。
    // LRU 键 = 模型|维度|查询——维度入键是自强制失效：同模型改维后旧缓存向量
    // 若复用会在 vec0 KNN 硬报 Dimension mismatch（评审实证），键失配天然杜绝
    let embed = |q: &str| -> std::result::Result<Vec<f32>, crate::llm::LlmError> {
        let (r, dim) = {
            let settings = core.settings.lock().unwrap();
            let r = router::resolve(&settings, core.secrets.as_ref(), LlmTask::Embed)?;
            (r, settings.embedding_dim)
        };
        let key = format!("{}|{dim}|{q}", r.model);
        if let Some(v) = core.query_cache.get(&key) {
            return Ok(v);
        }
        let v = core
            .llm
            .embed(&r, &[q.to_string()])?
            .into_iter()
            .next()
            .ok_or_else(|| crate::llm::LlmError::Decode("空向量".into()))?;
        core.query_cache.put(key, v.clone());
        Ok(v)
    };

    let (hits, degraded) = hybrid::fused_top_chunks(
        &core.db,
        core.vec_index.as_ref(),
        &embed,
        question,
        filters,
        TOP_CHUNKS,
    )?;
    let built = build_context(&hits, CONTEXT_CHAR_BUDGET);
    if !on_event(QaEvent::Sources { sources: built.sources.clone() }) {
        return Ok(());
    }
    // 零命中短路（实装口径）：不调 LLM，直接给出诚实回复
    if built.sources.is_empty() {
        on_event(QaEvent::Delta {
            text: "知识库中未找到与该问题相关的资料。请先导入相关文档，或换一种问法。".into(),
        });
        on_event(QaEvent::Done { degraded_to_keyword: degraded, model: resolved.model.clone() });
        return Ok(());
    }

    let messages = build_messages(question, &built.context_block);
    match core.llm.chat_stream(&resolved, "qa", &messages, Some(0.2), &mut |d| {
        on_event(QaEvent::Delta { text: d.to_string() })
    }) {
        Ok(_full) => {
            on_event(QaEvent::Done {
                degraded_to_keyword: degraded,
                model: resolved.model.clone(),
            });
        }
        Err(e) => {
            // 已流出的部分文本由 UI 保留；错误追加呈现
            on_event(QaEvent::Error { message: e.to_string() });
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hit(chunk_id: i64, doc_id: i64, text: &str) -> ChunkHit {
        ChunkHit {
            chunk_id,
            doc_id,
            text: text.into(),
            char_start: 0,
            char_end: text.chars().count() as i64,
            score: 0.0,
            title: format!("文{doc_id}"),
            source: "upload".into(),
            uploaded_at: 1_762_000_000_000, // 2025-11-01 前后
        }
    }

    #[test]
    fn numbering_is_sequential_and_metadata_present() {
        let hits = vec![hit(11, 1, "甲内容"), hit(22, 2, "乙内容")];
        let b = build_context(&hits, 6_000);
        assert_eq!(b.sources.len(), 2);
        assert_eq!(b.sources[0].s_no, 1);
        assert_eq!(b.sources[1].s_no, 2);
        assert!(b.context_block.starts_with("[S1] 《文1》（upload · "));
        assert!(b.context_block.contains("[S2] 《文2》"));
        assert!(b.context_block.contains("甲内容"));
    }

    #[test]
    fn budget_stops_adding_blocks() {
        let big = "字".repeat(100);
        let hits: Vec<ChunkHit> = (0..10).map(|i| hit(i, i, &big)).collect();
        // 每块 head ~20 + 100 + 2 ≈ 122 字符 → 预算 300 只装得下 2 块
        let b = build_context(&hits, 300);
        assert_eq!(b.sources.len(), 2, "预算应在第三块前截停");
    }

    #[test]
    fn oversized_first_block_is_truncated_not_dropped() {
        let huge = "长".repeat(9_000);
        let b = build_context(&[hit(1, 1, &huge)], 6_000);
        assert_eq!(b.sources.len(), 1, "首块必须保留");
        assert!(b.context_block.chars().count() <= 6_000);
    }

    #[test]
    fn excerpt_is_char_truncated_chinese_safe() {
        let long = "中".repeat(500);
        let b = build_context(&[hit(1, 1, &long)], 6_000);
        assert_eq!(b.sources[0].excerpt.chars().count(), 160);
    }

    #[test]
    fn epoch_date_known_value() {
        assert_eq!(epoch_ms_to_iso_date(0), "1970-01-01");
        assert_eq!(epoch_ms_to_iso_date(1_700_000_000_000), "2023-11-14");
    }

    /// serde 形状钉：方案 A struct 变体 + tag="kind" 产出精确 JSON（防未来 enum 变体漂移）。
    #[test]
    fn qa_event_serde_shape_method_a() {
        let delta = QaEvent::Delta { text: "x".into() };
        let s = serde_json::to_string(&delta).unwrap();
        assert_eq!(s, r#"{"kind":"delta","text":"x"}"#, "Delta 形状必须精确匹配");

        let src = SourceRef {
            s_no: 1,
            doc_id: 42,
            chunk_id: 7,
            title: "T".into(),
            source: "upload".into(),
            uploaded_at: 0,
            char_start: 0,
            char_end: 5,
            excerpt: "ex".into(),
        };
        let sources_ev = QaEvent::Sources { sources: vec![src] };
        let s2 = serde_json::to_string(&sources_ev).unwrap();
        assert!(
            s2.starts_with(r#"{"kind":"sources","sources":["#),
            "Sources 形状应以 {{\"kind\":\"sources\",\"sources\":[  开头，实际: {s2}"
        );
    }
}
