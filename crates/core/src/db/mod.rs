mod migrations;

use anyhow::Result;
use rusqlite::Connection;
use std::path::Path;

/// 打开（必要时创建）写连接：设置 pragma 并执行迁移。
/// 整个应用只允许存在一条写连接（技术设计 §5.5 单写多读）。
pub fn open_write_conn(path: &Path) -> Result<Connection> {
    let mut conn = Connection::open(path)?;
    init_pragmas(&conn)?;
    migrations::migrate(&mut conn)?;
    Ok(conn)
}

fn init_pragmas(conn: &Connection) -> Result<()> {
    // journal_mode returns a result row, so use query_row to avoid ExecuteReturnedResults
    conn.query_row("PRAGMA journal_mode = wal", [], |r| r.get::<_, String>(0))?;
    conn.pragma_update(None, "foreign_keys", "ON")?;
    conn.pragma_update(None, "busy_timeout", 5000)?;
    Ok(())
}
