mod migrations;
pub mod documents;
pub mod tags;

use anyhow::{anyhow, Result};
use rusqlite::{Connection, OpenFlags};
use std::path::Path;
use std::sync::{mpsc, Arc, Condvar, Mutex};

/// 进程级注册 sqlite-vec（此后每个新连接自动加载 vec0 模块）。
/// 幂等：OnceLock 保证只注册一次。选型与 KNN 语法已经 2026-06-12 探针实证
/// （sqlite-vec 0.1.9 + libsqlite3-sys 0.28 与 rusqlite 0.31 links 配套）。
fn register_sqlite_vec() {
    use std::sync::OnceLock;
    static REG: OnceLock<()> = OnceLock::new();
    REG.get_or_init(|| unsafe {
        #[allow(clippy::missing_transmute_annotations)]
        libsqlite3_sys::sqlite3_auto_extension(Some(std::mem::transmute(
            sqlite_vec::sqlite3_vec_init as *const (),
        )));
    });
}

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
        register_sqlite_vec();
        let mut wconn = open_write_conn(path)?; // 含 pragma 与迁移
        let (write_tx, write_rx) = mpsc::channel::<WriteJob>();
        std::thread::Builder::new()
            .name("db-writer".into())
            .spawn(move || {
                // 所有 Sender 释放后 recv 返回 Err，线程自然退出
                while let Ok(job) = write_rx.recv() {
                    // 闭包 panic 不得杀死写线程：catch 后该调用方收到 Err（其结果通道已随
                    // unwind 释放），其他调用方不受影响。rusqlite 打开中的事务在 Drop 时回滚。
                    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                        job(&mut wconn)
                    }));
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
        rx.recv()
            .map_err(|_| anyhow!("数据库写操作未返回结果（闭包可能已 panic）"))?
    }

    pub fn read<T, F>(&self, f: F) -> Result<T>
    where
        F: FnOnce(&Connection) -> Result<T>,
    {
        let guard = PooledConn {
            pool: &self.readers,
            conn: Some(self.readers.take()),
        };
        f(guard.conn.as_ref().expect("PooledConn 持有连接"))
        // guard Drop 归还连接（含 panic 路径）
    }
}

/// RAII 守卫：持有从 ReadPool 借出的连接，Drop 时无论正常还是 unwind 都归还。
struct PooledConn<'a> {
    pool: &'a ReadPool,
    conn: Option<Connection>,
}

impl Drop for PooledConn<'_> {
    fn drop(&mut self) {
        if let Some(c) = self.conn.take() {
            self.pool.put(c);
        }
    }
}

struct ReadPool {
    // put() 内部只做 push+notify，无 panic 源；Mutex 毒锁用 unwrap 是有意为之——
    // 若持锁线程 panic，整个进程状态已不可信，直接 unwrap 使程序快速失败比静默继续更安全。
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
