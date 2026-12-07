// Search, playback, export, Q&A and weekly digest (UI side).
import { useCallback, useEffect, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import Markdown from "react-markdown";
import remarkGfm from "remark-gfm";

// Notes are generated from meeting audio: render Markdown only, never raw HTML, links or images.
export const BLOCKED_ELEMENTS = ["a", "img"];

/** Lowercase without Vietnamese diacritics (đ → d), for matching search hits in the page. */
/** Props that make a non-button element clickable with the mouse and the keyboard. */
export function clickable(action: () => void) {
  return {
    role: "button" as const,
    tabIndex: 0,
    onClick: action,
    onKeyDown: (e: React.KeyboardEvent) => {
      if (e.key === "Enter" || e.key === " ") {
        e.preventDefault();
        action();
      }
    },
  };
}

export function foldVi(s: string): string {
  return s.normalize("NFD").replace(/[̀-ͯ]/g, "").replace(/đ/g, "d").replace(/Đ/g, "d").toLowerCase();
}

export async function copyText(text: string): Promise<void> {
  try {
    await navigator.clipboard.writeText(text);
    return;
  } catch {
    // WebKit may refuse the async clipboard: fall back to a hidden textarea
  }
  const ta = document.createElement("textarea");
  ta.value = text;
  ta.style.position = "fixed";
  ta.style.opacity = "0";
  document.body.appendChild(ta);
  ta.select();
  const ok = document.execCommand("copy");
  document.body.removeChild(ta);
  if (!ok) throw new Error("không sao chép được");
}

export function parseClock(t: string): number | null {
  const p = t.split(":").map(Number);
  if (p.length !== 3 || p.some((n) => Number.isNaN(n))) return null;
  return ((p[0] * 60 + p[1]) * 60 + p[2]) * 1000;
}

/** One shared player: plays `start..end` of a meeting (mic + system mixed). */
export function useClipPlayer(onError: (e: string) => void) {
  const audio = useRef<HTMLAudioElement | null>(null);
  const url = useRef<string | null>(null);
  const [playing, setPlaying] = useState<string | null>(null);
  // every play/stop bumps this: a clip that arrives late for an older request is dropped
  const req = useRef(0);

  const stop = useCallback(() => {
    req.current += 1;
    audio.current?.pause();
    audio.current = null;
    if (url.current) URL.revokeObjectURL(url.current);
    url.current = null;
    setPlaying(null);
  }, []);

  useEffect(() => stop, [stop]);

  const play = useCallback(
    (id: string, key: string, startMs: number, endMs: number) => {
      stop();
      const mine = req.current;
      setPlaying(key);
      invoke<ArrayBuffer>("audio_clip", { id, startMs: Math.round(startMs), endMs: Math.round(endMs) })
        .then((buf) => {
          if (req.current !== mine) return;
          const u = URL.createObjectURL(new Blob([buf], { type: "audio/wav" }));
          url.current = u;
          const a = new Audio(u);
          audio.current = a;
          a.onended = () => {
            if (req.current !== mine) return;
            URL.revokeObjectURL(u);
            if (url.current === u) url.current = null;
            setPlaying((k) => (k === key ? null : k));
          };
          return a.play();
        })
        .catch((e) => {
          if (req.current !== mine) return;
          setPlaying(null);
          onError(String(e));
        });
    },
    [stop, onError],
  );

  return { play, stop, playing };
}

export type SearchHit = {
  id: string;
  title: string;
  startedAt: string;
  kind: "title" | "note" | "transcript";
  line: number;
  snippet: string;
};

const KIND_LABEL = { title: "Tên", note: "Ghi chú", transcript: "Transcript" } as const;

export function SearchResults({
  query,
  onPick,
  onError,
}: {
  query: string;
  onPick: (hit: SearchHit, query: string) => void;
  onError: (e: string) => void;
}) {
  const [hits, setHits] = useState<SearchHit[] | null>(null);
  const [hitsQuery, setHitsQuery] = useState("");
  useEffect(() => {
    let live = true;
    setHits(null);
    const t = window.setTimeout(() => {
      invoke<SearchHit[]>("search_meetings", { query })
        .then((h) => {
          if (!live) return;
          setHits(h);
          setHitsQuery(query);
        })
        .catch((e) => live && String(e) !== "SUPERSEDED" && onError(String(e)));
    }, 250);
    return () => {
      live = false;
      window.clearTimeout(t);
    };
  }, [query, onError]);

  if (hits == null) return <p className="empty">Đang tìm…</p>;
  if (hits.length === 0) return <p className="empty">Không tìm thấy “{query}”.</p>;
  return (
    <ul className="meeting-list">
      {hits.map((h, i) => (
        <li key={`${h.id}-${h.kind}-${h.line}-${i}`} className="meeting hit" {...clickable(() => onPick(h, hitsQuery))}>
          <div className="meeting-title">{h.title}</div>
          <div className="meeting-meta">
            {new Date(h.startedAt).toLocaleDateString("vi-VN")} · {KIND_LABEL[h.kind]}
          </div>
          {h.kind !== "title" && <div className="snippet">{h.snippet}</div>}
        </li>
      ))}
      {hits.length >= 200 && <li className="empty">Chỉ hiện 200 kết quả đầu tiên.</li>}
    </ul>
  );
}

type ExportProps = {
  meetingId: string;
  hasNote: boolean;
  onError: (e: string) => void;
  onInfo: (msg: string) => void;
};

export function ExportMenu({ meetingId, hasNote, onError, onInfo }: ExportProps) {
  const [open, setOpen] = useState(false);
  const [askOverwrite, setAskOverwrite] = useState(false);
  const run = (f: () => Promise<unknown>) => {
    setOpen(false);
    f().catch((e) => onError(String(e)));
  };
  const toFolder = (overwrite: boolean) =>
    invoke<string>("export_note_to_folder", { id: meetingId, overwrite })
      .then((p) => {
        setAskOverwrite(false);
        onInfo(`Đã lưu: ${p}`);
      })
      .catch((e) => {
        if (String(e) === "EXISTS") setAskOverwrite(true);
        else onError(String(e));
      });

  return (
    <span className="menu-wrap">
      <button
        className="secondary"
        disabled={!hasNote}
        title="Sao chép recap dạng văn bản (đánh số, gạch đầu dòng) để dán vào chat/email"
        onClick={() =>
          run(() =>
            invoke<string>("meeting_recap", { id: meetingId })
              .then(copyText)
              .then(() => onInfo("Đã sao chép recap — dán vào chat/email.")),
          )
        }
      >
        Sao chép recap
      </button>{" "}
      <button className="secondary" disabled={!hasNote} onClick={() => setOpen((o) => !o)}>
        Xuất ▾
      </button>
      {open && (
        <div className="menu" onMouseLeave={() => setOpen(false)}>
          <button onClick={() => run(() =>
                invoke<string>("read_meeting_text", { id: meetingId, kind: "note" })
                  .then(copyText)
                  .then(() => onInfo("Đã sao chép ghi chú (Markdown).")),
              )}>
            Sao chép ghi chú (Markdown)
          </button>
          <button
            onClick={() =>
              run(() =>
                invoke<string>("action_items", { id: meetingId }).then((t) =>
                  t === "" ? onInfo("Ghi chú không có việc cần làm.") : copyText(t).then(() => onInfo("Đã sao chép danh sách việc cần làm.")),
                ),
              )
            }
          >
            Sao chép việc cần làm (checklist)
          </button>
          <button onClick={() => run(() => toFolder(false))}>Lưu vào thư mục Obsidian</button>
          <button
            onClick={() =>
              run(async () => {
                const path = await invoke<string | null>("export_note_docx", { id: meetingId });
                if (path) onInfo(`Đã lưu file Word: ${path}`);
              })
            }
          >
            Xuất file Word (.docx)
          </button>
          <button onClick={() => run(() => invoke("print_main"))}>In / lưu PDF…</button>
        </div>
      )}
      {askOverwrite && (
        <span className="confirm inline">
          File đã có trong thư mục.
          <button className="primary" onClick={() => toFolder(true)}>
            Ghi đè
          </button>
          <button className="secondary" onClick={() => setAskOverwrite(false)}>
            Huỷ
          </button>
        </span>
      )}
    </span>
  );
}

export type QA = { q: string; answer?: string; times?: string[]; error?: string };

export function AskPanel({
  meetingId,
  items,
  setItems,
  onJump,
  onError,
}: {
  meetingId: string;
  items: QA[];
  setItems: React.Dispatch<React.SetStateAction<QA[]>>;
  onJump: (ms: number) => void;
  onError: (e: string) => void;
}) {
  const [question, setQuestion] = useState("");
  const busy = items.some((x) => x.answer == null && x.error == null);
  const ask = () => {
    const q = question.trim();
    if (!q || busy) return;
    setItems((cur) => [...cur, { q }]);
    setQuestion("");
    invoke<{ answer: string; times: string[] }>("ask_meeting", { id: meetingId, question: q })
      .then((a) => setItems((cur) => cur.map((x) => (x.q === q && x.answer == null && x.error == null ? { ...x, ...a } : x))))
      .catch((e) => {
        setItems((cur) => cur.map((x) => (x.q === q && x.answer == null && x.error == null ? { ...x, error: String(e) } : x)));
        onError(String(e));
      });
  };
  return (
    <div className="ask">
      <p className="muted hint">
        Hỏi về nội dung cuộc họp. AI chạy trên máy, chỉ trả lời từ ghi chú và transcript; bấm mốc thời gian để nghe lại.
      </p>
      {items.map((it, i) => (
        <div className="qa" key={i}>
          <div className="q">{it.q}</div>
          {it.answer != null ? (
            <div className="a">
              {it.answer}
              {it.times && it.times.length > 0 && (
                <div className="times">
                  {it.times.map((t) => (
                    <button
                      key={t}
                      className="chip"
                      onClick={() => {
                        const ms = parseClock(t);
                        if (ms != null) onJump(ms);
                      }}
                    >
                      ▶ {t}
                    </button>
                  ))}
                </div>
              )}
            </div>
          ) : it.error ? (
            <div className="a error-text">{it.error}</div>
          ) : (
            <div className="a muted">Đang suy nghĩ… (lần đầu có thể mất 10–30 giây để nạp model)</div>
          )}
        </div>
      ))}
      <div className="row ask-row">
        <input
          value={question}
          maxLength={1000}
          placeholder="Ví dụ: Ai phụ trách việc deploy? Khách hàng yêu cầu gì về báo cáo?"
          onChange={(e) => setQuestion(e.target.value)}
          onKeyDown={(e) => {
            if (e.key === "Enter" && !e.nativeEvent.isComposing) ask();
          }}
        />
        <button className="primary" disabled={busy || question.trim() === ""} onClick={ask}>
          Hỏi
        </button>
      </div>
    </div>
  );
}

function isoDate(d: Date): string {
  const pad = (n: number) => String(n).padStart(2, "0");
  return `${d.getFullYear()}-${pad(d.getMonth() + 1)}-${pad(d.getDate())}`;
}

export function DigestView({ onError }: { onError: (e: string) => void }) {
  const [date, setDate] = useState(() => isoDate(new Date()));
  const [digest, setDigest] = useState<{ weekStart: string; key: string; markdown: string } | null>(null);
  const [info, setInfo] = useState("");
  const [askOverwrite, setAskOverwrite] = useState(false);
  useEffect(() => {
    let live = true;
    setInfo("");
    setAskOverwrite(false);
    setDigest(null); // never show (or export) last week's digest under the new date
    invoke<{ weekStart: string; key: string; markdown: string }>("weekly_digest", { date })
      .then((d) => live && setDigest(d))
      .catch((e) => live && onError(String(e)));
    return () => {
      live = false;
    };
  }, [date, onError]);
  const shift = (days: number) => {
    const [y, m, d] = (digest?.weekStart ?? date).split("-").map(Number);
    setDate(isoDate(new Date(y, m - 1, d + days)));
  };
  const toFolder = (overwrite: boolean) =>
    digest &&
    invoke<string>("export_digest_to_folder", { weekStart: digest.weekStart, overwrite })
      .then((p) => {
        setAskOverwrite(false);
        setInfo(`Đã lưu: ${p}`);
      })
      .catch((e) => {
        if (String(e) === "EXISTS") setAskOverwrite(true);
        else onError(String(e));
      });
  return (
    <div className="detail">
      <header className="detail-header">
        <div>
          <h1>Tổng hợp theo tuần</h1>
          <div className="meeting-meta">Quyết định, việc cần làm và câu hỏi mở của các cuộc họp trong tuần.</div>
        </div>
        <div className="actions">
          <button className="secondary" onClick={() => shift(-7)}>
            ← Tuần trước
          </button>
          <button className="secondary" onClick={() => setDate(isoDate(new Date()))}>
            Tuần này
          </button>
          <button className="secondary" onClick={() => shift(7)}>
            Tuần sau →
          </button>
          <button
            className="secondary"
            disabled={!digest}
            onClick={() =>
              digest &&
              copyText(digest.markdown)
                .then(() => setInfo("Đã sao chép (Markdown)."))
                .catch((e) => onError(String(e)))
            }
          >
            Sao chép
          </button>
          <button className="secondary" disabled={!digest} onClick={() => toFolder(false)}>
            Lưu vào Obsidian
          </button>
          <button className="secondary" disabled={!digest} onClick={() => invoke("print_main").catch((e) => onError(String(e)))}>
            In / PDF
          </button>
        </div>
      </header>
      {askOverwrite && (
        <div className="confirm">
          <span>File tổng hợp tuần này đã có trong thư mục.</span>
          <button className="primary" onClick={() => toFolder(true)}>
            Ghi đè
          </button>
          <button className="secondary" onClick={() => setAskOverwrite(false)}>
            Huỷ
          </button>
        </div>
      )}
      {info && <p className="muted info">{info}</p>}
      <div className="doc">
        {digest && (
          <div className="markdown">
            <Markdown remarkPlugins={[remarkGfm]} skipHtml disallowedElements={BLOCKED_ELEMENTS} unwrapDisallowed>
              {digest.markdown}
            </Markdown>
          </div>
        )}
      </div>
    </div>
  );
}
