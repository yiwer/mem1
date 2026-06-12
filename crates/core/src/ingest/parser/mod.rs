mod docx;
mod pdf;
mod text;

use anyhow::{bail, Result};
use std::path::Path;

pub struct ParsedDoc {
    /// 规范化抽取文本（\n 换行；引用定位的基准，技术设计 §6.2/A2）
    pub text: String,
    /// 标题猜测（md 首个一级/二级标题等），无则 None
    pub title_guess: Option<String>,
}

pub const SUPPORTED_EXTS: &[&str] = &["md", "txt", "pdf", "docx"];

pub fn parse_file(path: &Path, ext: &str) -> Result<ParsedDoc> {
    match ext {
        "md" => text::parse(path, true),
        "txt" => text::parse(path, false),
        "pdf" => pdf::parse(path),
        "docx" => docx::parse(path),
        other => bail!("不支持的格式: {other}"),
    }
}
