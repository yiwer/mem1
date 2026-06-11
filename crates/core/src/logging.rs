use anyhow::Result;
use std::path::Path;

pub use tracing_appender::non_blocking::WorkerGuard;

/// 初始化滚动日志（按天，logs/mem1.log.YYYY-MM-DD）。
/// 返回的 guard 必须持有至进程结束，否则缓冲日志丢失。
///
/// 重复初始化（测试场景）静默容忍——但注意：第二次调用时全局 subscriber
/// 已存在，返回的 guard 对应一个无人写入的「僵尸」writer，日志仍走第一次
/// 安装的 subscriber。生产路径（AppCore::init）只调用一次，不受影响。
///
/// 日志级别编译期固定为 INFO；调试需临时改为 DEBUG 重新编译（若日后
/// 需要运行时调节，再引入 env-filter + RUST_LOG）。日志文件按天累积、
/// 暂无清理机制——M1 收尾时评估按天数清理。
pub fn init(logs_dir: &Path) -> Result<WorkerGuard> {
    let appender = tracing_appender::rolling::daily(logs_dir, "mem1.log");
    // lossless（lossy=false）：缓冲满时阻塞 emitter 而不是静默丢日志。
    // 桌面应用日志的存在意义就是故障排查——崩溃前最密集的那批日志恰恰最不能丢。
    let (writer, guard) = tracing_appender::non_blocking::NonBlockingBuilder::default()
        .lossy(false)
        .finish(appender);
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
        let log_file = entries
            .iter()
            .find(|p| {
                p.file_name()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .starts_with("mem1.log")
            })
            .expect("未找到 mem1.log.* 日志文件");
        let content = std::fs::read_to_string(log_file).unwrap();
        assert!(content.contains("日志冒烟"), "日志内容缺失：{content}");
    }
}
