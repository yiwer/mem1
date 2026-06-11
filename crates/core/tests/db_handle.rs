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
fn concurrent_writes_serialize_without_busy_errors() {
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
