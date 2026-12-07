# Kế hoạch: Xoá cuộc họp ngay trong app

Trạng thái: **chờ làm** (lên kế hoạch 05/12/2026, chưa viết code).

## Yêu cầu

- Thêm nút **Xoá** cho một cuộc họp trong trang chi tiết, để không phải xoá bằng Finder / File Explorer.
- Xoá = **chuyển cả thư mục cuộc họp vào Thùng rác** (macOS Trash, Windows Recycle Bin), nên khôi phục được.
  Không bao giờ xoá vĩnh viễn.
- Luôn **hỏi xác nhận** trước khi xoá, nêu rõ tên cuộc họp và việc file sẽ vào Thùng rác.
- **Không cho xoá** khi cuộc họp đang ghi âm, đang được xử lý (transcript / ghi chú), hoặc app đang đổi thư mục lưu.
- Sau khi xoá: danh sách cập nhật, tự chọn cuộc họp kế bên, bỏ lịch sử hỏi AI của cuộc họp đó.
- File đã xuất ra ngoài (Obsidian, Word, PDF) **không** bị xoá; nói rõ trong hộp xác nhận.

## Bối cảnh trong code

- Mỗi cuộc họp là một thư mục `<root>/<MeetingId>/` (meta.json, mic.wav, system.wav, transcript, note.md…).
  `root` = `Shared::meetings_root()`.
- Crate `trash` đã có sẵn: `retention.rs` dùng `trash_context()` (macOS: `DeleteMethod::NsFileManager`) và tiêm
  hàm xoá vào `run_once(…, &mut |p| trash.delete(p))` để test không đụng Thùng rác thật. Dùng lại cách này.
- `MeetingId::parse` chặn path traversal; `commands::parse_id` dùng cho mọi lệnh nhận id.
- Đang xử lý: `JobQueue::busy()` cho id đang chạy. Việc đang **chờ** trong hàng đợi: khi worker tới lượt,
  `jobs::process` gọi `read_meta` → lỗi → bỏ qua, nên xoá một cuộc họp đang chờ là an toàn.
- Đang ghi âm: `meta.status == JobStatus::Recording` (và `Shared::is_recording()`).
- Đổi thư mục lưu: `storage::is_relocating()`.
- UI: `ui/src/MeetingDetail.tsx` (nút trong `.actions` ở header, mẫu "hộp xác nhận nội tuyến" giống phần
  "Tạo lại ghi chú" / xoá model trong `Settings.tsx`), `ui/src/MainWindow.tsx` giữ `selected`, `qaById`,
  `refresh()`. `useClipPlayer` trong `tools.tsx` (phải dừng nếu đang phát đoạn của cuộc họp bị xoá).

## Các bước

### Bước 1 — Backend: lệnh `delete_meeting` (src-tauri)

1. Tạo `src-tauri/src/meeting_delete.rs` (hoặc thêm vào `meeting_info.rs`):
   - `pub fn delete_meeting_dir(root, id, is_busy: impl Fn(&str) -> bool, trash: &mut dyn FnMut(&Path) -> Result<(), String>) -> Result<(), String>`
     (thuần, test được):
     - từ chối nếu `storage::is_relocating()`;
     - đọc meta: từ chối nếu `JobStatus::Recording` ("cuộc họp đang ghi âm");
     - từ chối nếu `is_busy(id)` ("cuộc họp đang được xử lý, đợi xong rồi xoá");
     - thư mục không tồn tại → lỗi "không tìm thấy cuộc họp";
     - gọi `trash(dir)`; lỗi → trả thông báo rõ ("không chuyển được vào Thùng rác: …; hãy xoá bằng Finder")
       và **không** fallback sang xoá vĩnh viễn (ổ mạng / ổ ngoài không có Thùng rác).
   - `#[tauri::command] pub async fn delete_meeting(shared, jobs, id)`: `parse_id`, lấy root, chạy hàm trên
     trong `spawn_blocking` với `trash_context()` thật (đưa `trash_context` thành `pub(crate)` trong `retention.rs`).
     Giữ `META_LOCK` trong lúc kiểm tra trạng thái + chuyển vào Thùng rác để không chen với một lần ghi meta.
