import { create } from "zustand";
import { Channel } from "@tauri-apps/api/core";
import { api } from "../api/commands";
import type { QaEvent, QaSource } from "../api/types";

export interface QaMsg {
  role: "user" | "assistant";
  text: string;
  sources: QaSource[];
  degraded: boolean;
  error: string | null;
  pending: boolean;
}

interface QaState {
  messages: QaMsg[];
  asking: boolean;
  ask: (question: string) => Promise<void>;
  stop: () => Promise<void>;
  reset: () => void;
}

/** 问答会话态（设计 §9：Zustand 管会话；P0 内存态不持久化）。 */
export const useQaStore = create<QaState>((set, get) => ({
  messages: [],
  asking: false,
  reset: () => set({ messages: [], asking: false }),
  stop: async () => {
    try {
      await api.qaAbort();
    } catch {
      // 中止失败不打断收尾——本地状态照常落定
    }
    set((s) => {
      if (s.messages.length === 0) return { asking: false };
      const ms = s.messages.slice();
      const last = ms[ms.length - 1];
      ms[ms.length - 1] = { ...last, pending: false, error: last.text ? null : "已停止" };
      return { messages: ms, asking: false };
    });
  },
  ask: async (question: string) => {
    if (get().asking || !question.trim()) return;
    set((s) => ({
      asking: true,
      messages: [
        ...s.messages,
        { role: "user", text: question, sources: [], degraded: false, error: null, pending: false },
        { role: "assistant", text: "", sources: [], degraded: false, error: null, pending: true },
      ],
    }));
    // 仅更新最后一条 assistant 消息
    const patch = (f: (m: QaMsg) => QaMsg) =>
      set((s) => {
        // 流在 reset() 之后才送达事件的护栏（评审 M-1）：空列表直接丢弃
        if (s.messages.length === 0) return {};
        const ms = s.messages.slice();
        ms[ms.length - 1] = f(ms[ms.length - 1]);
        return { messages: ms };
      });
    const ch = new Channel<QaEvent>();
    ch.onmessage = (ev) => {
      switch (ev.kind) {
        case "sources":
          patch((m) => ({ ...m, sources: ev.sources }));
          break;
        case "delta":
          patch((m) => ({ ...m, text: m.text + ev.text }));
          break;
        case "done":
          patch((m) => ({ ...m, degraded: ev.degraded_to_keyword, pending: false }));
          set({ asking: false });
          break;
        case "error":
          patch((m) => ({ ...m, error: ev.message, pending: false }));
          set({ asking: false });
          break;
      }
    };
    try {
      await api.qaAsk(question, ch);
    } catch (e) {
      patch((m) => ({ ...m, error: String(e), pending: false }));
      set({ asking: false });
    }
  },
}));
