import { listen } from "@tauri-apps/api/event";
import type { QueryClient } from "@tanstack/react-query";

/** job 生命周期事件 → 失效相关查询（轮询兜底见各页面 refetchInterval）。 */
export async function bindJobEvents(qc: QueryClient): Promise<() => void> {
  const un = await listen("jobs:changed", () => {
    qc.invalidateQueries({ queryKey: ["jobs"] });
    qc.invalidateQueries({ queryKey: ["documents"] });
    qc.invalidateQueries({ queryKey: ["document"] });
    qc.invalidateQueries({ queryKey: ["graph"] });
    qc.invalidateQueries({ queryKey: ["dream"] });
  });
  return un;
}
