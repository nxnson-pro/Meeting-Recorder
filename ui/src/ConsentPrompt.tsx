import { useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { getCurrentWindow } from "@tauri-apps/api/window";

/** Seconds before the prompt closes by itself; no answer = do NOT record (mirrors mr-core). */
const TIMEOUT_S = 60;

export function ConsentPrompt({ promptId }: { promptId: number }) {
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
        <span className="dot" /> Phát hiện cuộc họp Teams
      </div>
      <p className="consent-question">Ghi âm cuộc họp này?</p>
      <p className="consent-note">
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
