use super::ParsedDoc;
use anyhow::{bail, Context as _, Result};
use std::path::Path;

/// 文本型 PDF（P0 范围，FR-102）。pdf-extract 对异常结构可能 panic，
/// 此处 catch_unwind 统一转 Err，保证解析失败走 failed 态而非炸 worker。
pub fn parse(path: &Path) -> Result<ParsedDoc> {
    let p = path.to_path_buf();
    let extracted = std::panic::catch_unwind(move || pdf_extract::extract_text(&p));
    let text = match extracted {
        Ok(r) => r.with_context(|| format!("PDF 解析失败: {}", path.display()))?,
        Err(_) => bail!("PDF 解析器内部错误（文件结构异常）: {}", path.display()),
    };
    let text = text.replace("\r\n", "\n").replace('\r', "\n");
    if text.trim().is_empty() {
        bail!("PDF 无可提取文本（可能为扫描件，OCR 属 P3 评估范围）");
    }
    Ok(ParsedDoc { text, title_guess: None })
}
