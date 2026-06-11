use mem1_core::db::Db;

#[test]
fn write_then_read_roundtrip() {
    let dir = tempfile::tempdir().unwrap();
    let db = Db::open(&dir.path().join("k.db")).unwrap();

    db.write(|c| {
        c.execute("INSERT INTO meta(key, value) VALUES ('a', '1')", [])?;
        Ok(())
    })
    .unwrap();

    let v: String = db
        .read(|c| Ok(c.query_row("SELECT value FROM meta WHERE key='a'", [], |r| r.get(0))?))
        .unwrap();
    assert_eq!(v, "1");
}

#[test]
fn concurrent_writers_all_applied() {
    let dir = tempfile::tempdir().unwrap();
    let db = Db::open(&dir.path().join("k.db")).unwrap();
    db.write(|c| {
        c.execute("INSERT INTO meta(key, value) VALUES ('n', '0')", [])?;
        Ok(())
    })
    .unwrap();

    let mut handles = vec![];
    for _ in 0..8 {
        let db = db.clone();
        handles.push(std::thread::spawn(move || {
            // 读-改-写在同一个写闭包内执行，actor 串行化保证无竞态、无 SQLITE_BUSY
            db.write(|c| {
                let n: i64 =
                    c.query_row("SELECT value FROM meta WHERE key='n'", [], |r| {
                        r.get::<_, String>(0).map(|s| s.parse::<i64>().unwrap())
                    })?;
                c.execute(
                    "UPDATE meta SET value = ?1 WHERE key = 'n'",
                    [(n + 1).to_string()],
                )?;
                Ok(())
            })
            .unwrap();
        }));
    }
    for h in handles {
        h.join().unwrap();
    }

    let n: String = db
        .read(|c| Ok(c.query_row("SELECT value FROM meta WHERE key='n'", [], |r| r.get(0))?))
        .unwrap();
    assert_eq!(n, "8");
}

#[test]
fn reads_run_while_pool_cycles() {
    let dir = tempfile::tempdir().unwrap();
    let db = Db::open(&dir.path().join("k.db")).unwrap();
    let mut handles = vec![];
    for _ in 0..6 {
        // 超过池容量(3)的并发读：验证 take/put 循环不死锁
        let db = db.clone();
        handles.push(std::thread::spawn(move || {
            let one: i64 = db.read(|c| Ok(c.query_row("SELECT 1", [], |r| r.get(0))?)).unwrap();
            assert_eq!(one, 1);
        }));
    }
    for h in handles {
        h.join().unwrap();
    }
}

#[test]
fn write_closure_error_propagates_and_writer_survives() {
    let dir = tempfile::tempdir().unwrap();
    let db = Db::open(&dir.path().join("k.db")).unwrap();
    let err = db.write(|_c| Err::<(), _>(anyhow::anyhow!("业务错误")));
    assert!(err.unwrap_err().to_string().contains("业务错误"));
    // 写线程存活，后续写入正常
    db.write(|c| {
        c.execute("INSERT INTO meta(key, value) VALUES ('alive', '1')", [])?;
        Ok(())
    })
    .unwrap();
}

#[test]
fn write_closure_panic_does_not_brick_writer() {
    let dir = tempfile::tempdir().unwrap();
    let db = Db::open(&dir.path().join("k.db")).unwrap();
    let r = db.write(|_c| -> anyhow::Result<()> { panic!("boom") });
    assert!(r.is_err(), "panic 的调用应得到 Err");
    // 关键断言：写线程仍然存活
    db.write(|c| {
        c.execute("INSERT INTO meta(key, value) VALUES ('alive2', '1')", [])?;
        Ok(())
    })
    .unwrap();
}

#[test]
fn read_closure_panic_does_not_leak_pool_connection() {
    let dir = tempfile::tempdir().unwrap();
    let db = Db::open(&dir.path().join("k.db")).unwrap();
    for _ in 0..4 {
        // 超过池容量(3)次的 panic：若泄漏连接，第 4 次 take 就会永久阻塞
        let db2 = db.clone();
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
            let _: anyhow::Result<i64> = db2.read(|_c| panic!("read boom"));
        }));
    }
    // 池未耗尽
    let one: i64 = db
        .read(|c| Ok(c.query_row("SELECT 1", [], |r| r.get(0))?))
        .unwrap();
    assert_eq!(one, 1);
}

#[test]
fn read_closure_error_propagates() {
    let dir = tempfile::tempdir().unwrap();
    let db = Db::open(&dir.path().join("k.db")).unwrap();
    let err = db.read(|_c| Err::<(), _>(anyhow::anyhow!("读错误")));
    assert!(err.unwrap_err().to_string().contains("读错误"));
}
