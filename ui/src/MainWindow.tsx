import { useCallback, useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import Markdown from "react-markdown";
import remarkGfm from "remark-gfm";

type MeetingRow = {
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
};

type AiStatus = {
  whisperReady: boolean;
  vadReady: boolean;
  download: [number, number] | null;
  downloadError: string | null;
  ollamaReady: boolean;
  ollamaModel: string;
  meetingsDir: string;
  modelsDir: string;
};

const REFRESH_MS = 3000;

function formatDate(iso: string): string {
  const d = new Date(iso);
  return d.toLocaleString("vi-VN", { day: "2-digit", month: "2-digit", year: "numeric", hour: "2-digit", minute: "2-digit" });
}

function formatDuration(ms: number | null): string {
  if (ms == null || ms < 0) return "";
  const m = Math.round(ms / 60000);
  return m < 60 ? `${Math.max(m, 1)} phút` : `${Math.floor(m / 60)} giờ ${m % 60} phút`;
}

// Notes are generated from meeting audio: render Markdown only, never raw HTML,
// links or images.
const SAFE_ELEMENTS = ["a", "img"];

export function MainWindow() {
  const [tab, setTab] = useState<"meetings" | "settings">("meetings");
  const [meetings, setMeetings] = useState<MeetingRow[]>([]);
  const [selected, setSelected] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);

  const refresh = useCallback(() => {
    invoke<MeetingRow[]>("list_meetings")
      .then(setMeetings)
      .catch((e) => setError(String(e)));
  }, []);

  useEffect(() => {
    refresh();
    const t = window.setInterval(refresh, REFRESH_MS);
    return () => window.clearInterval(t);
  }, [refresh]);

  useEffect(() => {
    if (selected == null && meetings.length > 0) setSelected(meetings[0].id);
  }, [meetings, selected]);

  const current = meetings.find((m) => m.id === selected) ?? null;

  return (
    <div className="main">
      <aside className="sidebar">
        <div className="tabs">
          <button className={tab === "meetings" ? "tab active" : "tab"} onClick={() => setTab("meetings")}>
            Cuộc họp
          </button>
          <button className={tab === "settings" ? "tab active" : "tab"} onClick={() => setTab("settings")}>
            AI &amp; cài đặt
          </button>
        </div>
        {tab === "meetings" && (
          <ul className="meeting-list">
            {meetings.length === 0 && <li className="empty">Chưa có cuộc họp nào.</li>}
            {meetings.map((m) => (
              <li
                key={m.id}
                className={m.id === selected ? "meeting selected" : "meeting"}
                onClick={() => setSelected(m.id)}
              >
                <div className="meeting-title">{m.title}</div>
                <div className="meeting-meta">
                  {formatDate(m.startedAt)} {m.durationMs != null && `· ${formatDuration(m.durationMs)}`}
                </div>
                <span className={`badge ${m.state}`}>
                  {m.statusText}
                  {m.progress != null && ` ${m.progress}%`}
                </span>
              </li>
            ))}
          </ul>
        )}
      </aside>
      <main className="content">
        {error && (
          <div className="error" onClick={() => setError(null)}>
            {error}
          </div>
        )}
        {tab === "settings" ? (
          <Settings onError={setError} />
        ) : current ? (
          <MeetingDetail key={current.id} meeting={current} onChanged={refresh} onError={setError} />
        ) : (
          <p className="placeholder">Chọn một cuộc họp ở bên trái.</p>
        )}
      </main>
    </div>
  );
}

