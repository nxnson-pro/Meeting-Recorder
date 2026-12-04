# Cài Meeting Recorder trên Mac

App ghi âm cuộc họp Microsoft Teams, tạo transcript và biên bản họp bằng AI **chạy hoàn toàn trên máy** (không gửi dữ liệu đi đâu).

## 1. Yêu cầu

| | |
|---|---|
| Máy | Mac chip Apple (M1, M2, M3, M4…). Chưa hỗ trợ Mac chip Intel. |
| macOS | 14.2 (Sonoma) trở lên — xem ở  → About This Mac |
| RAM | Nên có 16 GB (AI tóm tắt cần ~5 GB khi chạy) |
| Ổ đĩa | ~6 GB trống cho các model AI |

## 2. Cài app

1. Tải file `Meeting-Recorder_0.1.0_arm64.dmg` (mục **Releases** của repo, hoặc file được gửi cho bạn).
2. Mở file `.dmg`, kéo **Meeting Recorder** vào thư mục **Applications**.
3. App chưa được Apple công chứng (notarize) nên macOS sẽ chặn lần mở đầu. Mở **Terminal** (Cmd + Space, gõ `Terminal`) và chạy:

   ```bash
   xattr -dr com.apple.quarantine "/Applications/Meeting Recorder.app"
   ```

   Hoặc không dùng Terminal: mở app một lần (sẽ bị chặn) → **System Settings → Privacy & Security** → kéo xuống, bấm **Open Anyway** → nhập mật khẩu máy.
4. Mở **Meeting Recorder** từ Applications. App không có cửa sổ chính mà nằm trên **thanh menu** (góc trên bên phải màn hình).

## 3. Cài AI tóm tắt (Ollama) — làm một lần

1. Tải và cài Ollama: <https://ollama.com/download>
2. Mở Terminal, chạy (tải ~4,7 GB):

   ```bash
   ollama pull qwen2.5:7b-instruct
   ```

App tự bật Ollama khi cần, bạn không phải mở nó mỗi lần.

## 4. Tải model nhận dạng giọng nói — làm một lần

Bấm biểu tượng app trên thanh menu → **Lịch sử cuộc họp…** → tab **AI & cài đặt** → **Tải model** (~575 MB). Khi thấy ✅ ở cả hai mục là xong.

Trong tab **AI & cài đặt** nên làm thêm:

- **Từ điển**: nhập tên đồng nghiệp, tên dự án, thuật ngữ hay dùng (cách nhau bằng dấu phẩy) để transcript chính xác hơn → **Lưu từ điển**.
- Bật **Mở Meeting Recorder khi đăng nhập** để app luôn sẵn sàng phát hiện cuộc họp.

## 5. Cấp quyền (lần ghi âm đầu tiên)

Lần đầu ghi âm, macOS sẽ hỏi hai quyền — chọn **Allow** cả hai:

- **Microphone** — ghi giọng của bạn.
- **System Audio Recording** — ghi tiếng người khác trong Teams.

Nếu lỡ bấm từ chối: **System Settings → Privacy & Security → Microphone** và **Screen & System Audio Recording** → bật cho Meeting Recorder.

> Mỗi lần cài bản cập nhật, macOS có thể hỏi lại các quyền này (do app chưa ký bằng chứng chỉ Developer ID). Cứ chọn Allow lại.

## 6. Sử dụng

- Khi bạn vào cuộc gọi Teams, app hiện hộp **“Ghi âm cuộc họp này?”** → bấm **Ghi âm** (không bấm gì thì hộp tự đóng và không ghi). Hoặc tự bấm **Bắt đầu ghi âm** trên thanh menu.
- Kết thúc cuộc họp → app tự tạo transcript rồi biên bản họp (vài phút, tuỳ độ dài). Có thông báo khi xong.
- Xem lại ở **Lịch sử cuộc họp…**: tab *Ghi chú*, *Transcript*, *Bản gốc* (transcript trước khi AI sửa chính tả).
- **Hãy báo cho người tham gia trước khi ghi âm.**

## 7. Gỡ cài đặt

1. Thoát app (thanh menu → **Thoát Meeting Recorder**), xoá `Meeting Recorder` trong Applications.
2. Dữ liệu (bản ghi, model) nằm ở `~/Library/Application Support/vn.local.meetingrecorder` — xoá thư mục này nếu không cần giữ.
3. Gỡ model AI tóm tắt: `ollama rm qwen2.5:7b-instruct`.

## Gặp lỗi?

| Hiện tượng | Cách xử lý |
|---|---|
| "Meeting Recorder is damaged and can't be opened" | Chạy lệnh `xattr` ở bước 2.3 |
| Transcript chỉ có giọng mình, không có người khác | Kiểm tra quyền **System Audio Recording** (bước 5) |
| Báo "Ollama chưa chạy hoặc chưa có model" | Làm lại bước 3, rồi bấm **Thử lại** trong Lịch sử cuộc họp |
| Báo thiếu model giọng nói | Làm bước 4 |
