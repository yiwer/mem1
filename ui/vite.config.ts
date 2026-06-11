import { defineConfig } from "vite";
import react from "@vitejs/plugin-react";

export default defineConfig({
  plugins: [react()],
  // 仅绑定回环地址：本地优先应用的 dev server 不暴露到局域网；
  // devUrl 同步使用 127.0.0.1 字面量（Windows 上 localhost 可能先解析到 ::1）。
  server: { port: 5173, strictPort: true, host: "127.0.0.1" },
  clearScreen: false,
});