2. Đăng ký lệnh trong `lib.rs` (`invoke_handler`).
3. Test (dùng trash giả ghi lại đường dẫn):
   - xoá thành công gọi trash đúng thư mục;
   - từ chối khi Recording / busy / relocating; thư mục còn nguyên;
   - id lạ (`../x`) bị `parse_id` chặn;
   - lỗi từ trash được trả về, thư mục còn nguyên.

### Bước 2 — UI (ui/src)

1. `MeetingDetail.tsx`: nút **Xoá** (class `secondary danger`) cuối `.actions`; tắt khi `busy`
   (working/recording/queued… — xem lại: cho phép xoá khi chỉ "queued"?), khi `editing` hoặc đang đổi tên.
2. Bấm Xoá → thanh xác nhận nội tuyến:
   "Xoá cuộc họp “{title}”? Thư mục (ghi âm, transcript, ghi chú) sẽ được chuyển vào Thùng rác — khôi phục được
   từ đó. File đã xuất ra ngoài không bị xoá." [Xoá] [Huỷ]. Esc = Huỷ.
3. Xác nhận → `player.stop()` → `invoke("delete_meeting", { id })` → gọi `onDeleted(id)`.
4. `MainWindow.tsx`: `onDeleted(id)`: chọn cuộc họp kế tiếp (hoặc trước đó) trong `meetings`, xoá `qaById[id]`,
   xoá `jump` nếu trỏ tới id, `refresh()`, hiện thông báo "Đã chuyển vào Thùng rác".
5. CSS: `.danger` (chữ đỏ, viền đỏ nhạt) trong `styles.css`.

### Bước 3 — (tuỳ chọn, làm sau nếu cần) Xoá nhiều

- Chế độ chọn nhiều trong danh sách (checkbox) + "Xoá N cuộc họp"; backend nhận `ids: Vec<String>`, xoá từng cái,
  trả về danh sách lỗi. Phím Delete / ⌘⌫ trên mục đang chọn mở hộp xác nhận.

### Bước 4 — Tài liệu, kiểm tra, phát hành

1. `docs/INSTALL.md` mục *Sử dụng* và `docs/INSTALL-WINDOWS.md`: thêm dòng "Xoá cuộc họp: nút Xoá → vào Thùng rác".
2. `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace`, `npx tsc --noEmit -p .`,
   `cargo check -p mr-platform --target x86_64-pc-windows-msvc`.
3. Thử trong app thật với **cuộc họp giả** (chép một thư mục mẫu có meta.json vào thư mục lưu), không đụng dữ liệu thật:
   xoá → biến mất khỏi danh sách, nằm trong Thùng rác; khôi phục từ Thùng rác → hiện lại sau lần làm mới.
4. Build, cài lại, commit, push; gộp vào bản phát hành kế tiếp (Windows build chạy tự động theo tag).

## Rủi ro

| Mức | Rủi ro | Cách xử lý |
|---|---|---|
| CAO | Xoá nhầm dữ liệu thật | Chỉ vào Thùng rác, luôn xác nhận, không fallback xoá vĩnh viễn |
| TRUNG BÌNH | Windows: file đang mở (đang phát đoạn nghe lại, antivirus, OneDrive) → không chuyển được | Dừng player trước; báo lỗi rõ, thư mục giữ nguyên |
| TRUNG BÌNH | Thư mục lưu trên ổ ngoài / ổ mạng không có Thùng rác | Báo lỗi, gợi ý xoá bằng Finder; không xoá vĩnh viễn |
| THẤP | Chen với job đang chờ / dọn file âm thanh cũ | Worker bỏ qua meta thiếu; retention lỗi một file thì bỏ qua |
| THẤP | Chen với một lần ghi meta | Giữ `META_LOCK` khi kiểm tra + xoá |

## Ước lượng

Độ phức tạp: **THẤP–TRUNG BÌNH**. Backend ~1 giờ, UI ~1 giờ, kiểm tra + phát hành ~1 giờ (bước 3 thêm ~1–2 giờ nếu làm).
