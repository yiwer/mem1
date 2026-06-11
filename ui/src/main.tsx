import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import { App as AntApp } from "antd";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
// HashRouter：打包后由 Tauri 资产协议直接加载静态文件，深链 F5（如 /doc/3）
// 没有 SPA 回退会白屏——哈希路由让刷新永远落在 index.html（评审修复）。
import { HashRouter } from "react-router-dom";
import { isTauri } from "@tauri-apps/api/core";
import "./index.css";
import App from "./App.tsx";
import { bindJobEvents } from "./api/events";

const qc = new QueryClient({
  defaultOptions: { queries: { retry: 1, refetchOnWindowFocus: false } },
});
if (isTauri()) {
  // 事件桥失败必须可见——否则任务/列表静默不再刷新（评审修复）
  bindJobEvents(qc).catch((e) => console.error("[mem1] 任务事件桥注册失败:", e));
}

createRoot(document.getElementById("root")!).render(
  <StrictMode>
    <QueryClientProvider client={qc}>
      <AntApp>
        <HashRouter>
          <App />
        </HashRouter>
      </AntApp>
    </QueryClientProvider>
  </StrictMode>,
);
