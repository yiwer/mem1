use anyhow::Result;
use rusqlite::Connection;

/// 迁移脚本按序排列：索引 i 执行后 user_version = i + 1。
/// 已发布的迁移不可修改，只能追加（v1 在 P0 发布前允许原位演进）。
const MIGRATIONS: &[&str] = &[
    include_str!("migrations/v1.sql"),
    include_str!("migrations/v2.sql"),
    include_str!("migrations/v3.sql"),
    include_str!("migrations/v4.sql"),
    include_str!("migrations/v5.sql"),
    include_str!("migrations/v6.sql"),
];

pub fn migrate(conn: &mut Connection) -> Result<()> {
    let current: i64 = conn.pragma_query_value(None, "user_version", |r| r.get(0))?;
    for (i, sql) in MIGRATIONS.iter().enumerate().skip(current as usize) {
        let tx = conn.transaction()?;
        tx.execute_batch(sql)?;
        tx.pragma_update(None, "user_version", (i as i64) + 1)?;
        tx.commit()?;
        tracing::info!(version = i + 1, "数据库迁移完成");
    }
    Ok(())
}
