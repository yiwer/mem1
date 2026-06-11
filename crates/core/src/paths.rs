use anyhow::{Context as _, Result};
use std::path::{Path, PathBuf};

/// 数据目录布局（技术设计 §5.1）：
/// `<root>`/knowledge.db + attachments/ + exports/ + logs/ + settings.json
#[derive(Clone, Debug)]
pub struct DataDir {
    root: PathBuf,
}

impl DataDir {
    /// 创建（幂等）目录结构并返回句柄。
    pub fn init(root: impl Into<PathBuf>) -> Result<Self> {
        let root = root.into();
        for sub in ["attachments", "exports", "logs"] {
            let p = root.join(sub);
            std::fs::create_dir_all(&p)
                .with_context(|| format!("创建数据子目录失败: {}", p.display()))?;
        }
        Ok(Self { root })
    }

    /// 默认根：%APPDATA%/mem1（Windows Roaming）。
    /// APPDATA 缺失意味着系统环境已损坏，无法安全初始化——此处快速失败（panic）是有意选择。
    pub fn default_root() -> PathBuf {
        dirs::data_dir().expect("无法定位系统数据目录").join("mem1")
    }

    pub fn root(&self) -> &Path { &self.root }
    pub fn db_path(&self) -> PathBuf { self.root.join("knowledge.db") }
    pub fn settings_path(&self) -> PathBuf { self.root.join("settings.json") }
    pub fn attachments(&self) -> PathBuf { self.root.join("attachments") }
    pub fn exports(&self) -> PathBuf { self.root.join("exports") }
    pub fn logs(&self) -> PathBuf { self.root.join("logs") }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn init_creates_layout_and_is_idempotent() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("data");
        let d = DataDir::init(&root).unwrap();
        assert!(d.attachments().is_dir());
        assert!(d.exports().is_dir());
        assert!(d.logs().is_dir());
        assert_eq!(d.db_path(), root.join("knowledge.db"));
        // 再次 init 不报错
        DataDir::init(&root).unwrap();
    }
}
