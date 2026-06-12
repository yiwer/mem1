//! 会话归档（F2 / FR-204/205）：upsert 合并（§10.4）+ 转写渲染（§6.3 会话类文档）。
//! MCP server 与 P1 JSONL 导入共用本入口，无旁路。

use crate::db::Db;
use crate::jobs;
use anyhow::Result;
use serde::Deserialize;

const ALLOWED_SOURCES: [&str; 2] = ["claude_desktop", "claude_code"];

#[derive(Debug, Clone, Deserialize)]
pub struct ConvMessage {
    pub external_id: Option<String>,
    pub role: String,
    pub content: String,
    pub ts_ms: Option<i64>,
}

#[derive(Debug, Clone)]
pub struct UpsertRequest {
    pub source: String,
    pub external_id: String,
    pub title: Option<String>,
    pub messages: Vec<ConvMessage>,
    pub tags: Vec<String>,
}

#[derive(Debug)]
pub struct UpsertResult {
    pub conversation_id: i64,
    pub document_id: i64,
    pub new_messages: usize,
    pub total_messages: i64,
    pub title: String,
    pub reingest_enqueued: bool,
}

/// 转写渲染（§6.3）：`【用户】\n内容\n\n【Claude】\n内容\n\n…`。
/// system/tool 角色标【系统】/【工具】——P0 全量入文（检索价值优先，不丢上下文）。
pub fn render_transcript(msgs: &[(String, String)]) -> String {
    let mut out = String::new();
    for (role, content) in msgs {
        let label = match role.as_str() {
            "user" => "【用户】",
            "assistant" => "【Claude】",
            "system" => "【系统】",
            _ => "【工具】",
        };
        out.push_str(label);
        out.push('\n');
        out.push_str(content);
        out.push_str("\n\n");
    }
    out
}

/// dedup_key（§10.4）：外部 id 优先；否则 blake3(role + content + 分钟桶)。
fn dedup_key(m: &ConvMessage) -> String {
    if let Some(id) = &m.external_id
        && !id.trim().is_empty()
    {
        return format!("ext:{}", id.trim());
    }
    let bucket = m.ts_ms.map(|t| t.div_euclid(60_000)).unwrap_or(0);
    let mut h = blake3::Hasher::new();
    h.update(m.role.as_bytes());
    h.update(b"\x00");
    h.update(m.content.as_bytes());
    h.update(b"\x00");
    h.update(bucket.to_le_bytes().as_slice());
    format!("h:{}", h.finalize().to_hex())
}

