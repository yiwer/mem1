use mem1_core::db::documents::{DateDim, DocFilters};
use mem1_core::db::Db;
use mem1_core::graph::{build, query};

fn setup() -> (tempfile::TempDir, Db) {
    let dir = tempfile::tempdir().unwrap();
    let db = Db::open(&dir.path().join("k.db")).unwrap();
    (dir, db)
}
fn seed(db: &Db, title: &str, source: &str) -> i64 {
    let (t, s) = (title.to_string(), source.to_string());
    db.write(move |c| {
        c.execute("INSERT INTO documents(source,title,text,status,uploaded_at,created_at,updated_at)
                   VALUES (?1,?2,'正文','ready',1000,1000,1000)", rusqlite::params![s, t])?;
        Ok(c.last_insert_rowid())
    }).unwrap()
}
fn edge(db: &Db, a: i64, b: i64) {
    db.write(move |c| {
        c.execute("INSERT INTO edges(src_type,src_id,dst_type,dst_id,relation,weight,origin,created_at)
                   VALUES ('document',?1,'document',?2,'similar',0.8,'ai',0)", rusqlite::params![a, b])?;
        Ok(())
    }).unwrap();
}

#[test]
fn graph_data_returns_nodes_edges_and_degree() {
    let (_d, db) = setup();
    let a = seed(&db, "A", "upload");
    let b = seed(&db, "B", "upload");
    let c = seed(&db, "C", "upload");
    edge(&db, a, b);
    edge(&db, b, c);
    let g = query::graph_data(&db, DateDim::Uploaded, &DocFilters::default()).unwrap();
    assert_eq!(g.nodes.len(), 3);
    assert_eq!(g.edges.len(), 2);
    let deg = |id: i64| g.nodes.iter().find(|n| n.id == id).unwrap().degree;
    assert_eq!(deg(b), 2, "B 度=2");
    assert_eq!(deg(a), 1);
}

#[test]
fn graph_data_filters_nodes_and_drops_dangling_edges() {
    let (_d, db) = setup();
    let up = seed(&db, "U", "upload");
    let note = seed(&db, "N", "note");
    edge(&db, up, note); // 跨来源边
    let f = DocFilters { sources: vec!["upload".into()], ..Default::default() };
    let g = query::graph_data(&db, DateDim::Uploaded, &f).unwrap();
    assert_eq!(g.nodes.len(), 1);
    assert_eq!(g.nodes[0].id, up);
    assert!(g.edges.is_empty(), "悬挂（一端被滤）的边应丢弃");
}

#[test]
fn graph_data_reports_last_build() {
    let (_d, db) = setup();
    seed(&db, "A", "upload");
    build::build_graph(&db).unwrap();
    let g = query::graph_data(&db, DateDim::Uploaded, &DocFilters::default()).unwrap();
    assert!(g.built_at.is_some(), "应带最近构建时间");
    assert!(g.stats.is_some());
}

#[test]
fn graph_data_returns_isolated_node_with_tags() {
    // 无边的孤立节点仍应返回（图谱要显示所有文档）；确认标签填充（供着色）。
    let (_d, db) = setup();
    let a = seed(&db, "A", "upload");
    db.write(move |c| {
        c.execute("INSERT INTO tags(id,name,created_at) VALUES (1,'rust',0)", [])?;
        c.execute(
            "INSERT INTO doc_tags(doc_id,tag_id,origin,status,created_at)
             VALUES (?1,1,'user','confirmed',0)",
            [a],
        )?;
        Ok(())
    })
    .unwrap();
    let g = query::graph_data(&db, DateDim::Uploaded, &DocFilters::default()).unwrap();
    assert_eq!(g.nodes.len(), 1, "孤立节点仍应返回");
    assert_eq!(g.nodes[0].degree, 0);
    assert_eq!(g.nodes[0].tags, vec!["rust".to_string()], "确认标签应填充供着色");
    assert!(g.edges.is_empty());
}
