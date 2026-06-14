use crate::AppState;
use mem1_core::db::documents::{DateDim, DocFilters};
use mem1_core::delete::{self, DeleteOutcome};
use tauri::State;

type CmdResult<T> = Result<T, String>;
fn err(e: impl std::fmt::Display) -> String {
    format!("{e:#}")
}

/// 递归复制（仅本迁移用；要求空目标）。skip_top 为顶层跳过的子目录名
/// （logs/ 是诊断而非数据：当前日志被 appender 持有写句柄，复制只能得到撕裂快照，
/// 不如不带——评审 M2 裁决）。
fn copy_dir_recursive(
    src: &std::path::Path,
    dst: &std::path::Path,
    skip_top: &[&str],
) -> std::io::Result<u64> {
    std::fs::create_dir_all(dst)?;
    let mut copied = 0u64;
    for entry in std::fs::read_dir(src)? {
        let entry = entry?;
        if skip_top.iter().any(|s| entry.file_name().eq_ignore_ascii_case(s)) {
            continue;
        }
        let ty = entry.file_type()?;
        let to = dst.join(entry.file_name());
        if ty.is_dir() {
            copied += copy_dir_recursive(&entry.path(), &to, &[])?;
        } else {
            std::fs::copy(entry.path(), &to)?;
            copied += 1;
        }
    }
    Ok(copied)
}

/// 数据目录迁移（FR-606：复制目录 + 切指针，重启生效）。
/// 守卫：目标须为不存在或空目录、不得在当前根内部；无活跃任务；
/// **迁移期间停掉 MCP server**（评审 I1：MCP 归档是复制窗口里唯一的外部写入源，
/// 停掉即确定性关窗）——成功路径随即重启 app；失败路径重新拉起 MCP。
/// checkpoint 把 WAL 尽力合并进主文件；读池持快照时 checkpoint 可能 busy 不完整，
/// 一致性的真正保障是 db+wal+shm **整组复制**（评审 M1 口径）。
#[tauri::command]
pub async fn migrate_data_dir(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
    new_root: String,
) -> CmdResult<u64> {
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
    // 停 MCP：关掉复制窗口内唯一的外部写入入口（save_conversation）
    if let Some(rt) = state.mcp.lock().unwrap().take() {
        rt.ct.cancel();
    }

    let result: CmdResult<u64> = async {
        core.db
            .write(|c| {
                c.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);")?;
                Ok(())
            })
            .map_err(err)?;
        let (n, new_root) = tauri::async_runtime::spawn_blocking(move || {
            copy_dir_recursive(&cur, &new_root, &["logs"]).map(|n| (n, new_root))
        })
        .await
        .map_err(err)?
        .map_err(err)?;
        mem1_core::paths::DataDir::write_pointer(&new_root).map_err(err)?;
        tracing::info!(files = n, to = %new_root.display(), "数据目录迁移完成，待重启生效");
        Ok(n)
    }
    .await;

    if result.is_err() {
        // 失败恢复：把 MCP 拉回来（成功路径不拉——用户即将重启）
        crate::start_mcp(&app, core);
    }
    result
}

/// 重启应用（迁移后切换数据目录用）。
/// app.restart() 返回 `!`（发散类型），命令签名返回 () 编译可行（divergent 协变）。
#[tauri::command]
pub fn restart_app(app: tauri::AppHandle) {
    app.restart();
}

/// 删除指定文档（单条 / 批量多选）。逐条事务，部分成功汇总。
#[tauri::command]
pub async fn delete_documents(
    state: State<'_, AppState>,
    ids: Vec<i64>,
) -> CmdResult<DeleteOutcome> {
    let core = state.core.clone();
    tauri::async_runtime::spawn_blocking(move || {
        delete::delete_documents(&core.db, &core.data, &ids)
    })
    .await
    .map_err(err)?
    .map_err(err)
}

/// 删除符合当前筛选的全部文档（match-all，跨页）。空筛选由核心拒绝（护栏）。
#[tauri::command]
pub async fn delete_documents_by_filter(
    state: State<'_, AppState>,
    dim: DateDim,
    filters: DocFilters,
) -> CmdResult<DeleteOutcome> {
    let core = state.core.clone();
    tauri::async_runtime::spawn_blocking(move || {
        delete::delete_by_filter(&core.db, &core.data, dim, &filters)
    })
    .await
    .map_err(err)?
    .map_err(err)
}
