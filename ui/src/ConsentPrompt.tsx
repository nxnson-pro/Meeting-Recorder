import { useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { getCurrentWindow } from "@tauri-apps/api/window";

/** Seconds before the prompt closes by itself; no answer = do NOT record (mirrors mr-core). */
const TIMEOUT_S = 60;

const APP_LABEL: Record<string, string> = {
  teams: "Teams",
  zoom: "Zoom",
  zalo: "Zalo",
  browser: "trên trình duyệt",
};

export function ConsentPrompt({ promptId, app }: { promptId: number; app: string }) {
  const [left, setLeft] = useState(TIMEOUT_S);
  const [busy, setBusy] = useState(false);

  useEffect(() => {
    const t = window.setInterval(() => setLeft((s) => Math.max(0, s - 1)), 1000);
    return () => window.clearInterval(t);
  }, []);

  async function answer(accept: boolean) {
    if (busy) return;
    setBusy(true); // stays disabled: one answer per prompt
    try {
      await invoke("consent_answer", { promptId, accept });
    } finally {
      // The app also closes this window; closing here too covers stale prompts.
      await getCurrentWindow().close();
    }
  }

  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") void answer(false);
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  });

  return (
    <div className="consent" data-tauri-drag-region>
      <div className="consent-title" data-tauri-drag-region>
        <span className="dot" /> Phát hiện cuộc họp {APP_LABEL[app] ?? ""}
      </div>
      <p className="consent-question">Ghi âm cuộc họp này?</p>
      <p className="consent-note">
        {app === "browser"
          ? "Toàn bộ âm thanh trình duyệt (kể cả tab khác) sẽ được ghi. "
          : ""}
        Hãy thông báo cho những người tham gia rằng cuộc họp đang được ghi âm. Dữ liệu chỉ lưu
        trên máy này.
      </p>
      <div className="consent-actions">
        <button className="secondary" disabled={busy} onClick={() => answer(false)}>
          Không ({left}s)
        </button>
        <button className="primary" disabled={busy} onClick={() => answer(true)} autoFocus>
          Ghi âm
        </button>
      </div>
    </div>
  );
}
