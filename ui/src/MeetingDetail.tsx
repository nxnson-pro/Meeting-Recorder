import { useEffect, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import Markdown from "react-markdown";
import remarkGfm from "remark-gfm";
import { AskPanel, BLOCKED_ELEMENTS, clickable, ExportMenu, foldVi, useClipPlayer, type QA } from "./tools";
import { formatClock, formatDate, formatDuration, MEETING_TYPES, type Jump, type MeetingRow, type MeetingType, type TranscriptLine } from "./meetingTypes";

export function MeetingDetail({
  meeting,
  jump,
  recordingActive,
  qa,
  setQa,
  onEditing,
  onChanged,
  onError,
}: {
  meeting: MeetingRow;
  jump: Jump | null;
  recordingActive: boolean;
  /** Questions asked about this meeting, kept by the parent so they survive navigation. */
  qa: QA[];
  setQa: React.Dispatch<React.SetStateAction<QA[]>>;
  /** Told whether there are unsaved edits, so the parent can hold navigation. */
  onEditing: (editing: boolean) => void;
  onChanged: () => void;
  onError: (e: string) => void;
}) {
  const [view, setView] = useState<"note" | "transcript" | "raw" | "ask">(
    jump?.kind === "transcript" ? "transcript" : meeting.hasNote ? "note" : "transcript",
  );
  const [info, setInfo] = useState("");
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
  useEffect(() => {
    onEditing(editing);
  }, [editing, onEditing]);
  useEffect(() => () => onEditing(false), [onEditing]);

  // text always belongs to `shown`: never edit (and save) one tab's text as another's
  const [shown, setShown] = useState<string>("");
  useEffect(() => {
    // a reply for a view the user already left must not land on the current one
    let live = true;
    // the ask view needs the lines too (its time marks play the matching line)
    if (view === "ask" || view === "transcript") {
      invoke<TranscriptLine[]>("get_transcript_lines", { id: meeting.id })
        .then((l) => live && setViewLines(l))
        .catch(() => live && setViewLines([]));
    }
    if (view !== "ask") {
      invoke<string>("read_meeting_text", { id: meeting.id, kind: view })
        .then((t) => {
          if (!live) return;
          setText(t);
          setShown(view);
        })
        .catch((e) => {
          if (!live) return;
          setShown("");
          onError(String(e));
        });
    }
    return () => {
      live = false;
    };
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
  // inline rename of the title (allowed at any time, even while recording)
  const [renaming, setRenaming] = useState<string | null>(null);
  const [renameSaving, setRenameSaving] = useState(false);
  const saveTitle = () => {
    const title = (renaming ?? "").trim();
    if (!title || title === meeting.title) {
      setRenaming(null);
      return;
    }
    setRenameSaving(true);
    invoke("set_meeting_info", { id: meeting.id, patch: { title } })
      .then(() => {
        setRenaming(null);
        setLoadCount((n) => n + 1); // the note's title line changed too
        onChanged();
      })
      .catch((e) => onError(String(e)))
      .finally(() => setRenameSaving(false));
  };

  return (
    <div className="detail">
      <header className="detail-header">
        <div>
          {renaming == null ? (
            <h1 className="title-row" onDoubleClick={() => setRenaming(meeting.title)}>
              {meeting.title}
              <button
                className="icon-button"
                title="Đổi tên"
                aria-label="Đổi tên cuộc họp"
                onClick={() => setRenaming(meeting.title)}
              >
                ✎
              </button>
            </h1>
          ) : (
            <div className="rename">
              <input
                autoFocus
                value={renaming}
                maxLength={120}
                aria-label="Tên cuộc họp"
                disabled={renameSaving}
                onFocus={(e) => e.target.select()}
                onChange={(e) => setRenaming(e.target.value)}
                onKeyDown={(e) => {
                  if (e.key === "Enter") saveTitle();
                  if (e.key === "Escape") setRenaming(null);
                }}
              />
              <button className="primary" disabled={renameSaving || renaming.trim() === ""} onClick={saveTitle}>
                {renameSaving ? "Đang lưu…" : "Lưu"}
              </button>
              <button className="secondary" disabled={renameSaving} onClick={() => setRenaming(null)}>
                Huỷ
              </button>
            </div>
          )}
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
        <p className="muted info" {...clickable(() => setInfo(""))}>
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
                      aria-label={player.playing === key ? "Dừng" : `Nghe lại đoạn ${formatClock(l.startMs)}`}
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

