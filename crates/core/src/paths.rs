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

    // ── 数据目录指针（FR-606 迁移机制）────────────────────────────────────────

    /// 指针文件路径：固定位于默认根内（迁移后默认根仅余此指针）。
    pub fn pointer_path() -> PathBuf {
        Self::default_root().join("datadir.txt")
    }

    /// 指针内容解析：trim 后非空 → Some。
    pub fn parse_pointer(content: &str) -> Option<PathBuf> {
        let t = content.trim();
        if t.is_empty() { None } else { Some(PathBuf::from(t)) }
    }

    /// 可注入路径的解析核心（测试用）：指针存在且指向真实目录 → 用之；否则默认。
    pub fn resolve_root_with(pointer: &Path, default: PathBuf) -> PathBuf {
        match std::fs::read_to_string(pointer).ok().as_deref().and_then(Self::parse_pointer) {
            Some(p) if p.is_dir() => p,
            Some(p) => {
                // 指针损坏/目标被删：回退默认并告警（数据未丢，指针可手工修复）
                tracing::warn!("数据目录指针指向无效路径 {}，回退默认目录", p.display());
                default
            }
            None => default,
        }
    }

    /// 启动入口使用：解析当前生效数据根（FR-606 迁移指针）。
    pub fn resolve_root() -> PathBuf {
        Self::resolve_root_with(&Self::pointer_path(), Self::default_root())
    }

    /// 写指针到指定路径（测试/迁移命令用）。
    pub fn write_pointer_file(pointer: &Path, root: &Path) -> Result<()> {
        if let Some(parent) = pointer.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(pointer, root.display().to_string())
            .with_context(|| format!("写数据目录指针失败: {}", pointer.display()))
    }

    /// 写指针到默认位置（迁移最后一步）。
    pub fn write_pointer(root: &Path) -> Result<()> {
        Self::write_pointer_file(&Self::pointer_path(), root)
    }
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

    #[test]
    fn parse_pointer_trims_and_rejects_empty() {
        assert_eq!(DataDir::parse_pointer("  E:\\kb  \r\n"), Some(PathBuf::from("E:\\kb")));
        assert_eq!(DataDir::parse_pointer("   "), None);
        assert_eq!(DataDir::parse_pointer(""), None);
    }

    #[test]
    fn pointer_roundtrip_and_invalid_fallback() {
        let dir = tempfile::tempdir().unwrap();
        let pointer = dir.path().join("datadir.txt");
        let target = dir.path().join("real-data");
        std::fs::create_dir_all(&target).unwrap();
        DataDir::write_pointer_file(&pointer, &target).unwrap();
        assert_eq!(DataDir::resolve_root_with(&pointer, dir.path().join("default")), target);
        // 指向不存在目录 → 回退默认
        std::fs::write(&pointer, "Z:\\not\\exist").unwrap();
        let def = dir.path().join("default");
        assert_eq!(DataDir::resolve_root_with(&pointer, def.clone()), def);
        // 指针文件缺失 → 默认
        std::fs::remove_file(&pointer).unwrap();
        assert_eq!(DataDir::resolve_root_with(&pointer, def.clone()), def);
    }
}
