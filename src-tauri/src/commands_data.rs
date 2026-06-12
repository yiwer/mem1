use crate::AppState;
use tauri::State;

type CmdResult<T> = Result<T, String>;
fn err(e: impl std::fmt::Display) -> String {
    format!("{e:#}")
}

/// 递归复制（仅本迁移用；目标项已存在则报错——要求空目标）。
fn copy_dir_recursive(src: &std::path::Path, dst: &std::path::Path) -> std::io::Result<u64> {
    std::fs::create_dir_all(dst)?;
    let mut copied = 0u64;
    for entry in std::fs::read_dir(src)? {
        let entry = entry?;
        let ty = entry.file_type()?;
        let to = dst.join(entry.file_name());
        if ty.is_dir() {
            copied += copy_dir_recursive(&entry.path(), &to)?;
        } else {
            std::fs::copy(entry.path(), &to)?;
            copied += 1;
        }
    }
    Ok(copied)
}

/// 数据目录迁移（FR-606：复制目录 + 切指针，重启生效）。
/// 守卫：目标须为不存在或空目录、不得在当前根内部；迁移期间要求无活跃任务；
/// 复制前 wal_checkpoint(TRUNCATE) 保证 knowledge.db 主文件完整。
#[tauri::command]
pub async fn migrate_data_dir(state: State<'_, AppState>, new_root: String) -> CmdResult<u64> {
    let core = state.core.clone();
    let new_root = std::path::PathBuf::from(new_root.trim());
    if new_root.as_os_str().is_empty() {
        return Err("目标目录不能为空".into());
    }
    let cur = core.data.root().to_path_buf();
    if new_root.starts_with(&cur) {
        return Err("目标目录不能位于当前数据目录内部".into());
    }
    if new_root.exists() {
        let nonempty = std::fs::read_dir(&new_root).map_err(err)?.next().is_some();
        if nonempty {
            return Err("目标目录已存在且非空——请选择空目录".into());
        }
    }
    // 活跃任务守卫：复制期间写入会造成新旧目录分叉
    let active: i64 = core
        .db
        .read(|c| {
            Ok(c.query_row(
                "SELECT count(*) FROM jobs WHERE status IN ('queued','running')",
                [],
                |r| r.get(0),
            )?)
        })
        .map_err(err)?;
    if active > 0 {
        return Err(format!("有 {active} 个任务排队/执行中——请等任务中心清空后再迁移"));
    }
    // checkpoint：把 WAL 合并进主库文件（经写 actor 串行化，天然与写互斥）。
    // wal_checkpoint 是函数式 pragma（有返回行），execute_batch 正确处理此形式。
    core.db
        .write(|c| {
            c.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);")?;
            Ok(())
        })
        .map_err(err)?;
    let copied = tauri::async_runtime::spawn_blocking(move || {
        copy_dir_recursive(&cur, &new_root).map(|n| (n, new_root))
    })
    .await
    .map_err(err)?
    .map_err(err)?;
    let (n, new_root) = copied;
    mem1_core::paths::DataDir::write_pointer(&new_root).map_err(err)?;
    tracing::info!(files = n, to = %new_root.display(), "数据目录迁移完成，待重启生效");
    Ok(n)
}

/// 重启应用（迁移后切换数据目录用）。
/// app.restart() 返回 `!`（发散类型），命令签名返回 () 编译可行（divergent 协变）。
#[tauri::command]
pub fn restart_app(app: tauri::AppHandle) {
    app.restart();
}
