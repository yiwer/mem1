/** NFR-8：云端内容审核误拦截识别（关键词启发式）。
 *  命中 → 返回引导文案；未命中 → null。原始错误恒原样展示，本提示只追加。
 *  注："green" 已从 PATTERNS 中移除——该词在通用堆栈跟踪中误报率过高（M5-2 审查结论）。 */
const PATTERNS = [
  "data_inspection", "datainspection", "content_filter", "content-filter",
  "contentfilter", "content_policy", "inappropriate",
  "敏感", "违规", "审核", "内容安全", "安全策略",
];
export function moderationHint(err: string): string | null {
  const lc = err.toLowerCase();
  return PATTERNS.some((p) => lc.includes(p))
    ? "疑似云端内容审核拦截：正常私人内容也可能被误拦，可在设置中切换 provider 后重试（NFR-8）。"
    : null;
}
