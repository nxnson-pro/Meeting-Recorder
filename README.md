# MeeRe — AI meeting recorder app

> **Cài cho người dùng (không cần build):** Mac — [docs/INSTALL.md](docs/INSTALL.md); Windows (thử nghiệm) — [docs/INSTALL-WINDOWS.md](docs/INSTALL-WINDOWS.md).

App menu bar (macOS 14.2+) ghi âm cuộc họp Microsoft Teams, Zoom, Google Meet (trình duyệt) và cuộc gọi Zalo, chạy hoàn toàn trên máy:
ghi âm → transcript (whisper.cpp) → ghi chú cuộc họp tiếng Việt (Ollama · qwen2.5:7b-instruct).

## Cách hoạt động
1. Khi app họp được theo dõi (Teams, Zoom, trình duyệt cho Google Meet, Zalo — chọn trong *AI & cài đặt*) bắt đầu dùng micro, một hộp thoại nhỏ hỏi **Ghi âm?** (tự huỷ sau vài giây).
2. Đồng ý → ghi 2 track: `mic.wav` (Tôi) và `system.wav` (chỉ âm thanh của app họp đó). Kết thúc cuộc gọi → tự dừng.
   Có thể bắt đầu/dừng tay từ menu bar. Bản ghi bắt đầu tay cũng tự dừng nếu trong lúc ghi có cuộc gọi của một app được theo dõi và cuộc gọi đó kết thúc; không có cuộc gọi nào (họp trực tiếp) thì ghi đến khi bấm dừng.
3. Sau khi dừng: tạo `transcript.txt/.srt/.json`, rồi `note.md` (tóm tắt, quyết định, việc cần làm, câu hỏi mở).
4. Menu bar → **Lịch sử cuộc họp…** (hoặc mở lại app từ Finder) để xem, sửa, tìm kiếm, nghe lại từng câu, hỏi AI,
   đổi tên người nói / mẫu biên bản, xuất (Markdown, checklist, Obsidian, Word, PDF) và xem tổng hợp theo tuần.

Dữ liệu: `~/Library/Application Support/vn.local.meetingrecorder/meetings/<ngày_giờ_tên>/`.
File âm thanh đã có transcript được chuyển vào Thùng rác sau 30 ngày.

## Yêu cầu
- Model whisper (≈575 MB): tải trong cửa sổ **AI & cài đặt** (kiểm tra SHA-256).
- Ollama: `brew install ollama`; tải / xoá model ngay trong **AI & cài đặt**. App tự chạy `ollama serve` khi cần.
- Quyền: Micro và "Ghi âm thanh hệ thống" (macOS sẽ hỏi lần đầu).

## Phát triển
```bash
npm install
npx tauri build --bundles app   # → target/release/bundle/macos/MeeRe.app
cargo test --workspace
```
Cấu trúc: `crates/mr-core` (logic thuần, có test), `mr-audio` (ghi âm), `mr-platform` (Core Audio tap qua
`macos-bridge/` Swift; Windows: xem `docs/WINDOWS.md`), `mr-ai` (whisper, Ollama), `src-tauri` + `ui/` (app).

## Ủng hộ

MeeRe miễn phí và đầy đủ tính năng. Nếu app có ích, bạn có thể mời tác giả một ly cà phê — hoàn toàn tự nguyện
(cũng có ở cuối trang **AI & cài đặt** trong app):

- [☕ Ko-fi](https://ko-fi.com/nxnson) (thẻ / PayPal)
- Chuyển khoản VietQR (Techcombank):

<img src="docs/media/vietqr.png" width="220" alt="VietQR Techcombank">
