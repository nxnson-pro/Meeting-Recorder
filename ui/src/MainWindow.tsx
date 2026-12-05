import { useCallback, useEffect, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import Markdown from "react-markdown";
import remarkGfm from "remark-gfm";
import {
  AskPanel,
  BLOCKED_ELEMENTS,
  DigestView,
  ExportMenu,
  SearchResults,
  foldVi,
  useClipPlayer,
  type QA,
  type SearchHit,
} from "./tools";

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
  meetingType: MeetingType;
  speakerNames: { me: string; others: string };
  sourceApp: string | null;
};

type MeetingType = "general" | "standup" | "one_on_one" | "requirement_review" | "customer";
const MEETING_TYPES: [MeetingType, string][] = [
  ["general", "Chung"],
  ["standup", "Daily standup"],
  ["one_on_one", "1-1"],
  ["requirement_review", "Review yêu cầu"],
  ["customer", "Gặp khách hàng"],
];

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

/** Where to scroll after picking a search hit. */
type Jump = { id: string; kind: "note" | "transcript" | "title"; line: number; query: string; nonce: number };

export function MainWindow() {
  const [tab, setTab] = useState<"meetings" | "digest" | "settings">("meetings");
  const [query, setQuery] = useState("");
  const [jump, setJump] = useState<Jump | null>(null);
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
          <button className={tab === "digest" ? "tab active" : "tab"} onClick={() => setTab("digest")}>
            Tuần
          </button>
          <button className={tab === "settings" ? "tab active" : "tab"} onClick={() => setTab("settings")}>
            AI &amp; cài đặt
          </button>
        </div>
        {tab === "meetings" && (
          <div className="search">
            <input
              type="search"
              value={query}
              maxLength={200}
              placeholder="Tìm trong tất cả cuộc họp…"
              onChange={(e) => setQuery(e.target.value)}
            />
          </div>
        )}
        {tab === "meetings" && query.trim().length >= 2 && (
          <SearchResults
            query={query.trim()}
            onError={setError}
            onPick={(h: SearchHit, q: string) => {
              setSelected(h.id);
              setJump({ id: h.id, kind: h.kind, line: h.line, query: q, nonce: Date.now() });
            }}
          />
        )}
        {tab === "meetings" && query.trim().length < 2 && (
          <ul className="meeting-list">
            {meetings.length === 0 && <li className="empty">Chưa có cuộc họp nào.</li>}
            {meetings.map((m) => (
              <li
                key={m.id}
                className={m.id === selected ? "meeting selected" : "meeting"}
                onClick={() => {
                  setSelected(m.id);
                  setJump(null);
                }}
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
        ) : tab === "digest" ? (
          <DigestView onError={setError} />
        ) : current ? (
          <MeetingDetail
            key={current.id}
            meeting={current}
            jump={jump?.id === current.id ? jump : null}
            recordingActive={meetings.some((m) => m.state === "recording")}
            onChanged={refresh}
            onError={setError}
          />
        ) : (
          <p className="placeholder">Chọn một cuộc họp ở bên trái.</p>
        )}
      </main>
    </div>
  );
}

type TranscriptLine = { speaker: string; startMs: number; endMs: number; text: string };

function formatClock(ms: number): string {
  const t = Math.floor(ms / 1000);
  const pad = (n: number) => String(n).padStart(2, "0");
  return `${pad(Math.floor(t / 3600))}:${pad(Math.floor(t / 60) % 60)}:${pad(t % 60)}`;
}

function MeetingDetail({
  meeting,
  jump,
  recordingActive,
  onChanged,
  onError,
}: {
  meeting: MeetingRow;
  jump: Jump | null;
  recordingActive: boolean;
  onChanged: () => void;
  onError: (e: string) => void;
}) {
  const [view, setView] = useState<"note" | "transcript" | "raw" | "ask">(
    jump?.kind === "transcript" ? "transcript" : meeting.hasNote ? "note" : "transcript",
  );
  const [info, setInfo] = useState("");
  const [qa, setQa] = useState<QA[]>([]);
  const player = useClipPlayer(onError);
  // transcript shown as lines (click to play); loaded with the transcript text
  const [viewLines, setViewLines] = useState<TranscriptLine[]>([]);
  const docRef = useRef<HTMLDivElement | null>(null);
  const [target, setTarget] = useState<Jump | null>(jump);
  useEffect(() => {
    if (!jump) return;
    setTarget(jump);
    if (jump.kind === "transcript") setView("transcript");
    else if (jump.kind === "note") setView("note");
  }, [jump]);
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
    // the ask view needs the lines too (its time marks play the matching line)
    if (view === "ask" || view === "transcript") {
      invoke<TranscriptLine[]>("get_transcript_lines", { id: meeting.id })
        .then(setViewLines)
        .catch(() => setViewLines([]));
    }
    if (view === "ask") return;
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

  // scroll to (and flash) a search hit once its text is on screen
  useEffect(() => {
    if (!target || shown !== view || !docRef.current) return;
    let el: Element | null = null;
    if (view === "transcript" && target.kind === "transcript") {
      el = docRef.current.querySelector(`[data-line="${target.line}"]`);
    } else if (view === "note" && target.kind === "note") {
      const q = foldVi(target.query);
      el =
        Array.from(docRef.current.querySelectorAll(".markdown h1, .markdown h2, .markdown p, .markdown li, .markdown td")).find(
          (n) => foldVi(n.textContent ?? "").includes(q),
        ) ?? null;
    }
    if (el) {
      el.scrollIntoView({ block: "center" });
      el.classList.add("flash");
      const e = el;
      window.setTimeout(() => e.classList.remove("flash"), 2500);
      setTarget(null);
    }
  }, [target, shown, view, text, viewLines]);

  const playFrom = (ms: number) => {
    // the line containing ms (or the next one), played to its end
    const i = viewLines.findIndex((l) => l.endMs > ms);
    const line = i >= 0 ? viewLines[i] : null;
    if (recordingActive || !meeting.hasAudio) {
      onError("Không nghe lại được: đang ghi âm hoặc file ghi âm đã được dọn.");
      return;
    }
    if (view !== "ask" && i >= 0) setTarget({ id: meeting.id, kind: "transcript", line: i, query: "", nonce: Date.now() });
    player.play(meeting.id, `t${ms}`, ms, line ? Math.max(line.endMs, ms + 5000) : ms + 15000);
  };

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
  const [infoOpen, setInfoOpen] = useState(false);

  return (
    <div className="detail">
      <header className="detail-header">
        <div>
          <h1>{meeting.title}</h1>
          <div className="meeting-meta">
            {formatDate(meeting.startedAt)} {meeting.durationMs != null && `· ${formatDuration(meeting.durationMs)}`} ·{" "}
            {meeting.statusText}
            {meeting.progress != null && ` ${meeting.progress}%`}
            {meeting.sourceApp && ` · ${meeting.sourceApp}`}
            {meeting.meetingType !== "general" &&
              ` · ${MEETING_TYPES.find(([t]) => t === meeting.meetingType)?.[1] ?? ""}`}
          </div>
        </div>
        <div className="actions">
          {meeting.state === "failed" && (
            <button className="primary" disabled={editing} onClick={() => act("retry_meeting", {})}>
              Thử lại
            </button>
          )}
          <button
            className="secondary"
            disabled={meeting.state === "recording" || meeting.state === "working" || editing}
            onClick={() => setInfoOpen((o) => !o)}
            title="Đổi tên cuộc họp, tên người nói, loại cuộc họp"
          >
            Thông tin
          </button>
          <ExportMenu
            meetingId={meeting.id}
            hasNote={meeting.hasNote && !editing}
            onError={onError}
            onInfo={setInfo}
          />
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
      {info && (
        <p className="muted info" onClick={() => setInfo("")}>
          {info}
        </p>
      )}
      {infoOpen && !editing && (
        <MeetingInfoEditor
          meeting={meeting}
          onClose={() => setInfoOpen(false)}
          onSaved={(typeChanged) => {
            setInfoOpen(false);
            setLoadCount((n) => n + 1);
            onChanged();
            if (typeChanged && meeting.hasTranscript) setConfirm("note");
          }}
          onError={onError}
        />
      )}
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
        <button
          className={view === "ask" ? "tab active" : "tab"}
          disabled={editing || !meeting.hasTranscript}
          onClick={() => setView("ask")}
          title="Hỏi AI về nội dung cuộc họp"
        >
          Hỏi AI
        </button>
        <span className="spacer" />
        {view === "ask" ? null : editing ? (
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
      <div className="doc" ref={docRef}>
        {view === "ask" ? (
          <AskPanel meetingId={meeting.id} items={qa} setItems={setQa} onJump={playFrom} onError={onError} />
        ) : noteDraft != null ? (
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
        ) : view === "transcript" && viewLines.length > 0 ? (
          <div className="transcript lines">
            {viewLines.map((l, i) => {
              const key = `l${i}`;
              return (
                <div className="line" data-line={i} key={key}>
                  {meeting.hasAudio && !recordingActive && (
                    <button
                      className={player.playing === key ? "play on" : "play"}
                      title={player.playing === key ? "Dừng" : "Nghe lại đoạn này"}
                      onClick={() =>
                        player.playing === key ? player.stop() : player.play(meeting.id, key, l.startMs, l.endMs)
                      }
                    >
                      {player.playing === key ? "■" : "▶"}
                    </button>
                  )}
                  <span className="tmeta">
                    [{formatClock(l.startMs)}] {l.speaker}:
                  </span>{" "}
                  {l.text}
                </div>
              );
            })}
          </div>
        ) : (
          <pre className="transcript">{text}</pre>
        )}
      </div>
    </div>
  );
}

function MeetingInfoEditor({
  meeting,
  onClose,
  onSaved,
  onError,
}: {
  meeting: MeetingRow;
  onClose: () => void;
  onSaved: (typeChanged: boolean) => void;
  onError: (e: string) => void;
}) {
  const [title, setTitle] = useState(meeting.title);
  const [type, setType] = useState<MeetingType>(meeting.meetingType);
  const [me, setMe] = useState(meeting.speakerNames.me);
  const [others, setOthers] = useState(meeting.speakerNames.others);
  const [saving, setSaving] = useState(false);
  const save = () => {
    setSaving(true);
    invoke("set_meeting_info", {
      id: meeting.id,
      patch: { title, meetingType: type, speakerNames: { me, others } },
    })
      .then(() => onSaved(type !== meeting.meetingType))
      .catch((e) => onError(String(e)))
      .finally(() => setSaving(false));
  };
  return (
    <div className="info-editor">
      <label>
        Tên cuộc họp
        <input value={title} maxLength={120} onChange={(e) => setTitle(e.target.value)} />
      </label>
      <label>
        Loại cuộc họp (mẫu biên bản)
        <select value={type} onChange={(e) => setType(e.target.value as MeetingType)}>
          {MEETING_TYPES.map(([t, label]) => (
            <option key={t} value={t}>
              {label}
            </option>
          ))}
        </select>
      </label>
      <label>
        Tên thay cho “Tôi”
        <input value={me} maxLength={40} placeholder="Tôi" onChange={(e) => setMe(e.target.value)} />
      </label>
      <label>
        Tên thay cho “Người khác”
        <input value={others} maxLength={40} placeholder="Người khác" onChange={(e) => setOthers(e.target.value)} />
      </label>
      <p className="muted hint">
        Tên người nói áp dụng ngay cho transcript, ghi chú và file xuất. Đổi loại cuộc họp cần “Tạo lại ghi chú” để
        áp dụng mẫu mới.
      </p>
      <div className="row">
        <button className="primary" disabled={saving || title.trim() === ""} onClick={save}>
          {saving ? "Đang lưu…" : "Lưu"}
        </button>
        <button className="secondary" onClick={onClose}>
          Huỷ
        </button>
      </div>
    </div>
  );
}

type AppSettings = {
  glossary: string;
  correctTranscript: boolean;
  llmModel: string;
  watchApps: string[];
  myName: string;
  exportDir: string;
};

const WATCH_APPS: [string, string][] = [
  ["teams", "Microsoft Teams"],
  ["zoom", "Zoom"],
  ["browser", "Google Meet (Chrome, Edge, Firefox, Arc, Brave, Cốc Cốc…)"],
  ["zalo", "Zalo"],
];

function DetectionSettings({ onError }: { onError: (e: string) => void }) {
  const [saved, setSaved] = useState<AppSettings | null>(null);
  const [myName, setMyName] = useState("");
  useEffect(() => {
    invoke<AppSettings>("get_settings")
      .then((s) => {
        setSaved(s);
        setMyName(s.myName);
      })
      .catch((e) => onError(String(e)));
  }, [onError]);
  const save = (patch: Partial<AppSettings>) =>
    invoke<AppSettings>("set_settings", { patch })
      .then((s) => {
        setSaved(s);
        setMyName(s.myName);
      })
      .catch((e) => onError(String(e)));
  if (!saved) return null;
  const toggle = (app: string, on: boolean) =>
    save({ watchApps: on ? [...saved.watchApps, app] : saved.watchApps.filter((a) => a !== app) });
  return (
    <section>
      <h2>Phát hiện cuộc họp</h2>
      <p className="muted">
        Khi bạn vào cuộc gọi ở các app được chọn, Meeting Recorder hỏi có ghi âm không (luôn hỏi, không tự ghi). Chỉ
        tiếng của app đó được ghi, không ghi nhạc hay âm thanh khác.
      </p>
      {WATCH_APPS.map(([app, label]) => (
        <label className="check" key={app}>
          <input type="checkbox" checked={saved.watchApps.includes(app)} onChange={(e) => toggle(app, e.target.checked)} />{" "}
          {label}
        </label>
      ))}
      <p className="muted">
        Google Meet: app nhận ra khi trình duyệt đang dùng micro. Safari chưa được hỗ trợ.
      </p>
      <h2>Thư mục xuất (Obsidian)</h2>
      <p className="muted">
        “Xuất → Lưu vào thư mục Obsidian” ghi ghi chú (kèm thông tin ngày, loại họp, người tham gia) thành file .md vào
        thư mục này, ví dụ thư mục Meetings trong vault Obsidian.
      </p>
      <div className="row">
        <span className="code path">{saved.exportDir || "Chưa chọn"}</span>
        <button
          className="secondary"
          onClick={() =>
            invoke<string>("pick_export_dir")
              .then((dir) => setSaved((s) => (s ? { ...s, exportDir: dir } : s)))
              .catch((e) => onError(String(e)))
          }
        >
          Chọn thư mục…
        </button>
        {saved.exportDir && (
          <button className="secondary" onClick={() => save({ exportDir: "" })}>
            Bỏ chọn
          </button>
        )}
      </div>
      {/CloudStorage|Mobile Documents|OneDrive|Dropbox|Google Drive|iCloud/i.test(saved.exportDir) && (
        <p className="error-text">
          ⚠️ Thư mục này nằm trong ổ đồng bộ đám mây (OneDrive, iCloud, Dropbox…): ghi chú xuất ra sẽ được tải lên
          đám mây. Chỉ xuất những cuộc họp bạn được phép lưu ở đó.
        </p>
      )}
      <h2>Tên của bạn</h2>
      <p className="muted">Dùng thay cho “Tôi” trong transcript và ghi chú của các cuộc họp mới.</p>
      <div className="row">
        <input value={myName} maxLength={40} placeholder="Tôi" onChange={(e) => setMyName(e.target.value)} />
        <button className="primary" disabled={myName === saved.myName} onClick={() => save({ myName })}>
          Lưu tên
        </button>
      </div>
    </section>
  );
}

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
  const [confirmDelete, setConfirmDelete] = useState<string | null>(null);
  const [deleting, setDeleting] = useState<string | null>(null);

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
  const remove = (name: string) => {
    setConfirmDelete(null);
    setDeleting(name);
    invoke("delete_llm_model", { name })
      .then(load)
      .catch((e) => onError(String(e)))
      .finally(() => setDeleting(null));
  };
  const deleteControls = (name: string) =>
    confirmDelete === name ? (
      <span className="row nowrap">
        <button
          className="danger"
          onClick={(e) => {
            e.preventDefault();
            remove(name);
          }}
        >
          Xoá thật
        </button>
        <button
          className="secondary"
          onClick={(e) => {
            e.preventDefault();
            setConfirmDelete(null);
          }}
        >
          Huỷ
        </button>
      </span>
    ) : (
      <button
        className="secondary"
        disabled={pulling != null || deleting != null}
        title="Xoá model khỏi máy để giải phóng dung lượng (tải lại được bất cứ lúc nào)"
        onClick={(e) => {
          e.preventDefault();
          setConfirmDelete(name);
        }}
      >
        {deleting === name ? "Đang xoá…" : "Xoá"}
      </button>
    );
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
                {confirmDelete === m.name && (
                  <div className="error-text">
                    Xoá {m.name} khỏi máy?
                    {m.name === models.selected && " Đây là model đang dùng: xoá xong cần chọn hoặc tải model khác."}
                  </div>
                )}
              </div>
              {m.installed ? (
                <span className="row nowrap">
                  <span className="badge done">Đã tải</span>
                  {deleteControls(m.name)}
                </span>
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
              {confirmDelete === name && (
                <div className="error-text">
                  Xoá {name} khỏi máy?
                  {name === models.selected && " Đây là model đang dùng: xoá xong cần chọn hoặc tải model khác."}
                </div>
              )}
            </div>
            <span className="row nowrap">
              <span className="badge done">Đã tải</span>
              {deleteControls(name)}
            </span>
          </label>
        ))}
      </div>
      {models.pullError && <p className="error-text">{models.pullError}</p>}
      <p className="muted">
        Tất cả model đều miễn phí và chạy hoàn toàn trên máy. Model lớn hơn viết biên bản tốt hơn nhưng chậm hơn và
        cần nhiều RAM hơn. Đổi model chỉ áp dụng cho các cuộc họp xử lý sau đó; muốn làm lại ghi chú cũ, bấm “Tạo lại ghi
        chú”. Model đã tải chiếm dung lượng ổ đĩa: bấm “Xoá” ở model không dùng nữa để giải phóng.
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
      <DetectionSettings onError={onError} />
      <section>
        <h2>Khởi động</h2>
        <label className="check">
          <input
            type="checkbox"
            checked={autostart ?? false}
            disabled={autostart == null}
            onChange={(e) => toggleAutostart(e.target.checked)}
          />{" "}
          Mở Meeting Recorder khi đăng nhập (để tự phát hiện cuộc họp)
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