function MeetingDetail({
  meeting,
  onChanged,
  onError,
}: {
  meeting: MeetingRow;
  onChanged: () => void;
  onError: (e: string) => void;
}) {
  const [view, setView] = useState<"note" | "transcript" | "raw">(meeting.hasNote ? "note" : "transcript");
  const [text, setText] = useState<string>("");
  const reloadKey = `${meeting.state}-${meeting.hasNote}-${meeting.hasTranscript}`;

  useEffect(() => {
    invoke<string>("read_meeting_text", { id: meeting.id, kind: view })
      .then(setText)
      .catch((e) => onError(String(e)));
  }, [meeting.id, view, reloadKey, onError]);

  const act = (cmd: string, args: Record<string, unknown>) =>
    invoke(cmd, { id: meeting.id, ...args })
      .then(onChanged)
      .catch((e) => onError(String(e)));

  const busy = meeting.state === "working" || meeting.state === "recording" || meeting.state === "queued";

  return (
    <div className="detail">
      <header className="detail-header">
        <div>
          <h1>{meeting.title}</h1>
          <div className="meeting-meta">
            {formatDate(meeting.startedAt)} {meeting.durationMs != null && `· ${formatDuration(meeting.durationMs)}`} ·{" "}
            {meeting.statusText}
            {meeting.progress != null && ` ${meeting.progress}%`}
          </div>
        </div>
        <div className="actions">
          {meeting.state === "failed" && (
            <button className="primary" onClick={() => act("retry_meeting", {})}>
              Thử lại
            </button>
          )}
          <button className="secondary" onClick={() => act("open_meeting_folder", {})}>
            Mở thư mục
          </button>
          <button
            className="secondary"
            disabled={!meeting.canRerun || busy || !meeting.hasTranscript}
            onClick={() => act("rerun_meeting", { from: "note" })}
            title="Chạy lại AI tóm tắt từ transcript hiện có"
          >
            Tạo lại ghi chú
          </button>
          <button
            className="secondary"
            disabled={!meeting.canRerun || busy || !meeting.hasAudio}
            onClick={() => act("rerun_meeting", { from: "transcript" })}
            title={
              meeting.hasAudio
                ? "Nhận dạng giọng nói lại từ file ghi âm, rồi tạo ghi chú"
                : "File ghi âm đã được dọn (quá 30 ngày)"
            }
          >
            Tạo lại transcript
          </button>
        </div>
      </header>
      <div className="subtabs">
        <button className={view === "note" ? "tab active" : "tab"} onClick={() => setView("note")}>
          Ghi chú
        </button>
        <button className={view === "transcript" ? "tab active" : "tab"} onClick={() => setView("transcript")}>
          Transcript
        </button>
        {meeting.hasRaw && (
          <button
            className={view === "raw" ? "tab active" : "tab"}
            onClick={() => setView("raw")}
            title="Transcript trước khi AI sửa chính tả"
          >
            Bản gốc
          </button>
        )}
      </div>
      <div className="doc">
        {text === "" ? (
          <p className="placeholder">
            {view === "note" ? "Chưa có ghi chú." : view === "raw" ? "Không có bản gốc." : "Chưa có transcript."}
            {busy && " Đang xử lý…"}
          </p>
        ) : view === "note" ? (
          <div className="markdown">
            <Markdown remarkPlugins={[remarkGfm]} skipHtml disallowedElements={SAFE_ELEMENTS} unwrapDisallowed>
              {text}
            </Markdown>
          </div>
        ) : (
          <pre className="transcript">{text}</pre>
        )}
      </div>
    </div>
  );
}

type AppSettings = { glossary: string; correctTranscript: boolean };

function AccuracySettings({ onError }: { onError: (e: string) => void }) {
  const [saved, setSaved] = useState<AppSettings | null>(null);
  const [glossary, setGlossary] = useState("");
  const [note, setNote] = useState("");

  useEffect(() => {
    invoke<AppSettings>("get_settings")
      .then((s) => {
        setSaved(s);
        setGlossary(s.glossary);
      })
      .catch((e) => onError(String(e)));
  }, [onError]);

  const save = (next: AppSettings) =>
    invoke<AppSettings>("set_settings", { settings: next })
      .then((s) => {
        setSaved(s);
        setGlossary(s.glossary);
        setNote("Đã lưu. Áp dụng cho các cuộc họp xử lý từ bây giờ.");
      })
      .catch((e) => onError(String(e)));

  if (!saved) return null;
  return (
    <section>
      <h2>Độ chính xác transcript</h2>
      <p className="muted">
        Từ điển: tên người, tên dự án, sản phẩm, thuật ngữ hay xuất hiện trong cuộc họp (cách nhau bằng dấu phẩy hoặc
        xuống dòng). Whisper dùng nó để nghe đúng hơn, AI dùng nó khi sửa chính tả.
      </p>
      <textarea
        className="glossary"
        rows={4}
        maxLength={1000}
        placeholder="Ví dụ: Minh, chị Lan, Kubernetes, sprint review, pull request, QA, FPT Smart Cloud"
        value={glossary}
        onChange={(e) => {
          setGlossary(e.target.value);
          setNote("");
        }}
      />
      <div className="row">
        <button
          className="primary"
          disabled={glossary === saved.glossary}
          onClick={() => save({ ...saved, glossary })}
        >
          Lưu từ điển
        </button>
        {note && <span className="muted">{note}</span>}
      </div>
      <label className="check">
        <input
          type="checkbox"
          checked={saved.correctTranscript}
          onChange={(e) => save({ ...saved, glossary: saved.glossary, correctTranscript: e.target.checked })}
        />{" "}
        AI sửa chính tả, dấu câu và từ nghe nhầm trong transcript (bản gốc vẫn được giữ, xem ở tab “Bản gốc”)
      </label>
      <p className="muted">
        Nhận dạng giọng nói dùng beam search và ngữ cảnh câu trước để chính xác hơn (chậm hơn khoảng 1,5–2 lần so với
        trước).
      </p>
    </section>
  );
}

