# Cài MeeRe trên Mac

> Dùng Windows? Xem [INSTALL-WINDOWS.md](INSTALL-WINDOWS.md).

App ghi âm cuộc họp Microsoft Teams, Zoom, Google Meet và cuộc gọi Zalo, tạo transcript và biên bản họp bằng AI **chạy hoàn toàn trên máy** (không gửi dữ liệu đi đâu).

## 1. Yêu cầu

| | |
|---|---|
| Máy | Mac chip Apple (M1, M2, M3, M4…). Chưa hỗ trợ Mac chip Intel. |
| macOS | 14.2 (Sonoma) trở lên — xem ở  → About This Mac |
| RAM | Nên có 16 GB (AI tóm tắt cần ~5 GB khi chạy) |
| Ổ đĩa | ~6 GB trống cho các model AI |

## 2. Cài app

1. Tải file `MeeRe_0.2.3_arm64.dmg` (mục **Releases** của repo, hoặc file được gửi cho bạn).
2. Mở file `.dmg`, kéo **MeeRe** vào thư mục **Applications**.
3. App chưa được Apple công chứng (notarize) nên macOS sẽ chặn lần mở đầu. Mở **Terminal** (Cmd + Space, gõ `Terminal`) và chạy:

   ```bash
   xattr -dr com.apple.quarantine "/Applications/MeeRe.app"
   ```

   Hoặc không dùng Terminal: mở app một lần (sẽ bị chặn) → **System Settings → Privacy & Security** → kéo xuống, bấm **Open Anyway** → nhập mật khẩu máy.
4. Mở **MeeRe** từ Applications. App không có cửa sổ chính mà nằm trên **thanh menu** (góc trên bên phải màn hình).

> **Đã cài bản cũ "Meeting Recorder" (0.1.0)?** Thoát bản cũ (thanh menu → Thoát), xoá `Meeting Recorder` trong Applications rồi cài MeeRe như trên. Các cuộc họp đã ghi và cài đặt vẫn giữ nguyên. macOS có thể hỏi lại quyền micro / ghi âm hệ thống một lần. Nếu đã bật "Mở khi đăng nhập" ở bản cũ, hãy tắt rồi bật lại trong MeeRe.

## 3. Cài AI tóm tắt (Ollama) — làm một lần

