use mem1_core::ingest::parser::parse_file;
use std::io::Write;

/// 在测试中程序化构造最小 docx（zip + document.xml），body_xml 为 <w:body> 内的原始 XML。
fn build_docx_raw(path: &std::path::Path, body_xml: &str) {
    let file = std::fs::File::create(path).unwrap();
    let mut z = zip::ZipWriter::new(file);
    let opt: zip::write::FileOptions<'_, ()> =
        zip::write::FileOptions::default().compression_method(zip::CompressionMethod::Deflated);
    z.start_file("[Content_Types].xml", opt).unwrap();
    z.write_all(br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
<Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>
<Default Extension="xml" ContentType="application/xml"/>
<Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/>
</Types>"#).unwrap();
    z.start_file("_rels/.rels", opt).unwrap();
    z.write_all(br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
<Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/>
</Relationships>"#).unwrap();
    z.start_file("word/document.xml", opt).unwrap();
    let doc = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body>{body_xml}</w:body></w:document>"#
    );
    z.write_all(doc.as_bytes()).unwrap();
    z.finish().unwrap();
}

/// 在测试中程序化构造最小 docx（zip + document.xml），不向仓库提交二进制夹具。
fn build_docx(path: &std::path::Path, paragraphs: &[&str]) {
    let body: String = paragraphs
        .iter()
        .map(|p| format!("<w:p><w:r><w:t>{p}</w:t></w:r></w:p>"))
        .collect();
    build_docx_raw(path, &body);
}

/// 最小合法 PDF（未压缩内容流，Helvetica Tj）。
fn build_pdf(path: &std::path::Path, line: &str) {
    let stream = format!("BT /F1 12 Tf 72 720 Td ({line}) Tj ET");
    let mut objs: Vec<String> = vec![
        "<< /Type /Catalog /Pages 2 0 R >>".into(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".into(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R \
         /Resources << /Font << /F1 5 0 R >> >> >>"
            .into(),
        format!("<< /Length {} >>\nstream\n{}\nendstream", stream.len(), stream),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".into(),
    ];
    let mut out = String::from("%PDF-1.4\n");
    let mut offsets = vec![0usize];
    for (i, o) in objs.drain(..).enumerate() {
        offsets.push(out.len());
        out.push_str(&format!("{} 0 obj\n{}\nendobj\n", i + 1, o));
    }
    let xref_pos = out.len();
    out.push_str(&format!("xref\n0 {}\n0000000000 65535 f \n", offsets.len()));
    for off in &offsets[1..] {
        out.push_str(&format!("{off:010} 00000 n \n"));
    }
    out.push_str(&format!(
        "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{}\n%%EOF",
        offsets.len(),
        xref_pos
    ));
    std::fs::write(path, out).unwrap();
}

#[test]
fn docx_extracts_paragraph_text_with_blank_line_separator() {
    let dir = tempfile::tempdir().unwrap();
    let p = dir.path().join("a.docx");
    build_docx(&p, &["第一段：摄取测试。", "第二段 second paragraph。"]);
    let d = parse_file(&p, "docx").unwrap();
    assert!(d.text.contains("第一段：摄取测试。"), "{}", d.text);
    assert!(d.text.contains("第二段 second paragraph。"));
    assert!(
        d.text.contains("。\n\n第二段") || d.text.contains("。\n\n"),
        "段落间应有空行: {:?}",
        d.text
    );
}

#[test]
fn docx_xml_entities_are_resolved() {
    let dir = tempfile::tempdir().unwrap();
    let p = dir.path().join("ent.docx");
    build_docx(
        &p,
        &[
            "AT&amp;T 收购案",
            "条件：a &lt; b 且 c &gt; d",
            "引号 &quot;原文&quot; 与撇号 &apos;s",
            "数字引用：&#20013;&#x6587;",
        ],
    );
    let d = parse_file(&p, "docx").unwrap();
    assert!(d.text.contains("AT&T 收购案"), "{}", d.text);
    assert!(d.text.contains("a < b 且 c > d"), "{}", d.text);
    assert!(d.text.contains("引号 \"原文\" 与撇号 's"), "{}", d.text);
    assert!(d.text.contains("数字引用：中文"), "{}", d.text);
}

#[test]
fn docx_garbage_is_clear_error() {
    let dir = tempfile::tempdir().unwrap();
    let p = dir.path().join("bad.docx");
    std::fs::write(&p, b"not a zip at all").unwrap();
    assert!(parse_file(&p, "docx").is_err());
}

#[test]
fn pdf_extracts_ascii_text() {
    let dir = tempfile::tempdir().unwrap();
    let p = dir.path().join("a.pdf");
    build_pdf(&p, "Hello mem1 PDF");
    let d = parse_file(&p, "pdf").unwrap();
    assert!(d.text.contains("Hello"), "{}", d.text);
    assert!(d.title_guess.is_none());
}

#[test]
fn pdf_garbage_is_clear_error_not_panic() {
    let dir = tempfile::tempdir().unwrap();
    let p = dir.path().join("bad.pdf");
    std::fs::write(&p, b"%PDF-1.4 then total garbage").unwrap();
    assert!(parse_file(&p, "pdf").is_err());
}

#[test]
fn docx_field_codes_and_tabs_are_handled() {
    let dir = tempfile::tempdir().unwrap();
    let p = dir.path().join("field.docx");
    // 手工构造含域代码与 tab/br 的 document.xml
    let body = concat!(
        "<w:p><w:r><w:fldChar w:fldCharType=\"begin\"/></w:r>",
        "<w:r><w:instrText xml:space=\"preserve\"> HYPERLINK \"https://evil.example\" </w:instrText></w:r>",
        "<w:r><w:fldChar w:fldCharType=\"separate\"/></w:r>",
        "<w:r><w:t>可见链接文本</w:t></w:r>",
        "<w:r><w:fldChar w:fldCharType=\"end\"/></w:r></w:p>",
        "<w:p><w:r><w:t>列A</w:t><w:tab/><w:t>列B</w:t><w:br/><w:t>次行</w:t></w:r></w:p>",
    );
    build_docx_raw(&p, body);
    let d = parse_file(&p, "docx").unwrap();
    assert!(d.text.contains("可见链接文本"), "可见链接文本应存在: {}", d.text);
    assert!(!d.text.contains("HYPERLINK"), "域指令不得混入正文: {}", d.text);
    assert!(d.text.contains("列A\t列B"), "w:tab 应映射为制表: {}", d.text);
    assert!(d.text.contains("列B\n次行"), "w:br 应映射为换行: {}", d.text);
}

