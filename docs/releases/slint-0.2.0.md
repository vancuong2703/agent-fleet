# Agent Fleet Slint 0.2.0 — Renew P2 UI Alpha (15/11/2026)

Hoàn thành đợt **P2 — UI native dùng được** theo [kế hoạch renew Rust + Slint](../superpowers/plans/2026-11-14-agent-fleet-renew-rust-slint.md) và đóng gói EXE alpha độc lập tại `dist/AgentFleetSlint-0.2.0/AgentFleetSlint.exe`.

> **Lưu ý kiến trúc:** Ở mốc **0.2.0 (P2)**, giao diện Slint kết nối tới backend Node.js hiện có qua HTTP/WebSocket. Lõi `SQLite`, runner agent, Git worktree và bản Desktop C#/WebView2 (`2.7.45`) chưa bị thay thế (thuộc phạm vi P3–P6).

## Những điểm đã hoàn thành (Renew P2)

- **Shell Calm Workspace responsive & điều khiển tập trung (`native-slint/ui/app.slint`, `tokens.slint`, `widgets.slint`, `src/view_model.rs`):**
  - Ba trang `Jobs`, `Terminal`, `Settings`, chia 2 cột danh sách/chi tiết ở `>= 1100px` và xếp chồng có điều hướng quay lại ở `< 1100px` (`375px` / `768px` / `1440px`).
  - Hỗ trợ `Sáng` / `Tối` / `Theo hệ thống`, `Trắng thoáng` / `Giấy ấm`, `Tiếng Việt` / `English`, cỡ chữ lớn và chế độ chuyển động (`system` / `reduced` / `off`).
  - `to_prefs_ui_with_overrides` đồng bộ trực tiếp cờ CLI (`--dark`/`--light`, `--style`, `--lang`) vào UI Settings để nút đang chọn khớp giao diện thực tế; chế độ `--demo` dùng `demo://localhost` độc lập với config server trên máy.
- **Quản lý Plan, Composer & Chi tiết Job (`native-slint/ui/jobs_panel.slint`, `ui/job_detail.slint`, `src/main.rs`):**
  - Danh sách Jobs nhóm theo Plan, tạo Plan mới, lọc theo trạng thái + tìm kiếm.
  - Composer tạo task mới với agent, model catalog và thinking theo đúng model; `MetadataRequestTracker` hủy các response metadata cũ khi người dùng đổi agent/model nhanh.
  - Chi tiết Job giữ nguyên 3 tab: **Nhật ký** (streaming WebSocket `/ws` + đọc bù `afterSeq`, giữ dòng mới nhất, nút Tải lại), **Diff** (danh sách file text/binary + patch), và **Đánh giá** (tạo/cập nhật/xóa review gồm verdict, điểm `/10`, defects, category, ghi chú).
  - Đầy đủ hành động nghiệp vụ qua worker nền không chặn UI: `Retry` / `Continue` (kế thừa model/thinking), `Stop`, `Takeover PTY` (mở thẳng tab terminal của task), `Mark Done`, `Merge` (tự nhận diện cần `Force Merge` hoặc hiển thị danh sách file xung đột từ server) và `Discard`.
- **Terminal ConPTY đa tab, chọn vùng & clipboard (`native-slint/ui/terminal_panel.slint`, `src/terminal.rs`, `src/term_session.rs`):**
  - Nhiều tab độc lập (agent workspace hoặc Takeover job), giữ nguyên phiên PTY khi chuyển giữa `Jobs` / `Terminal` / `Settings`, thanh tab gọn `48px`, chip chọn Agent/Đợt cuộn ngang không bị co chữ trên `375px`.
  - Hỗ trợ kéo chọn vùng trên grid terminal và bấm **Copy chọn** qua Win32 clipboard (`CF_UNICODETEXT`), dán/gửi text, `Ctrl+C`, `Enter`, xem/ẩn text màn hình, tìm kiếm scrollback `‹` / `›`, tự reconnect WebSocket theo `Backend::instance_id()`, và `TerminalManager::shutdown_all(5s)` đóng sạch phiên do app tạo khi thoát.
- **Lưu cấu hình bền (`native-slint/src/preferences.rs`, `ui/settings_panel.slint`):**
  - Đọc/ghi `desktop-settings.json` bảo toàn các khóa desktop khác, báo lỗi lưu/tải rõ ràng và hiển thị trạng thái kết nối WebSocket (`connected` / `connecting` / `reconnecting` / `offline`).

## Kích thước gói & Kiểm chứng

- **Gói `AgentFleetSlint-0.2.0` (`scripts/package-slint.ps1`):**
  - EXE: `24,640,512` bytes (~`23.50 MiB`).
  - Thư mục unpacked `dist/AgentFleetSlint-0.2.0` (kèm README, `Demo.cmd`, `dependencies.json`, `licenses/`): `27,545,157` bytes (~`26.27 MiB`).
  - File ZIP `dist/AgentFleetSlint-0.2.0-win-x64.zip`: `10,522,633` bytes (~`10.04 MiB`).
- **Rust tests (`CARGO_TARGET_DIR=.tmp\rust-target`, `scripts/slint-preview.ps1 -Action test`):** **86 passed, 0 failed, 0 ignored** (`2.71 s`) và `0` cảnh báo Slint deprecation.
- **Kiểm chứng trên EXE đóng gói `dist/AgentFleetSlint-0.2.0/AgentFleetSlint.exe`:**
  - `--local-pty-smoke`: `LOCAL CONPTY SMOKE OK: child+grandchild killed, UTF-8/ANSI/resize verified`.
  - `npx tsx scripts/slint-smoke.mts dist/AgentFleetSlint-0.2.0/AgentFleetSlint.exe`: đạt toàn bộ `SMOKE OK`, `TERMINAL SMOKE OK`, `GUI CAPTURE OK` (live jobs + warm settings + compact 375px terminal), `GUI SHUTDOWN OK`, `SESSION CLEANUP OK`.
- **Kiểm tra trực quan ảnh PNG (`--demo` ở `375×812`, `768×1024`, `1440×900`, `Light`/`Dark`/`Warm`):** xác nhận rõ nét `×` của badge `Thất bại`, sạch nhãn `Agent` cuộn ngang trên `375px`, highlight đúng `Giấy ấm` và `demo://localhost` trong Settings.
