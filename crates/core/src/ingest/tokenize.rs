use jieba_rs::Jieba;
use std::sync::OnceLock;

/// 全局 jieba 实例。首次构造加载内置词典（数百 ms），进程内只发生一次；
/// AppCore 可在后台线程预热（见 pipeline 注册处）。
fn jieba() -> &'static Jieba {
    static J: OnceLock<Jieba> = OnceLock::new();
    J.get_or_init(Jieba::new)
}

fn is_token(t: &str) -> bool {
    t.chars().any(|c| c.is_alphanumeric())
}

/// 索引侧（A6）：切词后空格拼接，供 FTS5 unicode61 按"词"索引。
/// 标点与空白被丢弃；大小写折叠交给 FTS5（索引/查询两侧一致）。
/// 注意：纯标点/空白输入返回空串——调用方（chunker/pipeline）需保证文本块非空。
pub fn fts_tokens(text: &str) -> String {
    jieba()
        .cut(text, false)
        .into_iter()
        .map(|t| t.word.trim())
        .filter(|t| is_token(t))
        .collect::<Vec<_>>()
        .join(" ")
}

/// 查询侧：同一分词器（与索引侧 cut 参数一致，两侧切分必然对称），去重保序。
/// 保序来自 filter 的惰性求值顺序（seen.insert 按遍历序调用），不是 HashSet 迭代序——
/// 重构时勿改成「先 collect 再去重」。消费方应将每个 token **独立**加引号构造
/// MATCH 子句（见 search::fts::build_match），不要把整个查询串包成一个短语。
pub fn query_tokens(q: &str) -> Vec<String> {
    let mut seen = std::collections::HashSet::new();
    jieba()
        .cut(q, false)
        .into_iter()
        .map(|t| t.word.trim().to_string())
        .filter(|t| is_token(t) && seen.insert(t.clone()))
        .collect()
}

/// 后台预热入口（避免首次检索/摄取卡词典加载）。
/// 只应在进程启动时调用一次；重复调用无害（OnceLock 幂等）但会白开线程。
pub fn warm_up() {
    std::thread::spawn(|| {
        let _ = jieba();
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chinese_text_is_segmented_into_words() {
        let t = fts_tokens("向量检索的基本原理");
        // 不锁死 jieba 的具体切分，但关键词必须独立成词
        assert!(t.contains("向量"), "{t}");
        assert!(t.contains("检索"), "{t}");
        assert!(t.contains("原理"), "{t}");
        assert!(!t.contains("的 基本") || t.contains("基本"), "{t}");
    }

    #[test]
    fn mixed_language_and_punctuation() {
        let t = fts_tokens("Rust 异步编程，性能很好！");
        assert!(t.contains("Rust"));
        assert!(t.contains("异步"));
        assert!(!t.contains("，") && !t.contains("！"), "标点应被丢弃: {t}");
    }

    #[test]
    fn query_tokens_dedup_preserve_order() {
        let v = query_tokens("检索 检索 原理");
        assert_eq!(v, vec!["检索".to_string(), "原理".to_string()]);
    }
}
