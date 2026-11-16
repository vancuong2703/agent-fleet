# Agent Fleet Rust + Slint UI & Core (`0.4.0`)

Đợt renew **P4 — Runner, 5 Agent CLI thật, Metering, Eval & Terminal Server (`0.4.0`)**, tiếp nối P0 (`0.1.1`), P1 / Gate G1 (`0.1.2`), P2 (`0.2.0`) và P3 (`0.3.0`). Gói phát hành gồm giao diện `AgentFleetSlint.exe` (Slint 1.18.1 `renderer-software`) và lõi backend độc lập `agent-fleet-core.exe` (`ProfileLock`, `winsqlite3.dll`, JSONL journal, Git/worktree, `TaskService` chạy 5 agent thật + `fake`, `UsageRecorder` + `token_meter`, `QuotaSampler`, `ModelPrices` + `Eval` + `UsageReport`, HTTP/1.1 + WebSocket `/ws`, `/ws/pty` và `/ws/terminal`).

> **Phạm vi chuyển tiếp:** Từ **P4 (`0.4.0`)**, `agent-fleet-core.exe` đã đạt Parity Gate G2 tương đương backend Node trên toàn bộ luồng headless/interactive của 5 agent CLI thật (`codex`, `qodercli`, `agy`, `opencode`, `dsh`), bảng giá/đánh giá/báo cáo usage và ConPTY `/ws/pty` + `/ws/terminal` (trừ nhánh bảo trì SQLite `dbMaintenance` giữ sang P6). Giao diện Slint mở rộng cho Dashboard/Usage/Eval/Prices/Agent CLI và CLI `fleet` bằng Rust thuộc **P5–P6**.

## Chạy

Mở `agent-fleet-core.exe` (hoặc desktop Node Fleet) trước để có server, hoặc chạy `--demo` ngoại tuyến. Mặc định `AgentFleetSlint.exe` ưu tiên đọc `server.json` (khi PID còn sống) rồi fallback `fleet.config.json` kèm `token` trong `%LOCALAPPDATA%\AgentFleetDesktop`. Server `agent-fleet-core.exe` hỗ trợ `--data-dir`, `--port` (cho phép `0`), `--fake-agent-script`, `--print-ready`.

```powershell
.\dist\AgentFleetSlint-0.4.0\agent-fleet-core.exe --data-dir "C:\Fleet data" --port 0 --print-ready
.\dist\AgentFleetSlint-0.4.0\AgentFleetSlint.exe --data-dir "C:\Fleet data"
.\dist\AgentFleetSlint-0.4.0\AgentFleetSlint.exe --demo
.\dist\AgentFleetSlint-0.4.0\AgentFleetSlint.exe --demo --page terminal --dark --width 375 --height 812
.\dist\AgentFleetSlint-0.4.0\AgentFleetSlint.exe --local-pty-smoke | Out-String
```

Các cờ CLI hỗ trợ: `--demo`, `--data-dir <dir>`, `--smoke`, `--fixture-terminal-smoke`, `--local-pty-smoke`, `--page jobs|terminal|settings`, `--detail-tab logs|diff|review`, `--dark` / `--light`, `--style plain|warm`, `--lang vi|en`, `--width <px>`, `--height <px>`, `--open-agent <id>`, `--terminal`, `--capture <path|->`.

`--demo` hiển thị dữ liệu minh họa ngoại tuyến (`demo://localhost`), không gọi agent thật hay đọc cấu hình server người dùng. `--local-pty-smoke` tự kiểm tra `win_pty::OwnedPty` + `JobGuard` trên ConPTY cục bộ với tiến trình Node giả lập (0 cuộc gọi LLM), xác minh UTF-8 (`Tiếng Việt`), ANSI, `resize` và diệt sạch cây tiến trình cha+con.

## Build và test từ source

Cần Rust stable và MSVC x64 + Windows SDK. Toolchain portable nằm trong `.tmp/rust-portable/toolchain`; `Cargo.lock` được giữ trong repo.

```powershell
powershell -ExecutionPolicy Bypass -File scripts/slint-preview.ps1 -Action build
# Chạy toàn bộ unit/integration test Rust (trỏ target sang Medium IL nếu repo mang Low Mandatory Level):
$env:CARGO_TARGET_DIR = "C:\TOOL\agent-fleet-upgrade\.tmp\rust-target"
powershell -ExecutionPolicy Bypass -File scripts/slint-preview.ps1 -Action test
powershell -ExecutionPolicy Bypass -File scripts/slint-preview.ps1 -Demo
powershell -ExecutionPolicy Bypass -File scripts/package-slint.ps1
```

Lưu ý Windows Low-IL: nếu thư mục repo kế thừa ACL `Mandatory Label\Low Mandatory Level`, chạy trực tiếp `cargo test` vào `native-slint/target` sẽ fail các test ConPTY/process spawn `node.exe` với lỗi `0xC0000142`. Khi trỏ `CARGO_TARGET_DIR` sang `.tmp\rust-target` hoặc chạy bản đóng gói `dist\AgentFleetSlint-0.4.0` (Medium IL), toàn bộ test Rust đều pass (`agent_fleet_core` + `agent_fleet_slint`).

## Phạm vi P2–P3 (`0.3.0`)