1. Mở app → **Lịch sử cuộc họp…** → tab **AI & cài đặt** → mục *AI viết biên bản* → bấm **Cài Ollama** (~230 MB).
   App tải bản chính thức từ ollama.com, kiểm tra chữ ký số của Ollama rồi tự cài vào Applications và bật lên.
   (Hoặc tự cài từ <https://ollama.com/download>.)
2. Bấm **Tải** ở model `qwen2.5:7b-instruct` (~4,7 GB). Không cần gõ lệnh.

App tự bật Ollama khi cần, bạn không phải mở nó mỗi lần. Model không dùng nữa thì bấm **Xoá** ngay trong danh sách để giải phóng ổ đĩa.

## 4. Tải model nhận dạng giọng nói — làm một lần

Bấm biểu tượng app trên thanh menu → **Lịch sử cuộc họp…** → tab **AI & cài đặt** → **Tải model** (~575 MB). Khi thấy ✅ ở cả hai mục là xong.

Trong tab **AI & cài đặt** nên làm thêm:

- **Từ điển**: nhập tên đồng nghiệp, tên dự án, thuật ngữ hay dùng (cách nhau bằng dấu phẩy) để transcript chính xác hơn → **Lưu từ điển**.
- Bật **Mở MeeRe khi đăng nhập** để app luôn sẵn sàng phát hiện cuộc họp.

## 5. Cấp quyền (lần ghi âm đầu tiên)

Lần đầu ghi âm, macOS sẽ hỏi hai quyền — chọn **Allow** cả hai:

- **Microphone** — ghi giọng của bạn.
- **System Audio Recording** — ghi tiếng người khác trong cuộc gọi (chỉ tiếng của app họp, không ghi nhạc hay âm thanh khác).

Nếu lỡ bấm từ chối: **System Settings → Privacy & Security → Microphone** và **Screen & System Audio Recording** → bật cho MeeRe.

> Mỗi lần cài bản cập nhật, macOS có thể hỏi lại các quyền này (do app chưa ký bằng chứng chỉ Developer ID). Cứ chọn Allow lại.

## 6. Sử dụng

- Khi bạn vào cuộc gọi Teams, Zoom, Google Meet (Chrome, Edge, Firefox, Arc, Brave, Cốc Cốc — chưa hỗ trợ Safari) hoặc Zalo, app hiện hộp **“Ghi âm cuộc họp này?”** → bấm **Ghi âm** (không bấm gì thì hộp tự đóng và không ghi). Hoặc tự bấm **Bắt đầu ghi âm** trên thanh menu.
- Kết thúc cuộc họp → app tự tạo transcript rồi biên bản họp (vài phút, tuỳ độ dài). Có thông báo khi xong.
- **Xử lý trong lúc ghi âm** (*AI & cài đặt*, bật sẵn trên Mac, tắt sẵn trên Windows): app chép lời và tóm tắt dần khi đang họp, dừng ghi là có ghi chú sau 1–3 phút. Tắt nếu máy yếu hoặc ghi âm bị giật (khi đó mọi việc chạy sau khi dừng ghi như trước).
- Xem lại ở **Lịch sử cuộc họp…**: tab *Ghi chú*, *Transcript*, *Bản gốc* (transcript trước khi AI sửa chính tả).
- **Tìm kiếm**: ô tìm ở đầu danh sách tìm trong tên, ghi chú và transcript của mọi cuộc họp (gõ không dấu cũng được); bấm kết quả để nhảy tới đúng chỗ.
- **Nghe lại**: ở tab *Transcript*, bấm ▶ trước một câu để nghe lại đoạn đó (khi file ghi âm còn, tức trong 30 ngày).
- **Thông tin**: đổi tên cuộc họp, đặt tên thật cho “Tôi”/“Người khác”, chọn loại cuộc họp (standup, 1-1, review yêu cầu, gặp khách hàng) rồi **Tạo lại ghi chú** để có biên bản theo mẫu.
- **Sao chép recap**: chép ghi chú thành tin nhắn recap (RECAP MEETING ngày - chủ đề; các mục đánh số viết hoa; ý dạng `* `;
  ACTION ITEMS dạng `* Người: việc`; CHƯA CHỐT) để dán thẳng vào Teams/Zalo/email. Recap lấy theo ghi chú hiện tại, nên sửa
  ghi chú trước thì recap cũng theo. Cuộc họp đã tóm tắt từ trước: bấm **Tạo lại ghi chú** để có phần *Nội dung chi tiết*.
- **Xuất**: sao chép Markdown, sao chép việc cần làm dạng checklist, lưu vào thư mục Obsidian (chọn thư mục trong *AI & cài đặt*), xuất Word, in / lưu PDF.
- **Hỏi AI**: hỏi về nội dung cuộc họp (chạy trên máy), câu trả lời kèm mốc thời gian để nghe lại.
- **Nơi lưu**: *AI & cài đặt → Lưu trữ → Đổi thư mục lưu…* để lưu cuộc họp ở thư mục khác (ví dụ ổ ngoài); các cuộc họp cũ được chuyển theo.
- **Tuần**: tổng hợp quyết định, việc cần làm, câu hỏi mở của các cuộc họp trong tuần.
- **Hãy báo cho người tham gia trước khi ghi âm.**

## 7. Gỡ cài đặt

1. Thoát app (thanh menu → **Thoát MeeRe**), xoá `MeeRe` trong Applications.
2. Dữ liệu (bản ghi, model) nằm ở `~/Library/Application Support/vn.local.meetingrecorder` (và thư mục lưu bạn đã chọn, nếu có đổi) — xoá nếu không cần giữ.
3. Gỡ model AI tóm tắt: trước khi xoá app, vào **AI & cài đặt** → bấm **Xoá** ở model đã tải.

## Gặp lỗi?

| Hiện tượng | Cách xử lý |
|---|---|
| "MeeRe is damaged and can't be opened" | Chạy lệnh `xattr` ở bước 2.3 |
| Transcript chỉ có giọng mình, không có người khác | Kiểm tra quyền **System Audio Recording** (bước 5) |
| Báo "Ollama chưa chạy hoặc chưa có model" | Làm lại bước 3, rồi bấm **Thử lại** trong Lịch sử cuộc họp |
| Không thấy hỏi ghi âm khi họp Zoom/Meet/Zalo | Kiểm tra app đó được tích trong **AI & cài đặt → Phát hiện cuộc họp**; Google Meet cần trình duyệt đang dùng micro |
| Báo thiếu model giọng nói | Làm bước 4 |
