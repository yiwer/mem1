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
  /** 请求代：每次 ask/stop 递增；旧流的迟到事件凭代拒收（评审 I1——
   *  停止后立刻再问会清后端中止位，旧流恢复发送、打进新消息）。 */
  reqId: number;
  ask: (question: string) => Promise<void>;
  stop: () => Promise<void>;
  reset: () => void;
}

/** 问答会话态（设计 §9：Zustand 管会话；P0 内存态不持久化）。 */
export const useQaStore = create<QaState>((set, get) => ({
  messages: [],
  asking: false,
  reqId: 0,
  reset: () => set((s) => ({ messages: [], asking: false, reqId: s.reqId + 1 })),
  stop: async () => {
    // 先废代：在途/迟到事件立即失效；后端中止位挡后续分片
    set((s) => ({ reqId: s.reqId + 1 }));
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
    const myId = get().reqId + 1;
    set((s) => ({
      reqId: myId,
      asking: true,
      messages: [
        ...s.messages,
        { role: "user", text: question, sources: [], degraded: false, error: null, pending: false },
        { role: "assistant", text: "", sources: [], degraded: false, error: null, pending: true },
      ],
    }));
    /** 仅当仍是本代请求时更新最后一条 assistant 消息——
     *  旧流迟到事件（评审 I1）与 reset 后事件（评审 M-1）都在此被丢弃。 */
    const patch = (f: (m: QaMsg) => QaMsg) =>
      set((s) => {
        if (s.reqId !== myId || s.messages.length === 0) return {};
        const ms = s.messages.slice();
        ms[ms.length - 1] = f(ms[ms.length - 1]);
        return { messages: ms };
      });
    /** asking 复位同样凭代——旧流的 done/error 不得解锁新一轮提问 */
    const finish = () => {
      if (get().reqId === myId) set({ asking: false });
    };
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
          finish();
          break;
        case "error":
          patch((m) => ({ ...m, error: ev.message, pending: false }));
          finish();
          break;
      }
    };
    try {
      await api.qaAsk(question, ch);
    } catch (e) {
      patch((m) => ({ ...m, error: String(e), pending: false }));
      finish();
    }
  },
}));