/// §10.4 upsert：单写事务内 conv 取/建 → dedup 合并 → 新>0 则重渲染覆写 text；
/// 事务提交后（锁外）入队重摄取 + 写 AI 建议标签。
pub fn upsert_conversation(db: &Db, req: UpsertRequest) -> Result<UpsertResult> {
    anyhow::ensure!(
        ALLOWED_SOURCES.contains(&req.source.as_str()),
        "不支持的会话来源: {}（可选 claude_desktop/claude_code）",
        req.source
    );
    anyhow::ensure!(!req.external_id.trim().is_empty(), "conversation_id 不能为空");
    anyhow::ensure!(!req.messages.is_empty(), "messages 不能为空");

    let req2 = req.clone();
    let out = db.write(move |c| {
        let now = jobs::now_ms();
        let tx = c.transaction()?;

        // conversations 取或建
        use rusqlite::OptionalExtension as _;
        let conv_id: i64 = match tx
            .query_row(
                "SELECT id FROM conversations WHERE source=?1 AND external_id=?2",
                rusqlite::params![req2.source, req2.external_id],
                |r| r.get(0),
            )
            .optional()?
        {
            Some(id) => id,
            None => {
                tx.execute(
                    "INSERT INTO conversations(source, external_id, title, created_at)
                     VALUES (?1, ?2, ?3, ?4)",
                    rusqlite::params![req2.source, req2.external_id, req2.title, now],
                )?;
                tx.last_insert_rowid()
            }
        };

        // 文档行取或建（同会话恒一篇文档）
        let doc_id: i64 = match tx
            .query_row(
                "SELECT id FROM documents WHERE conversation_id=?1",
                [conv_id],
                |r| r.get(0),
            )
            .optional()?
        {
            Some(id) => id,
            None => {
                let title = req2
                    .title
                    .clone()
                    .filter(|t| !t.trim().is_empty())
                    .unwrap_or_else(|| format!("会话 {}", req2.external_id));
                tx.execute(
                    "INSERT INTO documents(source, title, status, uploaded_at, conversation_id,
                                           created_at, updated_at)
                     VALUES (?1, ?2, 'queued', ?3, ?4, ?3, ?3)",
                    rusqlite::params![req2.source, title, now, conv_id],
                )?;
                tx.last_insert_rowid()
            }
        };

        // dedup 合并。existing 必须随批内插入同步更新（mut + insert）：
        // 同一请求里两条同 key 消息（同分钟重复内容/重叠重发）若只查库不记账，
        // 第二条会撞 UNIQUE(conversation_id, dedup_key) 使整单回滚（评审实证修复）
        let mut existing: std::collections::HashSet<String> = {
            let mut st = tx.prepare("SELECT dedup_key FROM messages WHERE conversation_id=?1")?;
            st.query_map([conv_id], |r| r.get::<_, String>(0))?
                .collect::<std::result::Result<_, _>>()?
        };
        let mut next_seq: i64 = tx.query_row(
            "SELECT COALESCE(MAX(seq)+1, 0) FROM messages WHERE conversation_id=?1",
            [conv_id],
            |r| r.get(0),
        )?;
        let mut inserted = 0usize;
        for m in &req2.messages {
            let key = dedup_key(m);
            if !existing.insert(key.clone()) {
                continue; // 库内已有或本批前文已插
            }
            tx.execute(
                "INSERT INTO messages(conversation_id, seq, role, content, ts, dedup_key)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                rusqlite::params![conv_id, next_seq, m.role, m.content, m.ts_ms, key],
            )?;
            next_seq += 1;
            inserted += 1;
        }

        // 标题更新（仅提供非空时）
        if let Some(t) = req2.title.as_deref().map(str::trim).filter(|t| !t.is_empty()) {
            tx.execute(
                "UPDATE conversations SET title=?2 WHERE id=?1",
                rusqlite::params![conv_id, t],
            )?;
            tx.execute(
                "UPDATE documents SET title=?2, updated_at=?3 WHERE id=?1",
                rusqlite::params![doc_id, t, now],
            )?;
        }

        // 新消息 → 全量重渲染转写覆写 text（§6.5 前半；重摄取入队在锁外）
        if inserted > 0 {
            let msgs: Vec<(String, String)> = {
                let mut st = tx.prepare(
                    "SELECT role, content FROM messages WHERE conversation_id=?1 ORDER BY seq",
                )?;
                st.query_map([conv_id], |r| Ok((r.get(0)?, r.get(1)?)))?
                    .collect::<std::result::Result<_, _>>()?
            };
            let text = render_transcript(&msgs);
            tx.execute(
                "UPDATE documents SET text=?2, updated_at=?3 WHERE id=?1",
                rusqlite::params![doc_id, text, now],
            )?;
        }
        tx.execute(
            "UPDATE conversations SET last_synced_at=?2 WHERE id=?1",
            rusqlite::params![conv_id, now],
        )?;
        let total: i64 = tx.query_row(
            "SELECT count(*) FROM messages WHERE conversation_id=?1",
            [conv_id],
            |r| r.get(0),
        )?;
        let title: String =
            tx.query_row("SELECT title FROM documents WHERE id=?1", [doc_id], |r| r.get(0))?;
        tx.commit()?;
        Ok((conv_id, doc_id, inserted, total, title))
    })?;
    let (conversation_id, document_id, new_messages, total_messages, title) = out;

    // 锁外副作用：标签建议（FR-104 口径）+ 重摄取（§6.5 ——retry 幂等带活跃守卫）。
    // 已知最终一致缺口（评审备忘）：若该文档的 ingest job 恰在 running 且已过 parse，
    // 本次新转写不会被其纳入——下次带新消息的归档会再触发，自愈；P0 规模可接受。
    if !req.tags.is_empty() {
        crate::db::tags::ai_suggest_tags(db, document_id, &req.tags)?;
    }
    let reingest_enqueued = if new_messages > 0 {
        crate::ingest::pipeline::retry(db, document_id)?;
        true
    } else {
        false
    };
    Ok(UpsertResult {
        conversation_id,
        document_id,
        new_messages,
        total_messages,
        title,
        reingest_enqueued,
    })
}
