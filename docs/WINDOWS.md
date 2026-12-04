# Windows (chưa kiểm thử)

Code đã có phần Windows nhưng **chưa được build hay chạy thử trên máy Windows**.

## Đã có
- Ghi âm micro: cpal (WASAPI) – dùng chung code với macOS.
- Âm thanh hệ thống: WASAPI *loopback* của loa/tai nghe mặc định (`MicSource::default_output_loopback`).
  Ghi **mọi âm thanh** phát ra thiết bị mặc định, không chỉ Teams.
- Nhận biết cuộc gọi Teams: registry
  `HKCU\Software\Microsoft\Windows\CurrentVersion\CapabilityAccessManager\ConsentStore\microphone`
  (`MSTeams_8wekyb3d8bbwe` hoặc `NonPackaged\…#Teams.exe` có `LastUsedTimeStop = 0`).
- Đổi thiết bị giữa cuộc họp (cắm/rút tai nghe): app tự chuyển micro/loa mặc định mới, giữ đồng bộ thời gian.
- Whisper chạy CPU (chưa bật CUDA/Vulkan), Ollama ở `%LOCALAPPDATA%\Programs\Ollama\ollama.exe`.
- `cargo check --target x86_64-pc-windows-msvc` qua cho `mr-core`, `mr-audio`, `mr-platform`.

## Cần làm trên máy Windows
1. Cài Visual Studio Build Tools (C++), CMake, LLVM (cho bindgen của whisper-rs), Rust MSVC, Node.js.
2. `npm install` rồi `npm run tauri build -- --bundles msi` (hoặc `nsis`).
3. Kiểm thử: phát hiện Teams (mới và cổ điển), consent, ghi 2 track, transcript, ghi chú.
4. Việc còn mở: ghi riêng âm thanh Teams bằng process loopback
   (`ActivateAudioInterfaceAsync` + `AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK`, Windows 10 20H1+),
   tăng tốc whisper bằng CUDA/Vulkan, ký số bản cài.
