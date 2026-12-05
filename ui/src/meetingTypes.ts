// Shared types and formatters for the main window.

export type MeetingRow = {
  id: string;
  title: string;
  startedAt: string;
  durationMs: number | null;
  state: "recording" | "queued" | "working" | "done" | "failed";
  statusText: string;
  progress: number | null;
  hasNote: boolean;
  hasTranscript: boolean;
  hasRaw: boolean;
  hasAudio: boolean;
  canRerun: boolean;
  meetingType: MeetingType;
  speakerNames: { me: string; others: string };
  sourceApp: string | null;
};

export type MeetingType = "general" | "standup" | "one_on_one" | "requirement_review" | "customer";
export const MEETING_TYPES: [MeetingType, string][] = [
  ["general", "Chung"],
  ["standup", "Daily standup"],
  ["one_on_one", "1-1"],
  ["requirement_review", "Review yêu cầu"],
  ["customer", "Gặp khách hàng"],
];

export type AiStatus = {
  whisperReady: boolean;
  vadReady: boolean;
  download: [number, number] | null;
  downloadError: string | null;
  ollamaReady: boolean;
  ollamaModel: string;
  meetingsDir: string;
  modelsDir: string;
};

export const REFRESH_MS = 3000;

export function formatDate(iso: string): string {
  const d = new Date(iso);
  return d.toLocaleString("vi-VN", { day: "2-digit", month: "2-digit", year: "numeric", hour: "2-digit", minute: "2-digit" });
}

export function formatDuration(ms: number | null): string {
  if (ms == null || ms < 0) return "";
  const m = Math.round(ms / 60000);
  return m < 60 ? `${Math.max(m, 1)} phút` : `${Math.floor(m / 60)} giờ ${m % 60} phút`;
}

/** Where to scroll after picking a search hit. */
export type Jump = { id: string; kind: "note" | "transcript" | "title"; line: number; query: string; nonce: number };

export type TranscriptLine = { speaker: string; startMs: number; endMs: number; text: string };

export function formatClock(ms: number): string {
  const t = Math.floor(ms / 1000);
  const pad = (n: number) => String(n).padStart(2, "0");
  return `${pad(Math.floor(t / 3600))}:${pad(Math.floor(t / 60) % 60)}:${pad(t % 60)}`;
}
