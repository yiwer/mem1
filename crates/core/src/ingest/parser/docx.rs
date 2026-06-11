use super::ParsedDoc;
use anyhow::{Context as _, Result};
use quick_xml::escape::resolve_predefined_entity;
use quick_xml::events::Event;
use std::io::Read;
use std::path::Path;

/// docx = zip 包，正文在 word/document.xml：抽 <w:t> 文本，</w:p> 作段落分隔。
pub fn parse(path: &Path) -> Result<ParsedDoc> {
    let file = std::fs::File::open(path)
        .with_context(|| format!("打开 docx 失败: {}", path.display()))?;
    let mut zip = zip::ZipArchive::new(file)
        .with_context(|| format!("docx 不是有效 zip: {}", path.display()))?;
    let mut xml = String::new();
    zip.by_name("word/document.xml")
        .context("docx 缺少 word/document.xml")?
        .read_to_string(&mut xml)
        .context("读取 document.xml 失败")?;

    let mut reader = quick_xml::Reader::from_str(&xml);
    let mut out = String::new();
    let mut buf = Vec::new();
    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Text(t)) => {
                if let Ok(s) = t.decode() {
                    out.push_str(&s);
                }
            }
            Ok(Event::GeneralRef(r)) => {
                // Try numeric character reference first (&#20013; or &#x6587;)
                if let Ok(Some(ch)) = r.resolve_char_ref() {
                    out.push(ch);
                } else if let Ok(name) = r.decode() {
                    // Try the five predefined XML entities: amp lt gt quot apos
                    if let Some(resolved) = resolve_predefined_entity(&name) {
                        out.push_str(resolved);
                    } else {
                        // Unknown entity: preserve as-is so no content is lost
                        out.push('&');
                        out.push_str(&name);
                        out.push(';');
                    }
                }
            }
            Ok(Event::End(e)) if e.local_name().as_ref() == b"p" => out.push_str("\n\n"),
            Ok(Event::Eof) => break,
            Err(e) => anyhow::bail!("document.xml 解析失败: {e}"),
            _ => {}
        }
        buf.clear();
    }
    let text = out.trim_end().to_string();
    Ok(ParsedDoc { text, title_guess: None })
}
