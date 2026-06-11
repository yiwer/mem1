mod migrations;

use anyhow::{anyhow, Result};
use rusqlite::{Connection, OpenFlags};
use std::path::Path;
use std::sync::{mpsc, Arc, Condvar, Mutex};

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

// ---------------------------------------------------------------------------
// Db 句柄：单写 actor + 只读连接池
// ---------------------------------------------------------------------------

const READ_POOL_SIZE: usize = 3;

type WriteJob = Box<dyn FnOnce(&mut Connection) + Send + 'static>;

/// 可克隆的数据库句柄：写经专职 actor 线程串行执行，读走只读连接池。
/// （技术设计 §5.5 单写多读；WAL 下读写互不阻塞）
#[derive(Clone)]
pub struct Db {
    write_tx: mpsc::Sender<WriteJob>,
    readers: Arc<ReadPool>,
}

impl Db {
    pub fn open(path: &Path) -> Result<Self> {
        let mut wconn = open_write_conn(path)?; // 含 pragma 与迁移
        let (write_tx, write_rx) = mpsc::channel::<WriteJob>();
        std::thread::Builder::new()
            .name("db-writer".into())
            .spawn(move || {
                // 所有 Sender 释放后 recv 返回 Err，线程自然退出
                while let Ok(job) = write_rx.recv() {
                    job(&mut wconn);
                }
            })?;

        let mut conns = Vec::with_capacity(READ_POOL_SIZE);
        for _ in 0..READ_POOL_SIZE {
            let c = Connection::open_with_flags(
                path,
                OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
            )?;
            c.pragma_update(None, "busy_timeout", 5000)?;
            // FK 强制是 per-connection 语义；只读连接不写数据，此处显式设置
            // 仅为消除对 bundled 编译默认值的隐性依赖（评审记录）。
            c.pragma_update(None, "foreign_keys", "ON")?;
            conns.push(c);
        }
        Ok(Self {
            write_tx,
            readers: Arc::new(ReadPool {
                inner: Mutex::new(conns),
                cv: Condvar::new(),
            }),
        })
    }

    pub fn write<T, F>(&self, f: F) -> Result<T>
    where
        F: FnOnce(&mut Connection) -> Result<T> + Send + 'static,
        T: Send + 'static,
    {
        let (tx, rx) = mpsc::channel();
        self.write_tx
            .send(Box::new(move |conn: &mut Connection| {
                let _ = tx.send(f(conn));
            }))
            .map_err(|_| anyhow!("数据库写线程已退出"))?;
        rx.recv().map_err(|_| anyhow!("数据库写线程未返回结果"))?
    }

    pub fn read<T, F>(&self, f: F) -> Result<T>
    where
        F: FnOnce(&Connection) -> Result<T>,
    {
        let conn = self.readers.take();
        let result = f(&conn);
        self.readers.put(conn);
        result
    }
}

struct ReadPool {
    inner: Mutex<Vec<Connection>>,
    cv: Condvar,
}

impl ReadPool {
    fn take(&self) -> Connection {
        let mut guard = self.inner.lock().unwrap();
        loop {
            if let Some(c) = guard.pop() {
                return c;
            }
            guard = self.cv.wait(guard).unwrap();
        }
    }
    fn put(&self, c: Connection) {
        self.inner.lock().unwrap().push(c);
        self.cv.notify_one();
    }
}
