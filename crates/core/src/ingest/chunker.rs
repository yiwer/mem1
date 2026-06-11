//! 结构感知递归切块（技术设计 §6.3 / A7）。
//! 偏移以 Unicode 标量值（char）计数——这是全系统引用定位的基准。

/// 目标块长（char）
pub const TARGET: usize = 800;
/// 硬上限（char）
pub const MAX: usize = 1_200;
/// 相邻块重叠（char）
pub const OVERLAP: usize = 100;

#[derive(Debug, Clone, PartialEq)]
pub struct ChunkPiece {
    pub seq: i64,
    pub text: String,
    pub char_start: i64,
    pub char_end: i64,
}

/// 切块入口。保证：
/// 1. 每块 text == 原文 chars[char_start..char_end]；
/// 2. 1 < 块长 ≤ MAX（最后一块可短；单个原子超长围栏允许超 MAX）；
/// 3. 相邻块 char_start[n] == char_end[n-1] - OVERLAP（前进守卫裁剪时例外）；
/// 4. 代码围栏（``` 行包围）的**结束边界**绝不落入围栏内部（前向原子性）；
///    已知褶皱：重叠回退可能使下一块的 char_start 落在上一围栏内部 ~100 char——
///    该块自身区间仍精确还原原文，FR-304 高亮取命中块自身区间，无下游影响。
/// 5. 全文被覆盖：last.char_end == 总 char 数（首块 start == 0）。
pub fn chunk(text: &str) -> Vec<ChunkPiece> {
    let chars: Vec<char> = text.chars().collect();
    let total = chars.len();
    if total == 0 {
        return vec![];
    }
    let boundaries = block_boundaries(&chars);
    let mut out: Vec<ChunkPiece> = Vec::new();
    let mut start = 0usize;
    while start < total {
        let limit = (start + MAX).min(total);
        let target = (start + TARGET).min(total);
        let end = if total - start <= TARGET {
            // 剩余内容短于目标块长，直接整体成块
            total
        } else {
            pick_cut(&chars, &boundaries, start, target, limit)
        };
        let piece: String = chars[start..end].iter().collect();
        out.push(ChunkPiece {
            seq: out.len() as i64,
            text: piece,
            char_start: start as i64,
            char_end: end as i64,
        });
        if end >= total {
            break;
        }
        // 重叠回退；保证前进（重叠不得回退到当前块起点或之前）
        let prev_char_start = out.last().unwrap().char_start as usize;
        start = end.saturating_sub(OVERLAP).max(prev_char_start + 1);
    }
    out
}

/// 不可切开的区间（代码围栏）集合 + 优先切点集合。
struct Boundaries {
    /// (start, end) char 区间；端点落在围栏内部的切点非法。
    fences: Vec<(usize, usize)>,
    /// 按优先级分层的候选切点（切点 = 块结束位置，即该 char 索引之前结束）
    headings: Vec<usize>,
    paragraphs: Vec<usize>,
    sentences: Vec<usize>,
}

fn block_boundaries(chars: &[char]) -> Boundaries {
    let mut fences: Vec<(usize, usize)> = vec![];
    let mut headings: Vec<usize> = vec![];
    let mut paragraphs: Vec<usize> = vec![];
    let mut sentences: Vec<usize> = vec![];
    let n = chars.len();
    let mut i = 0;
    let mut line_start = 0usize;
    let mut fence_open: Option<usize> = None;
    while i <= n {
        let at_line_end = i == n || chars[i] == '\n';
        if at_line_end {
            let line: String = chars[line_start..i].iter().collect();
            let trimmed = line.trim_start();
            if trimmed.starts_with("```") {
                match fence_open {
                    None => fence_open = Some(line_start),
                    Some(s) => {
                        fences.push((s, (i + 1).min(n)));
                        fence_open = None;
                    }
                }
            }
            if fence_open.is_none() {
                if trimmed.starts_with('#') {
                    // 标题行的行首是高优切点（在标题前断开）
                    headings.push(line_start);
                }
                if line.trim().is_empty() && i < n {
                    paragraphs.push(i + 1); // 空行之后
                }
            }
            line_start = i + 1;
        } else if fence_open.is_none() {
            let c = chars[i];
            if matches!(c, '。' | '！' | '？' | '!' | '?' | '.' | '；' | ';') {
                sentences.push(i + 1); // 句标点之后
            }
        }
        i += 1;
    }
    // 未闭合围栏视为持续到文末
    if let Some(s) = fence_open {
        fences.push((s, n));
    }
    Boundaries { fences, headings, paragraphs, sentences }
}

