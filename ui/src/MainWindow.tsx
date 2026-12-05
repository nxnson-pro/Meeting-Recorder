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
const BLOCKED_ELEMENTS = ["a", "img"];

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

type TranscriptLine = { speaker: string; startMs: number; text: string };

function formatClock(ms: number): string {
  const t = Math.floor(ms / 1000);
  const pad = (n: number) => String(n).padStart(2, "0");
  return `${pad(Math.floor(t / 3600))}:${pad(Math.floor(t / 60) % 60)}:${pad(t % 60)}`;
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
  const [loadCount, setLoadCount] = useState(0);
  // editing: the note as Markdown, or the transcript as one text per line
  const [noteDraft, setNoteDraft] = useState<string | null>(null);
  const [lines, setLines] = useState<TranscriptLine[] | null>(null);
  const [saving, setSaving] = useState(false);
  const [confirm, setConfirm] = useState<"note" | "transcript" | null>(null);
  const reloadKey = `${meeting.state}-${meeting.hasNote}-${meeting.hasTranscript}-${loadCount}`;
  const editing = noteDraft != null || lines != null;

  // text always belongs to `shown`: never edit (and save) one tab's text as another's
  const [shown, setShown] = useState<string>("");
  useEffect(() => {
    invoke<string>("read_meeting_text", { id: meeting.id, kind: view })
      .then((t) => {
        setText(t);
        setShown(view);
      })
      .catch((e) => {
        setShown("");
        onError(String(e));
      });
  }, [meeting.id, view, reloadKey, onError]);

  const act = (cmd: string, args: Record<string, unknown>) =>
    invoke(cmd, { id: meeting.id, ...args })
      .then(onChanged)
      .catch((e) => onError(String(e)));

  const busy = meeting.state === "working" || meeting.state === "recording" || meeting.state === "queued";
  const canEdit = meeting.state === "done" && shown === view && text !== "" && view !== "raw";

  const startEdit = () => {
    if (view === "note") {
      setNoteDraft(text);
    } else {
      invoke<TranscriptLine[]>("get_transcript_lines", { id: meeting.id })
        .then(setLines)
        .catch((e) => onError(String(e)));
    }
  };
  const cancelEdit = () => {
    setNoteDraft(null);
    setLines(null);
  };
  const saveEdit = () => {
    setSaving(true);
    const call =
      noteDraft != null
        ? invoke("save_note", { id: meeting.id, text: noteDraft })
        : invoke("save_transcript_lines", { id: meeting.id, texts: (lines ?? []).map((l) => l.text) });
    call
      .then(() => {
        cancelEdit();
        setLoadCount((n) => n + 1);
        onChanged();
      })
      .catch((e) => onError(String(e)))
      .finally(() => setSaving(false));
  };

  const rerun = (from: "note" | "transcript") => {
    setConfirm(null);
    act("rerun_meeting", { from });
  };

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
            <button className="primary" disabled={editing} onClick={() => act("retry_meeting", {})}>
              Thử lại
            </button>
          )}
          <button className="secondary" onClick={() => act("open_meeting_folder", {})}>
            Mở thư mục
          </button>
          <button
            className="secondary"
            disabled={!meeting.canRerun || busy || !meeting.hasTranscript || editing}
            onClick={() => setConfirm("note")}
            title="Chạy lại AI tóm tắt từ transcript hiện có"
          >
            Tạo lại ghi chú
          </button>
          <button
            className="secondary"
            disabled={!meeting.canRerun || busy || !meeting.hasAudio || editing}
            onClick={() => setConfirm("transcript")}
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
      {confirm && !editing && (
        <div className="confirm">
          <span>
            {confirm === "note"
              ? "Ghi chú hiện tại, kể cả phần bạn đã sửa tay, sẽ bị thay bằng ghi chú AI mới."
              : "Transcript và ghi chú hiện tại, kể cả phần bạn đã sửa tay, sẽ bị thay bằng bản tạo lại từ file ghi âm."}
          </span>
          <button className="primary" onClick={() => rerun(confirm)}>
            Tạo lại
          </button>
          <button className="secondary" onClick={() => setConfirm(null)}>
            Huỷ
          </button>
        </div>
      )}
      <div className="subtabs">
        <button className={view === "note" ? "tab active" : "tab"} disabled={editing} onClick={() => setView("note")}>
          Ghi chú
        </button>
        <button
          className={view === "transcript" ? "tab active" : "tab"}
          disabled={editing}
          onClick={() => setView("transcript")}
        >
          Transcript
        </button>
        {meeting.hasRaw && (
          <button
            className={view === "raw" ? "tab active" : "tab"}
            disabled={editing}
            onClick={() => setView("raw")}
            title="Transcript trước khi AI sửa chính tả"
          >
            Bản gốc
          </button>
        )}
        <span className="spacer" />
        {editing ? (
          <>
            <button className="secondary" disabled={saving} onClick={cancelEdit}>
              Huỷ
            </button>
            <button className="primary" disabled={saving} onClick={saveEdit}>
              {saving ? "Đang lưu…" : "Lưu"}
            </button>
          </>
        ) : (
          <button
            className="secondary"
            disabled={!canEdit}
            onClick={startEdit}
            title={canEdit ? "Sửa trực tiếp nội dung" : "Chỉ sửa được khi cuộc họp đã xử lý xong"}
          >
            Sửa
          </button>
        )}
      </div>
      <div className="doc">
        {noteDraft != null ? (
          <>
            <p className="muted hint">
              Định dạng Markdown: <code>## Tiêu đề</code>, <code>- gạch đầu dòng</code>, <code>**đậm**</code>.
            </p>
            <textarea
              className="editor"
              value={noteDraft}
              onChange={(e) => setNoteDraft(e.target.value)}
              spellCheck={false}
              autoFocus
            />
          </>
        ) : lines != null ? (
          <>
            <p className="muted hint">Sửa nội dung từng câu. Xoá trống một câu để bỏ câu đó.</p>
            <div className="tlines">
              {lines.map((l, i) => (
                <div className="tline" key={i}>
                  <span className="tmeta">
                    [{formatClock(l.startMs)}] {l.speaker}
                  </span>
                  <textarea
                    rows={Math.max(1, Math.ceil(l.text.length / 90))}
                    value={l.text}
                    onChange={(e) =>
                      setLines((cur) => cur && cur.map((x, j) => (j === i ? { ...x, text: e.target.value } : x)))
                    }
                  />
                </div>
              ))}
            </div>
          </>
        ) : text === "" ? (
          <p className="placeholder">
            {view === "note" ? "Chưa có ghi chú." : view === "raw" ? "Không có bản gốc." : "Chưa có transcript."}
            {busy && " Đang xử lý…"}
          </p>
        ) : view === "note" ? (
          <div className="markdown">
            <Markdown remarkPlugins={[remarkGfm]} skipHtml disallowedElements={BLOCKED_ELEMENTS} unwrapDisallowed>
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

type AppSettings = { glossary: string; correctTranscript: boolean; llmModel: string };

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

  const save = (patch: Partial<AppSettings>) =>
    invoke<AppSettings>("set_settings", { patch })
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
          onClick={() => save({ glossary })}
        >
          Lưu từ điển
        </button>
        {note && <span className="muted">{note}</span>}
      </div>
      <label className="check">
        <input
          type="checkbox"
          checked={saved.correctTranscript}
          onChange={(e) => save({ correctTranscript: e.target.checked })}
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

type LlmChoice = { name: string; sizeGb: number; minRamGb: number; license: string; note: string; installed: boolean };
type LlmModels = {
  catalog: LlmChoice[];
  otherInstalled: string[];
  selected: string;
  ollamaRunning: boolean;
  pulling: [string, number, number] | null;
  pullError: string | null;
};

function LlmSettings({ onError }: { onError: (e: string) => void }) {
  const [models, setModels] = useState<LlmModels | null>(null);

  const load = useCallback(() => {
    invoke<LlmModels>("llm_models")
      .then(setModels)
      .catch((e) => onError(String(e)));
  }, [onError]);

  useEffect(() => {
    load();
    const t = window.setInterval(load, 2000);
    return () => window.clearInterval(t);
  }, [load]);

  if (!models) return null;
  const select = (name: string) =>
    invoke("set_settings", { patch: { llmModel: name } })
      .then(load)
      .catch((e) => onError(String(e)));
  const pull = (name: string) =>
    invoke("pull_llm_model", { name })
      .then(load)
      .catch((e) => onError(String(e)));
  const pulling = models.pulling;
  const pct = pulling && pulling[2] > 0 ? Math.floor((pulling[1] * 100) / pulling[2]) : null;
  const selectedInstalled =
    models.catalog.some((m) => m.name === models.selected && m.installed) || models.otherInstalled.includes(models.selected);

  return (
    <section>
      <h2>AI viết biên bản và sửa chính tả (chạy trên máy qua Ollama)</h2>
      {!models.ollamaRunning && (
        <p>
          ⚠️ Chưa kết nối được Ollama. Cài Ollama từ <span className="code">ollama.com</span> rồi mở lại trang này; app tự
          khởi động Ollama khi cần.
        </p>
      )}
      {models.ollamaRunning && !selectedInstalled && (
        <p className="error-text">Model đang chọn ({models.selected}) chưa được tải — bấm “Tải” bên dưới.</p>
      )}
      <div className="models">
        {models.catalog.map((m) => {
          const isPulling = pulling?.[0] === m.name;
          return (
            <label key={m.name} className={m.name === models.selected ? "model selected" : "model"}>
              <input
                type="radio"
                name="llm"
                checked={m.name === models.selected}
                onChange={() => select(m.name)}
              />
              <div className="info">
                <div className="name">{m.name}</div>
                <div>{m.note}</div>
                <div className="meta">
                  {m.sizeGb} GB · nên có từ {m.minRamGb} GB RAM · giấy phép {m.license}
                </div>
              </div>
              {m.installed ? (
                <span className="badge done">Đã tải</span>
              ) : (
                <button
                  className="secondary"
                  disabled={pulling != null}
                  onClick={(e) => {
                    e.preventDefault();
                    pull(m.name);
                  }}
                >
                  {isPulling ? (pct != null ? `Đang tải… ${pct}%` : "Đang tải…") : "Tải"}
                </button>
              )}
            </label>
          );
        })}
        {models.otherInstalled.map((name) => (
          <label key={name} className={name === models.selected ? "model selected" : "model"}>
            <input type="radio" name="llm" checked={name === models.selected} onChange={() => select(name)} />
            <div className="info">
              <div className="name">{name}</div>
              <div className="meta">Model bạn tự tải bằng Ollama — chất lượng biên bản chưa được kiểm tra.</div>
            </div>
            <span className="badge done">Đã tải</span>
          </label>
        ))}
      </div>
      {models.pullError && <p className="error-text">{models.pullError}</p>}
      <p className="muted">
        Tất cả model đều miễn phí và chạy hoàn toàn trên máy. Model lớn hơn viết biên bản tốt hơn nhưng chậm hơn và
        cần nhiều RAM hơn. Đổi model chỉ áp dụng cho các cuộc họp xử lý sau đó; muốn làm lại ghi chú cũ, bấm “Tạo lại ghi
        chú”. Model đã tải chiếm dung lượng ổ đĩa; xoá bằng lệnh <span className="code">ollama rm tên-model</span>.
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
      <LlmSettings onError={onError} />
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
