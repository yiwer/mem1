use super::ParsedDoc;
use anyhow::{Context as _, Result};
use std::path::Path;

/// md/txt：UTF-8 直读；非 UTF-8 经 chardetng 探测 + encoding_rs 解码（GBK 等）。
pub fn parse(path: &Path, is_md: bool) -> Result<ParsedDoc> {
    let bytes =
        std::fs::read(path).with_context(|| format!("读取文件失败: {}", path.display()))?;
    let text = decode(&bytes);
    let text = normalize(&text);
    let title_guess = if is_md { md_title(&text) } else { None };
    Ok(ParsedDoc { text, title_guess })
}

fn decode(bytes: &[u8]) -> String {
    if let Ok(s) = std::str::from_utf8(bytes) {
        return s.to_string();
    }
    let mut det = chardetng::EncodingDetector::new(chardetng::Iso2022JpDetection::Deny);
    det.feed(bytes, true);
    let enc = det.guess(None, chardetng::Utf8Detection::Allow);
    let (s, _, _) = enc.decode(bytes);
    s.into_owned()
}

/// 规范化：统一 \n，去 BOM。
fn normalize(s: &str) -> String {
    s.trim_start_matches('\u{feff}').replace("\r\n", "\n").replace('\r', "\n")
}

/// 取首个 markdown 标题（#~######）文本作为标题猜测。
fn md_title(text: &str) -> Option<String> {
    for line in text.lines() {
        let l = line.trim_start();
        if let Some(rest) = l.strip_prefix('#') {
            let rest = rest.trim_start_matches('#').trim();
            if !rest.is_empty() {
                return Some(rest.to_string());
            }
        }
        // 跳过开头空行后遇到非标题正文即放弃
        if !l.is_empty() && !l.starts_with('#') {
            break;
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn utf8_md_extracts_title_and_normalizes_newlines() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("a.md");
        std::fs::write(&p, "\u{feff}# 设计笔记\r\n\r\n第一段。").unwrap();
        let d = parse(&p, true).unwrap();
        assert_eq!(d.title_guess.as_deref(), Some("设计笔记"));
        assert_eq!(d.text, "# 设计笔记\n\n第一段。");
    }

    #[test]
    fn gbk_txt_is_detected_and_decoded() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("g.txt");
        let (gbk, _, _) = encoding_rs::GBK.encode("中文编码测试，第二句。");
        std::fs::write(&p, &gbk[..]).unwrap();
        let d = parse(&p, false).unwrap();
        assert!(d.text.contains("中文编码测试"), "{}", d.text);
        assert!(d.title_guess.is_none());
    }

    #[test]
    fn txt_never_guesses_title() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("t.txt");
        std::fs::write(&p, "# 这不是标题，txt 不解析 md").unwrap();
        assert!(parse(&p, false).unwrap().title_guess.is_none());
    }
}