impl Boundaries {
    fn in_fence(&self, pos: usize) -> bool {
        self.fences.iter().any(|&(s, e)| pos > s && pos < e)
    }
}

/// 在 (start+1 ..= limit] 中选切点：目标附近优先级 标题 > 段落 > 句子 > 硬切 limit。
/// 切点不得落入代码围栏内部；若 limit 落入围栏，则切点回退到围栏起点（围栏
/// 自身超过 MAX 时退化为整体成块——允许超限的唯一例外是单个原子围栏）。
fn pick_cut(
    chars: &[char],
    b: &Boundaries,
    start: usize,
    target: usize,
    limit: usize,
) -> usize {
    let min_end = start + 1;
    // 在 [min_end, limit] 窗口内找最接近 target 的合法切点
    let window = |cands: &[usize]| -> Option<usize> {
        cands
            .iter()
            .copied()
            .filter(|&p| p >= min_end && p <= limit && !b.in_fence(p))
            .min_by_key(|&p| p.abs_diff(target))
    };
    if let Some(p) = window(&b.headings) {
        return p;
    }
    if let Some(p) = window(&b.paragraphs) {
        return p;
    }
    if let Some(p) = window(&b.sentences) {
        return p;
    }
    // 硬切：limit 在围栏内则特殊处理
    if b.in_fence(limit)
        && let Some(&(fs, fe)) = b.fences.iter().find(|&&(s, e)| limit > s && limit < e)
    {
        if fs > min_end {
            // 在围栏前断开，围栏下一轮整体处理
            return fs;
        }
        // 块从围栏起点开始：原子保留（允许超 MAX 的唯一例外）
        return fe.min(chars.len());
    }
    limit
}

#[cfg(test)]
mod tests {
    use super::*;

    fn chars_of(s: &str) -> Vec<char> {
        s.chars().collect()
    }

    fn assert_invariants(text: &str, chunks: &[ChunkPiece]) {
        let total = text.chars().count() as i64;
        let cs = chars_of(text);
        assert!(!chunks.is_empty());
        assert_eq!(chunks[0].char_start, 0);
        assert_eq!(chunks.last().unwrap().char_end, total, "应覆盖全文");
        for (i, c) in chunks.iter().enumerate() {
            assert_eq!(c.seq, i as i64);
            assert!(c.char_end > c.char_start);
            // 允许原子超长围栏块超过 MAX（设计 §6.3 明文规则）
            let has_full_fence = {
                let chunk_text = &c.text;
                let fence_start = chunk_text.find("```");
                if let Some(fs) = fence_start {
                    let after_open = &chunk_text[fs + 3..];
                    // 查找闭合围栏（不含开头那行）
                    let close_pos = after_open.find("\n```");
                    close_pos.is_some()
                } else {
                    false
                }
            };
            assert!(
                (c.char_end - c.char_start) as usize <= MAX || has_full_fence,
                "块超过 MAX（且非原子围栏）：块 {i} 长 {}",
                c.char_end - c.char_start
            );
            let expect: String =
                cs[c.char_start as usize..c.char_end as usize].iter().collect();
            assert_eq!(c.text, expect, "偏移必须精确还原原文（块 {i}）");
            if i > 0 {
                assert!(
                    c.char_start < chunks[i - 1].char_end,
                    "相邻块应有重叠（块 {i}）"
                );
                assert!(c.char_start > chunks[i - 1].char_start, "起点必须单调递增");
            }
        }
    }

    #[test]
    fn short_text_is_single_chunk() {
        let t = "只有一句话的小笔记。";
        let cks = chunk(t);
        assert_eq!(cks.len(), 1);
        assert_invariants(t, &cks);
    }