function Settings({ onError }: { onError: (e: string) => void }) {
  const [status, setStatus] = useState<AiStatus | null>(null);
  const [autostart, setAutostart] = useState<boolean | null>(null);

  useEffect(() => {
    invoke<boolean>("get_autostart")
      .then(setAutostart)
      .catch((e) => onError(String(e)));
  }, [onError]);

  const toggleAutostart = (enabled: boolean) =>
    invoke("set_autostart", { enabled })
      .then(() => setAutostart(enabled))
      .catch((e) => onError(String(e)));

  const load = useCallback(() => {
    invoke<AiStatus>("ai_status")
      .then(setStatus)
      .catch((e) => onError(String(e)));
  }, [onError]);

  useEffect(() => {
    load();
    const t = window.setInterval(load, 2000);
    return () => window.clearInterval(t);
  }, [load]);

  if (!status) return <p className="placeholder">Đang kiểm tra…</p>;
  const modelsReady = status.whisperReady && status.vadReady;
  const pct = status.download ? Math.floor((status.download[0] * 100) / Math.max(status.download[1], 1)) : null;

  return (
    <div className="settings">
      <h1>AI chạy trên máy</h1>
      <section>
        <h2>Nhận dạng giọng nói (whisper large-v3-turbo)</h2>
        <p>
          {modelsReady ? "✅ Đã sẵn sàng." : "⚠️ Chưa có model (≈ 575 MB, tải một lần, kiểm tra SHA-256)."}
        </p>
        {!modelsReady && (
          <button
            className="primary"
            disabled={pct != null}
            onClick={() =>
              invoke("download_models")
                .then(load)
                .catch((e) => onError(String(e)))
            }
          >
            {pct != null ? `Đang tải… ${pct}%` : "Tải model"}
          </button>
        )}
        {status.downloadError && <p className="error-text">{status.downloadError}</p>}
      </section>
      <section>
        <h2>Tóm tắt cuộc họp (Ollama · {status.ollamaModel})</h2>
        {status.ollamaReady ? (
          <p>✅ Ollama đang chạy và đã có model.</p>
        ) : (
          <>
            <p>⚠️ Chưa kết nối được Ollama hoặc chưa có model. Cài Ollama rồi chạy trong Terminal:</p>
            <pre className="code">ollama pull {status.ollamaModel}</pre>
            <p className="muted">App tự khởi động `ollama serve` khi cần tóm tắt.</p>
          </>
        )}
      </section>
      <AccuracySettings onError={onError} />
      <section>
        <h2>Khởi động</h2>
        <label className="check">
          <input
            type="checkbox"
            checked={autostart ?? false}
            disabled={autostart == null}
            onChange={(e) => toggleAutostart(e.target.checked)}
          />{" "}
          Mở Meeting Recorder khi đăng nhập (để tự phát hiện cuộc họp Teams)
        </label>
      </section>
      <section>
        <h2>Lưu trữ</h2>
        <p className="muted">
          Bản ghi: {status.meetingsDir}
          <br />
          File âm thanh (đã có transcript) được chuyển vào Thùng rác sau 30 ngày; transcript và ghi chú được giữ lại.
        </p>
        <button
          className="secondary"
          onClick={() => invoke("open_meeting_folder", { id: null }).catch((e) => onError(String(e)))}
        >
          Mở thư mục bản ghi
        </button>
      </section>
      <section>
        <h2>Quyền riêng tư</h2>
        <p className="muted">
          Âm thanh, transcript và ghi chú chỉ nằm trên máy này. App chỉ dùng mạng khi bạn bấm “Tải model”. Hãy thông
          báo cho người tham gia trước khi ghi âm.
        </p>
      </section>
    </div>
  );
}
