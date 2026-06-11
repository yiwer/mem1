use anyhow::Result;
use std::path::Path;

pub use tracing_appender::non_blocking::WorkerGuard;

/// 初始化滚动日志（按天，logs/mem1.log.YYYY-MM-DD）。
/// 返回的 guard 必须持有至进程结束，否则缓冲日志丢失。
/// 重复初始化（测试场景）静默容忍。
pub fn init(logs_dir: &Path) -> Result<WorkerGuard> {
    let appender = tracing_appender::rolling::daily(logs_dir, "mem1.log");
    let (writer, guard) = tracing_appender::non_blocking(appender);
    let _ = tracing_subscriber::fmt()
        .with_writer(writer)
        .with_ansi(false)
        .with_max_level(tracing::Level::INFO)
        .try_init();
    Ok(guard)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn init_writes_log_file() {
        let dir = tempfile::tempdir().unwrap();
        let guard = init(dir.path()).unwrap();
        tracing::info!("日志冒烟");
        drop(guard); // 刷新缓冲

        let entries: Vec<_> = std::fs::read_dir(dir.path())
            .unwrap()
            .map(|e| e.unwrap().path())
            .collect();
        assert!(!entries.is_empty(), "应生成日志文件");
        let content = std::fs::read_to_string(&entries[0]).unwrap();
        assert!(content.contains("日志冒烟"), "日志内容缺失：{content}");
    }
}
