// Client HTTP + WebSocket vers le backend Akastan.
export const API = process.env.NEXT_PUBLIC_AKASTAN_API ?? "http://localhost:8310";

export type Level = "SILENCE" | "DASHBOARD" | "NOTIFY" | "CALL";
export type FeedItem = { id: string; topic: string; level: Level; source: string; title: string; body: string; reason: string; created_at: string };
export type PendingAction = { id: string; name: string; summary: string; status: string; params: Record<string, unknown>; origin: string; created_at: string; expires_at?: string; result?: { ok: boolean; error?: string } };
export type CalEvent = { id: string; title: string; start: { dateTime?: string; date?: string }; end: { dateTime?: string; date?: string }; location?: string; link?: string; attendees: number };
export type BankAccount = { account_id: string; balance: number; projected: number; threshold: number; upcoming: { date: string; amount: number; label: string }[] };
export type Dashboard = {
  feed: FeedItem[];
  pending: PendingAction[];
  tasks: { id: string; title: string; due?: string }[];
  snapshots: {
    bank?: { accounts: BankAccount[] };
    gmail?: { unread: { id: string; from: string; subject: string }[] };
    calendar?: { upcoming: CalEvent[] };
    github?: { notifications: { id: string; repo: string; title: string; type: string; reason: string }[] };
  };
  connectors: Record<string, ConnectorStatus>;
};
export type ConnectorStatus = { enabled: boolean; poll_minutes: number; at?: string; ok?: boolean; error?: string; events?: number; alerts?: number };
export type Briefing = { date: string; text: string; audio: string | null };
export type ChatMessage = { role: "user" | "assistant"; content: string };

export function getToken(): string {
  if (typeof window === "undefined") return "";
  // frontend/.env.local (non versionné). window.prompt n'existe pas dans la WebView Tauri macOS.
  if (process.env.NEXT_PUBLIC_AKASTAN_TOKEN) return process.env.NEXT_PUBLIC_AKASTAN_TOKEN;
  let t = localStorage.getItem("akastan_token");
  if (!t) {
    t = window.prompt("Token API Akastan (AKASTAN_API_TOKEN) :") ?? "";
    localStorage.setItem("akastan_token", t);
  }
  return t;
}

export class ApiError extends Error {
  constructor(public status: number, public detail: unknown) {
    super(`HTTP ${status}`);
  }
}

export async function api<T>(path: string, init?: RequestInit & { json?: unknown }): Promise<T> {
  const res = await fetch(`${API}${path}`, {
    ...init,
    method: init?.method ?? (init?.json !== undefined ? "POST" : "GET"),
    headers: { Authorization: `Bearer ${getToken()}`, "Content-Type": "application/json", ...init?.headers },
    body: init?.json !== undefined ? JSON.stringify(init.json) : init?.body,
  });
  if (res.status === 401) localStorage.removeItem("akastan_token");
  if (!res.ok) throw new ApiError(res.status, (await res.json().catch(() => ({}))).detail);
  return res.json();
}

export function connectWs(onMessage: (msg: { type: string; [k: string]: unknown }) => void): () => void {
  let ws: WebSocket | null = null;
  let stopped = false;
  let retry = 1000;
  const open = () => {
    ws = new WebSocket(`${API.replace(/^http/, "ws")}/ws?token=${encodeURIComponent(getToken())}`);
    ws.onopen = () => {
      retry = 1000;
      ws?.send(JSON.stringify({ type: "hello", first_activity: isFirstActivityToday() }));
    };
    ws.onmessage = (e) => onMessage(JSON.parse(e.data));
    ws.onclose = () => {
      if (!stopped) setTimeout(open, (retry = Math.min(retry * 2, 30000)));
    };
  };
  open();
  return () => {
    stopped = true;
    ws?.close();
  };
}

/** Vrai une seule fois par jour, après 5 h : déclenche le briefing au premier login/réveil. */
export function isFirstActivityToday(): boolean {
  const now = new Date();
  if (now.getHours() < 5) return false;
  const today = now.toISOString().slice(0, 10);
  if (localStorage.getItem("akastan_last_active") === today) return false;
  localStorage.setItem("akastan_last_active", today);
  return true;
}
