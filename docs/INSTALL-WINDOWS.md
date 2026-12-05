# Cài MeeRe trên Windows (bản thử nghiệm)

> Bản Windows mới được build tự động, **chưa được thử kỹ trên máy Windows thật**. Nếu gặp lỗi, hãy báo lại cho tác giả
> (kèm ảnh chụp màn hình).

## 1. Yêu cầu

| | |
|---|---|
| Hệ điều hành | Windows 10 (64-bit, bản 1809 trở lên) hoặc Windows 11 |
| RAM | Nên có 16 GB (AI tóm tắt cần ~5 GB khi chạy) |
| Ổ đĩa | ~6 GB trống cho các model AI |

## 2. Cài app

1. Tải file `MeeRe_0.2.1_x64-setup.exe` (mục **Releases** của repo, hoặc file được gửi cho bạn).
2. Mở file. App chưa có chữ ký số nên Windows hiện **“Windows protected your PC”** → bấm **More info** → **Run anyway**.
3. Làm theo trình cài đặt (không cần quyền quản trị).
4. MeeRe nằm ở **khay hệ thống** (góc phải dưới, cạnh đồng hồ). Nếu không thấy, bấm mũi tên **^** để hiện các icon ẩn,
   rồi kéo icon MeeRe ra thanh taskbar cho dễ dùng.

## 3. Cài AI tóm tắt (Ollama) — làm một lần

1. Bấm icon MeeRe → **Lịch sử cuộc họp…** → tab **AI & cài đặt** → mục *AI viết biên bản* → bấm **Cài Ollama**
   (~2 GB). App tải bản chính thức từ ollama.com, kiểm tra chữ ký số của Ollama Inc. rồi tự cài (không cần quyền quản
   trị). Hoặc tự cài từ <https://ollama.com/download>.
2. Bấm **Tải** ở model `qwen2.5:7b-instruct` (~4,7 GB).

## 4. Tải model nhận dạng giọng nói — làm một lần

Tab **AI & cài đặt** → **Tải model** (~575 MB). Khi thấy ✅ ở cả hai mục là xong. Nên nhập thêm **Từ điển** (tên người,
tên dự án, thuật ngữ) và bật **Mở MeeRe khi đăng nhập**.

## 5. Quyền micro

Nếu transcript không có giọng của bạn: **Settings → Privacy & security → Microphone** → bật *Microphone access* và
*Let desktop apps access your microphone*.

## 6. Khác với bản Mac

- **Ghi toàn bộ âm thanh phát ra loa/tai nghe**, không chỉ riêng app họp. Tắt nhạc, video và âm báo khi họp để
  transcript sạch hơn.
- App biết đang có cuộc gọi khi Teams, Zoom, Zalo hoặc trình duyệt **đang dùng micro**.
- Transcript chạy bằng CPU nên chậm hơn Mac (cuộc họp 1 giờ có thể mất 10–30 phút tuỳ máy).
- Cách dùng còn lại giống bản Mac — xem mục *Sử dụng* trong [INSTALL.md](INSTALL.md#6-sử-dụng).
- **Hãy báo cho người tham gia trước khi ghi âm.**

## 7. Gỡ cài đặt

1. Thoát app (icon ở khay hệ thống → **Thoát MeeRe**).
2. **Settings → Apps → Installed apps** → MeeRe → **Uninstall**.
3. Dữ liệu (bản ghi, model) nằm ở `%APPDATA%\vn.local.meetingrecorder` (và thư mục lưu bạn đã chọn, nếu có đổi) —
   xoá nếu không cần giữ.
