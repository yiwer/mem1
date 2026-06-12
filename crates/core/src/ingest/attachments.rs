use crate::paths::DataDir;
use anyhow::{Context as _, Result};
use std::path::Path;

pub struct StoredFile {
    /// blake3 hex（FR-106 去重键）
    pub hash: String,
    /// 相对 data root 的路径：attachments/<前2>/<hash>.<ext>
    pub rel_path: String,
    /// 文件系统创建时间（Unix ms；平台不支持时 None）
    pub file_created_at: Option<i64>,
}

/// 原件按内容寻址落盘（幂等：同内容只存一份）。
pub fn store(data: &DataDir, src: &Path) -> Result<StoredFile> {
    let bytes = std::fs::read(src).with_context(|| format!("读取文件失败: {}", src.display()))?;
    let hash = blake3::hash(&bytes).to_hex().to_string();
    let ext = src
        .extension()
        .map(|e| e.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    // 无扩展名时不能以 "." 结尾——Windows 会静默剥掉尾点，导致库内
    // 记录的 rel_path 与磁盘实际文件名不一致（评审发现的潜伏缺陷）。
    let rel_path = if ext.is_empty() {
        format!("attachments/{}/{}", &hash[..2], hash)
    } else {
        format!("attachments/{}/{}.{}", &hash[..2], hash, ext)
    };
    let dest = data.root().join(&rel_path);
    // exists→write 存在 TOCTOU 窗口：并发同内容上传可能双写同一路径。
    // 内容寻址下两次写入字节一致，覆盖无害——这是有意接受的竞态。
    if !dest.exists() {
        if let Some(parent) = dest.parent() {
            std::fs::create_dir_all(parent)
                .with_context(|| format!("创建附件目录失败: {}", parent.display()))?;
        }
        std::fs::write(&dest, &bytes)
            .with_context(|| format!("写入附件失败: {}", dest.display()))?;
    }
    let file_created_at = std::fs::metadata(src)
        .ok()
        .and_then(|m| m.created().ok())
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_millis() as i64);
    Ok(StoredFile { hash, rel_path, file_created_at })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn store_is_content_addressed_and_idempotent() {
        let dir = tempfile::tempdir().unwrap();
        let data = DataDir::init(dir.path().join("data")).unwrap();
        let src = dir.path().join("a.md");
        std::fs::write(&src, "# 你好").unwrap();

        let s1 = store(&data, &src).unwrap();
        assert!(s1.rel_path.starts_with(&format!("attachments/{}/", &s1.hash[..2])));
        assert!(s1.rel_path.ends_with(".md"));
        assert!(data.root().join(&s1.rel_path).is_file());
        assert!(s1.file_created_at.is_some(), "Windows 应有创建时间");

        // 同内容、不同文件名 → 同一哈希与路径（只存一份）
        let src2 = dir.path().join("b.md");
        std::fs::write(&src2, "# 你好").unwrap();
        let s2 = store(&data, &src2).unwrap();
        assert_eq!(s1.hash, s2.hash);
        assert_eq!(s1.rel_path, s2.rel_path);
    }

    #[test]
    fn store_without_extension_has_no_trailing_dot() {
        let dir = tempfile::tempdir().unwrap();
        let data = DataDir::init(dir.path().join("data")).unwrap();
        let src = dir.path().join("noext");
        std::fs::write(&src, "无扩展名内容").unwrap();

        let s = store(&data, &src).unwrap();
        assert!(!s.rel_path.ends_with('.'), "路径不得以尾点结束: {}", s.rel_path);
        assert!(data.root().join(&s.rel_path).is_file(), "记录路径必须与磁盘一致");
    }
}
