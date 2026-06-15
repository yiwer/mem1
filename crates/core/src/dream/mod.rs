//! Auto-dream SP-1：手动 dream run = 对缺口文档批量补荐标签（复用 ai_suggest_tags），
//! 成本护栏（估费 + 单次上限 + run 中边界兜底）+ 报告（dream_runs）。FR-404 天然满足。
pub mod estimate;
