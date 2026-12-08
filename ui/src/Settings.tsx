import { useCallback, useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { type AiStatus } from "./meetingTypes";
import { copyText } from "./tools";
import vietQr from "./assets/vietqr.png";

type AppSettings = {
  glossary: string;
  correctTranscript: boolean;
  liveProcessing: boolean;
  llmModel: string;
  watchApps: string[];
  myName: string;
  exportDir: string;
  meetingsDir: string;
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
  // one change at a time: each toggle builds on the list the previous save returned
  const [pending, setPending] = useState(false);
  useEffect(() => {
    invoke<AppSettings>("get_settings")
      .then((s) => {
        setSaved(s);
        setMyName(s.myName);
      })
      .catch((e) => onError(String(e)));
  }, [onError]);
  const save = (patch: Partial<AppSettings>) => {
    setPending(true);
    return invoke<AppSettings>("set_settings", { patch })
      .then((s) => {
        setSaved(s);
        setMyName(s.myName);
      })
      .catch((e) => onError(String(e)))
      .finally(() => setPending(false));
  };
  if (!saved) return null;
  const toggle = (app: string, on: boolean) =>
    save({ watchApps: on ? [...saved.watchApps, app] : saved.watchApps.filter((a) => a !== app) });
  return (
    <section>
      <h2>Phát hiện cuộc họp</h2>
      <p className="muted">
        Khi bạn vào cuộc gọi ở các app được chọn, MeeRe hỏi có ghi âm không (luôn hỏi, không tự ghi). Chỉ
        tiếng của app đó được ghi, không ghi nhạc hay âm thanh khác.
      </p>
      {WATCH_APPS.map(([app, label]) => (
        <label className="check" key={app}>
          <input
            type="checkbox"
            checked={saved.watchApps.includes(app)}
            disabled={pending}
            onChange={(e) => toggle(app, e.target.checked)}
          />{" "}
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
      <label className="check">
        <input
          type="checkbox"
          checked={saved.liveProcessing}
          onChange={(e) => save({ liveProcessing: e.target.checked })}
        />{" "}
        Xử lý trong lúc ghi âm
      </label>
      <p className="muted">
        Chép lời và tóm tắt dần khi đang họp, dừng ghi là có ghi chú sau 1–3 phút (khuyên dùng trên Mac). Tắt nếu máy
        yếu hoặc ghi âm bị giật.
      </p>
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
  ollamaInstalled: boolean;
  ollamaInstall: { phase: "downloading" | "verifying" | "installing" | "starting"; done: number; total: number } | null;
  ollamaInstallError: string | null;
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
      {!models.ollamaRunning && <OllamaSetup models={models} onChanged={load} onError={onError} />}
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

const CLOUD_PATH = /CloudStorage|Mobile Documents|OneDrive|Dropbox|Google Drive|iCloud/i;

function StorageSettings({ meetingsDir, onError }: { meetingsDir: string; onError: (e: string) => void }) {
  const [confirm, setConfirm] = useState<"pick" | "reset" | null>(null);
  const [moving, setMoving] = useState(false);
  const [custom, setCustom] = useState(false);
  useEffect(() => {
    invoke<AppSettings>("get_settings")
      .then((s) => setCustom(s.meetingsDir !== ""))
      .catch((e) => onError(String(e)));
  }, [onError]);
  const change = (reset: boolean) => {
    setConfirm(null);
    setMoving(true);
    // on success the app restarts, so only cancel and errors come back here
    invoke<string | null>("change_meetings_dir", { reset })
      .catch((e) => onError(String(e)))
      .finally(() => setMoving(false));
  };
  return (
    <section>
      <h2>Lưu trữ</h2>
      <p className="muted">
        Thư mục lưu cuộc họp: <span className="code path">{meetingsDir}</span>
      </p>
      {CLOUD_PATH.test(meetingsDir) && (
        <p className="error-text">
          ⚠️ Thư mục này nằm trong ổ đồng bộ đám mây: file ghi âm, transcript và ghi chú sẽ được tải lên đám mây.
        </p>
      )}
      <div className="row">
        <button
          className="secondary"
          onClick={() => invoke("open_meeting_folder", { id: null }).catch((e) => onError(String(e)))}
        >
          Mở thư mục
        </button>
        <button className="secondary" disabled={moving} onClick={() => setConfirm("pick")}>
          {moving ? "Đang chuyển…" : "Đổi thư mục lưu…"}
        </button>
        {custom && (
          <button className="secondary" disabled={moving} onClick={() => setConfirm("reset")}>
            Về thư mục mặc định
          </button>
        )}
      </div>
      {confirm && (
        <div className="confirm">
          <span>
            {confirm === "pick"
              ? "Chọn một thư mục (app tạo thư mục con “MeeRe” trong đó). "
              : ""}
            Các cuộc họp hiện có sẽ được chuyển sang thư mục mới, rồi app tự khởi động lại. Nên chọn ổ trên máy, không
            phải ổ đồng bộ đám mây; nếu thư mục mới không truy cập được (ví dụ ổ ngoài đã rút), app tạm dùng thư mục
            mặc định.
          </span>
          <button className="primary" onClick={() => change(confirm === "reset")}>
            {confirm === "pick" ? "Chọn thư mục…" : "Chuyển về mặc định"}
          </button>
          <button className="secondary" onClick={() => setConfirm(null)}>
            Huỷ
          </button>
        </div>
      )}
      <p className="muted">
        File âm thanh (đã có transcript) được chuyển vào Thùng rác sau 30 ngày; transcript và ghi chú được giữ lại.
      </p>
    </section>
  );
}

export function Settings({ onError }: { onError: (e: string) => void }) {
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
          Mở MeeRe khi đăng nhập (để tự phát hiện cuộc họp)
        </label>
      </section>
      <StorageSettings meetingsDir={status.meetingsDir} onError={onError} />
      <section>
        <h2>Quyền riêng tư</h2>
        <p className="muted">
          Âm thanh, transcript và ghi chú chỉ nằm trên máy này. App chỉ dùng mạng khi bạn bấm “Tải model”. Hãy thông
          báo cho người tham gia trước khi ghi âm.
        </p>
      </section>
      <SupportAuthor onError={onError} />
    </div>
  );
}

/** Voluntary tips (same details as the author's VesNavi app). MeeRe stays free and complete. */
const SUPPORT_BANK = "Techcombank";
const SUPPORT_ACCOUNT = "270288886666";

function SupportAuthor({ onError }: { onError: (e: string) => void }) {
  const [copied, setCopied] = useState(false);
  return (
    <section className="support">
      <h2>Ủng hộ tác giả</h2>
      <p className="muted">
        MeeRe miễn phí và đầy đủ tính năng. Nếu app có ích, bạn có thể mời tác giả một ly cà phê — hoàn toàn tự nguyện.
      </p>
      <button className="primary" onClick={() => invoke("open_support_page").catch((e) => onError(String(e)))}>
        ☕ Ủng hộ qua Ko-fi (thẻ / PayPal)
      </button>
      <div className="support-qr">
        <img src={vietQr} alt={`VietQR ${SUPPORT_BANK} ${SUPPORT_ACCOUNT}`} />
        <div>
          <p>
            <strong>Chuyển khoản ngân hàng (VietQR)</strong>
          </p>
          <p className="muted">
            {SUPPORT_BANK} · {SUPPORT_ACCOUNT}
            <br />
            Mở app ngân hàng trên điện thoại → Quét QR → quét mã bên cạnh.
          </p>
          <button
            className="secondary"
            onClick={() =>
              copyText(SUPPORT_ACCOUNT)
                .then(() => setCopied(true))
                .catch((e) => onError(String(e)))
            }
          >
            {copied ? "Đã chép" : "Chép số tài khoản"}
          </button>
        </div>
      </div>
    </section>
  );
}

const MB = 1024 * 1024;
const INSTALL_STEP: Record<string, string> = {
  verifying: "Đang kiểm tra chữ ký của Ollama…",
  installing: "Đang cài Ollama…",
  starting: "Đang khởi động Ollama…",
};

/** Shown while Ollama is not reachable: one-click install, or start it if it is installed. */
function OllamaSetup({
  models,
  onChanged,
  onError,
}: {
  models: LlmModels;
  onChanged: () => void;
  onError: (e: string) => void;
}) {
  const [starting, setStarting] = useState(false);
  const inst = models.ollamaInstall;
  if (inst) {
    const pct = inst.total > 0 ? Math.floor((inst.done * 100) / inst.total) : null;
    return (
      <div className="ollama-setup">
        <p>
          {inst.phase === "downloading"
            ? `Đang tải Ollama… ${pct != null ? `${pct}%` : ""} (${Math.round(inst.done / MB)}${
                inst.total > 0 ? ` / ${Math.round(inst.total / MB)}` : ""
              } MB)`
            : INSTALL_STEP[inst.phase]}
        </p>
        {inst.phase === "downloading" && pct != null && (
          <div className="progress">
            <div style={{ width: `${pct}%` }} />
          </div>
        )}
      </div>
    );
  }
  if (models.ollamaInstalled) {
    return (
      <div className="ollama-setup">
        <p>⚠️ Ollama đã cài nhưng chưa chạy.</p>
        <button
          className="primary"
          disabled={starting}
          onClick={() => {
            setStarting(true);
            invoke<boolean>("start_ollama")
              .then((ok) => {
                if (!ok) onError("Chưa khởi động được Ollama. Hãy mở Ollama từ Applications (hoặc menu Start).");
                onChanged();
              })
              .catch((e) => onError(String(e)))
              .finally(() => setStarting(false));
          }}
        >
          {starting ? "Đang khởi động…" : "Bật Ollama"}
        </button>
      </div>
    );
  }
  return (
    <div className="ollama-setup">
      <p>
        Để viết biên bản, máy cần <strong>Ollama</strong> (phần mềm chạy AI miễn phí, ngay trên máy). App sẽ tải bản chính
        thức từ ollama.com, kiểm tra chữ ký số của Ollama rồi mới cài.
      </p>
      {models.ollamaInstallError && <p className="error-text">Lần cài trước bị lỗi: {models.ollamaInstallError}</p>}
      <button
        className="primary"
        onClick={() =>
          invoke("install_ollama")
            .then(onChanged)
            .catch((e) => onError(String(e)))
        }
      >
        Cài Ollama
      </button>
      <span className="muted"> Khoảng 230 MB trên Mac, 2 GB trên Windows.</span>
    </div>
  );
}
