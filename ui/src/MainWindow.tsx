import { useCallback, useEffect, useRef, useState, type SetStateAction } from "react";
import { invoke } from "@tauri-apps/api/core";
import { clickable, DigestView, SearchResults, type QA, type SearchHit } from "./tools";
import { formatDate, formatDuration, REFRESH_MS, type Jump, type MeetingRow } from "./meetingTypes";
import { MeetingDetail } from "./MeetingDetail";
import { Settings } from "./Settings";

export function MainWindow() {
  const [tab, setTab] = useState<"meetings" | "digest" | "settings">("meetings");
  const [query, setQuery] = useState("");
  const [jump, setJump] = useState<Jump | null>(null);
  const [meetings, setMeetings] = useState<MeetingRow[]>([]);
  const [selected, setSelected] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  // questions per meeting, so the history survives switching meetings or tabs
  const [qaById, setQaById] = useState<Record<string, QA[]>>({});
  const setQaFor = useCallback(
    (id: string) => (update: SetStateAction<QA[]>) =>
      setQaById((cur) => ({ ...cur, [id]: typeof update === "function" ? update(cur[id] ?? []) : update })),
    [],
  );
  // unsaved edits in the open meeting hold every navigation until saved or cancelled
  const [editing, setEditing] = useState(false);
  const go = (action: () => void) => {
    if (editing) {
      setError("Đang sửa dở: bấm Lưu hoặc Huỷ trước khi chuyển.");
      return;
    }
    action();
  };

  // one poll at a time: a slow disk must not pile up requests
  const inFlight = useRef(false);
  const refresh = useCallback(() => {
    if (inFlight.current) return;
    inFlight.current = true;
    invoke<MeetingRow[]>("list_meetings")
      .then(setMeetings)
      .catch((e) => setError(String(e)))
      .finally(() => {
        inFlight.current = false;
      });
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
          <button className={tab === "meetings" ? "tab active" : "tab"} onClick={() => go(() => setTab("meetings"))}>
            Cuộc họp
          </button>
          <button className={tab === "digest" ? "tab active" : "tab"} onClick={() => go(() => setTab("digest"))}>
            Tuần
          </button>
          <button className={tab === "settings" ? "tab active" : "tab"} onClick={() => go(() => setTab("settings"))}>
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
            onPick={(h: SearchHit, q: string) =>
              go(() => {
                setSelected(h.id);
                setJump({ id: h.id, kind: h.kind, line: h.line, query: q, nonce: Date.now() });
              })
            }
          />
        )}
        {tab === "meetings" && query.trim().length < 2 && (
          <ul className="meeting-list">
            {meetings.length === 0 && <li className="empty">Chưa có cuộc họp nào.</li>}
            {meetings.map((m) => (
              <li
                key={m.id}
                className={m.id === selected ? "meeting selected" : "meeting"}
                aria-current={m.id === selected ? "true" : undefined}
                {...clickable(() =>
                  go(() => {
                    setSelected(m.id);
                    setJump(null);
                  }),
                )}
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
          <div className="error" title="Bấm để đóng" aria-live="polite" {...clickable(() => setError(null))}>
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
            qa={qaById[current.id] ?? []}
            setQa={setQaFor(current.id)}
            onEditing={setEditing}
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