- **Shell Calm Workspace responsive (`ui/app.slint`, `ui/tokens.slint`, `ui/widgets.slint`):**
  - Ba trang điều hướng (`Jobs`, `Terminal`, `Settings`), bố cục tách 2 cột danh sách/chi tiết ở `>= 1100px` và xếp chồng có nút quay lại dưới `1100px` (`375px` / `768px` / `1440px`), hỗ trợ `theme` (`Sáng` / `Tối` / `Theo hệ thống`), `style` (`Trắng thoáng` / `Giấy ấm`), `EN/VI`, cỡ chữ lớn và `motion` (`system` / `reduced` / `off`).
- **Luồng Jobs đầy đủ với server Node (`ui/jobs_panel.slint`, `ui/job_detail.slint`, `src/view_model.rs`):**
  - Danh sách nhóm theo Plan/Đợt, tạo Plan mới, lọc theo trạng thái + tìm kiếm, tạo Job mới (agent, model catalog, mức thinking có `MetadataRequestTracker` chống race condition khi đổi model, `command_policy`, `check_cmd`).
  - Chi tiết Job: lịch sử các lượt chạy (`Run`), nhật ký trực tiếp streaming qua WebSocket + đọc bù `afterSeq`, tab **Diff** (text/binary + git patch), tab **Đánh giá (Review)** (tạo/sửa/xóa verdict, điểm /10, lỗi, category, ghi chú), cùng các thao tác **Retry**, **Continue**, **Stop**, **Takeover PTY**, **Mark Done**, **Merge** (tự nhắc Force Merge hoặc hiển thị file xung đột theo hợp đồng server) và **Discard**.
- **Terminal ConPTY đa tab (`ui/terminal_panel.slint`, `src/terminal.rs`, `src/term_session.rs`):**
  - Mở nhiều tab độc lập theo agent hoặc Workspace/Takeover Job, chuyển tab giữa Jobs/Terminal không mất phiên PTY.
  - Scrollback 4.000 dòng, 200 KiB replay, màu ANSI 16/256/RGB, con trỏ, alternate screen, kéo chuột chọn vùng + **Copy chọn** qua Win32 clipboard (`CF_UNICODETEXT`), dán văn bản/bracketed paste, tìm kiếm trên scrollback (EN/VI, nhảy tới/lui `‹` / `›`), cuộn chuột `SGR 1006`, reconnect WebSocket theo `Backend::instance_id()`.
  - Khi dừng hoặc thoát app, `TerminalManager::shutdown_all(5s)` đóng sạch các tab phiên terminal do Slint tạo mà không đóng server Fleet hoặc tab của phiên khác.
- **Event bus & lưu tùy chọn (`src/bus.rs`, `src/preferences.rs`):**
  - Luồng WebSocket nền cập nhật `/ws` và đồng bộ thay polling thô; hiển thị rõ trạng thái `connected` / `reconnecting` / `offline` và nút Tải lại/Kết nối lại.
  - Đọc/ghi bền `desktop-settings.json` không làm mất các khóa desktop hiện có, giữ nguyên cờ `--dark`/`--light`/`--style`/`--lang` trên CLI qua `to_prefs_ui_with_overrides`.
- **Hạ tầng Rust Core P3–P4 (`src/core/*`, `src/bin/agent_fleet_core.rs`):** `ProfileLock` (`core.lock`), dynamic `winsqlite3.dll` + JSONL store (`user_version = 2`), Git/worktree engine (`depsMode`, diff, merge, cleanup, worktree guards), `TaskService` FIFO scheduler + crash `recover()` + `JobGuard` runner, 5 adapter agent CLI thật (`codex`, `qodercli`, `agy`, `opencode`, `dsh`) kèm `fake` adapter, `UsageRecorder` + `token_meter`, `QuotaSampler` + tự chạy lại sau reset quota (tối đa 12h), `ModelPrices` + `Eval` + `UsageReport`, ConPTY `/ws/pty` & `/ws/terminal` và HTTP/1.1 + WebSocket `/ws` đạt Parity Gate G2 (sections 1–6 `contract-v2.json`).

## Kiểm chứng

```powershell
.\dist\AgentFleetSlint-0.4.0\AgentFleetSlint.exe --data-dir "C:\Fleet data" --smoke
.\dist\AgentFleetSlint-0.4.0\AgentFleetSlint.exe --demo --terminal --dark --width 375 --height 812 --capture ".tmp\terminal-375.png"
.\dist\AgentFleetSlint-0.4.0\AgentFleetSlint.exe --local-pty-smoke | Out-String
npx tsx scripts/slint-smoke.mts dist/AgentFleetSlint-0.4.0/AgentFleetSlint.exe
```

## Chưa có trong `0.4.0` (thuộc P5–P6)

- Chưa hoàn tất port giao diện Slint cho Dashboard quota tổng quan, Usage/Resources, Đánh giá model & Bảng giá và trang Agent CLI (`POST /api/dashboard/check` ở core Rust mới tổng hợp quota Codex/AGY, chưa gồm toàn bộ parser plan/models/key-pool/qoder PTY từ Node), CLI `--repair-db` & bảo trì SQLite phía Rust (`dbMaintenance` section 7), CLI `fleet` bằng Rust và gói thay thế độc lập hoàn toàn bản C#/WebView2.