    #[test]
    fn long_chinese_text_splits_with_overlap_at_sentence_boundary() {
        // 100 句 × ~14 char ≈ 1400 char → 必然分块
        let t: String = (0..100).map(|i| format!("这是第{i:03}句测试文本。")).collect();
        let cks = chunk(&t);
        assert!(cks.len() >= 2);
        assert_invariants(&t, &cks);
        for c in &cks[..cks.len() - 1] {
            // 非末块应在句号处收尾（结构边界优先于硬截断）
            assert!(c.text.ends_with('。'), "应在句边界切: ...{:?}", &c.text);
        }
        // 重叠量验证（句边界切分时按标准回退 OVERLAP）
        assert_eq!(cks[1].char_start, cks[0].char_end - OVERLAP as i64);
    }

    #[test]
    fn markdown_heading_starts_new_block_preference() {
        let mut t = String::new();
        for i in 0..2 {
            t.push_str(&format!("## 小节{i}\n\n"));
            t.push_str(&"内容句子。".repeat(90)); // 每节 ~450 char
            t.push('\n');
        }
        let cks = chunk(&t);
        assert_invariants(&t, &cks);
        // 第二个标题应该出现在某个块的开头附近而不是被吞在中间块尾
        assert!(cks.len() >= 2);
    }

    #[test]
    fn code_fence_is_never_split() {
        let fence = format!("```rust\n{}\n```", "let x = 1; // 占位\n".repeat(20));
        let para = "前置说明文字。".repeat(60); // ~420 char
        let t = format!("{para}\n\n{fence}\n\n{para}");
        let cks = chunk(&t);
        assert_invariants(&t, &cks);
        let fence_start = t.chars().take_while(|_| false).count(); // 占位防优化
        let _ = fence_start;
        let start = t.find("```rust").unwrap();
        let start_chars = t[..start].chars().count() as i64;
        let end_chars = start_chars + fence.chars().count() as i64;
        assert!(
            cks.iter().any(|c| c.char_start <= start_chars && c.char_end >= end_chars),
            "围栏必须完整落在单个块内"
        );
    }

    #[test]
    fn oversized_single_block_hard_cuts_within_max() {
        let t = "无标点无空格的超长黏连文本".repeat(200); // ~2600 char 无边界
        let cks = chunk(&t);
        assert_invariants(&t, &cks);
        assert!(cks.len() >= 2, "无边界长文必须硬切");
    }

    /// 锁定前向原子性：任何块的**结束边界**不得落入围栏内部
    /// （评审回归锚——防未来重构破坏 §6.3 围栏规则）。
    #[test]
    fn chunk_forward_edge_never_splits_a_fence() {
        let para = "围栏间说明文字。".repeat(55);
        let fence = format!("```rust\n{}\n```", "fn f() { /* 体 */ }\n".repeat(15));
        let t = format!("{para}\n\n{fence}\n\n{para}\n\n{fence}\n\n{para}");
        let cks = chunk(&t);
        assert_invariants(&t, &cks);

        // 独立 oracle：按行首 ``` 重算围栏 char 区间
        let chars: Vec<char> = t.chars().collect();
        let mut regions = vec![];
        let (mut i, mut line_start, mut open): (usize, usize, Option<usize>) = (0, 0, None);
        while i <= chars.len() {
            let at_end = i == chars.len() || chars[i] == '\n';
            if at_end {
                let line: String = chars[line_start..i].iter().collect();
                if line.trim_start().starts_with("```") {
                    match open {
                        None => open = Some(line_start),
                        Some(s) => {
                            regions.push((s, (i + 1).min(chars.len())));
                            open = None;
                        }
                    }
                }
                line_start = i + 1;
            }
            i += 1;
        }
        assert_eq!(regions.len(), 2, "oracle 应识别两个围栏");
        for c in &cks {
            for &(s, e) in &regions {
                let end = c.char_end as usize;
                assert!(
                    !(end > s && end < e),
                    "块结束边界 {end} 落入围栏 ({s},{e}) 内部"
                );
            }
        }
    }
}
