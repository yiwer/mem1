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
    let (s, used, had_errors) = enc.decode(bytes);
    if had_errors {
        // 探测错误（如 Big5 被猜成 GBK）会产生 U+FFFD 替换字符——文档仍入库
        // 可检索，但留下可观测线索，避免静默乱码（评审记录；M2 可评估编码覆写）。
        tracing::warn!(encoding = used.name(), "解码产生替换字符，编码可能误判");
    }
    s.into_owned()
}

/// 规范化：统一 \n，去 BOM。
fn normalize(s: &str) -> String {
    s.trim_start_matches('\u{feff}').replace("\r\n", "\n").replace('\r', "\n")
}

/// 取首个 markdown 标题（#~######）文本作为标题猜测。
/// 文件开头的 YAML frontmatter 块（--- ... ---/...）会被跳过——Obsidian/Hugo
/// 等工具的 md 普遍带 frontmatter（评审修复）。setext 式标题（=== 下划线）
/// 不识别：TODO 视真实样本集反馈再议。
fn md_title(text: &str) -> Option<String> {
    let mut lines = text.lines().peekable();
    // 跳过 frontmatter：首个非空行恰为 "---" 时，吃掉至闭合 "---" 或 "..."
    while let Some(l) = lines.peek() {
        if l.trim().is_empty() {
            lines.next();
            continue;
        }
        if l.trim_end() == "---" {
            lines.next(); // 开栏
            for inner in lines.by_ref() {
                let t = inner.trim_end();
                if t == "---" || t == "..." {
                    break;
                }
            }
        }
        break;
    }
    for line in lines {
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

    #[test]
    fn md_title_skips_yaml_frontmatter() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("fm.md");
        std::fs::write(
            &p,
            "---\ntags: [笔记]\ndate: 2026-06-12\n---\n\n# 真正的标题\n\n正文。",
        )
        .unwrap();
        let d = parse(&p, true).unwrap();
        assert_eq!(d.title_guess.as_deref(), Some("真正的标题"));

        // frontmatter 后无标题 → None（不把 frontmatter 键值当标题）
        let p2 = dir.path().join("fm2.md");
        std::fs::write(&p2, "---\ntitle: 元数据里的\n---\n\n正文直接开始。").unwrap();
        assert!(parse(&p2, true).unwrap().title_guess.is_none());
    }
}
