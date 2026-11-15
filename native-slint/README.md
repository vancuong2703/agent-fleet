# Agent Fleet Rust + Slint preview (`0.1.2`)

Bản thử độc lập bắt đầu trong đợt 2.7.37. UI được biên dịch bằng Rust + Slint 1.18.1,
dùng software renderer, không nhúng WebView. Server Node.js hiện tại vẫn chạy
SQLite, adapter agent, Git worktree và ConPTY phục vụ UI Jobs/Terminal. Đây chưa phải bản thay thế đầy đủ.

- Đợt renew **P0-A** (Fleet 2.7.40) nâng preview lên **0.1.1**: tách kiểu đọc protocol (`protocol.rs`) và kiểm tra cùng [fixture Node v1](../test/fixtures/renew/contract-v1.json).
- Đợt renew **P1 / Gate G1** nâng lên **0.1.2**: kiểm chứng `contract-v2.json` trong `protocol.rs`, bổ sung `win_pty.rs` (ConPTY Windows + `JobGuard` `KILL_ON_JOB_CLOSE`), `term_session.rs` (scrollback 4.000 dòng, tìm kiếm, `encode_key` 5 tham số, `mouse_wheel_bytes`, tự nối lại WebSocket theo `instanceId`), và `dsh_bridge.rs` (khởi chạy & parse JSONL `DeepSeek Harness` qua `plugins/dsh-chat`). Xem [sổ renew](../docs/renew/README.md) và [kết quả P1](../docs/renew/p1-dsh-spike.md).

## Chạy

Mở desktop Fleet trước để có server. Chạy EXE preview với thư mục dữ liệu của
server đó; mặc định `%LOCALAPPDATA%\AgentFleetDesktop`. Preview đọc cổng và token
từ `fleet.config.json` và `token`, không sửa chúng. Server CLI dùng thư mục
`%LOCALAPPDATA%\agent-fleet` cần truyền `--data-dir` rõ ràng.

```powershell
.\dist\AgentFleetSlint-0.1.2\AgentFleetSlint.exe
.\dist\AgentFleetSlint-0.1.2\AgentFleetSlint.exe --data-dir "C:\Fleet data"
.\dist\AgentFleetSlint-0.1.2\AgentFleetSlint.exe --demo
.\dist\AgentFleetSlint-0.1.2\AgentFleetSlint.exe --local-pty-smoke | Out-String
```

`--demo` chỉ hiển thị dữ liệu minh họa, không chạy agent hoặc đọc dữ liệu người dùng.
`--local-pty-smoke` tự kiểm tra `win_pty::OwnedPty` + `JobGuard` trên ConPTY cục bộ với một script Node giả lập (0 cuộc gọi LLM), xác minh UTF-8 (`Tiếng Việt`), ANSI, `resize` và kill sạch cây tiến trình cha+con.

## Build và test từ source

Cần Rust stable và MSVC x64 + Windows SDK. Toolchain portable của phiên làm việc
này nằm trong `.tmp/rust-portable/toolchain`; dependency cache cũng ở `.tmp`.
Script hỗ trợ cả toolchain portable đó và Cargo trên PATH, chỉ đặt biến môi trường
trong thời gian chạy. `Cargo.lock` được giữ trong repo.

```powershell
powershell -ExecutionPolicy Bypass -File scripts/slint-preview.ps1 -Action build
# Chạy toàn bộ 56 unit/integration test (dùng target Medium IL nếu thư mục repo mang Low Mandatory Level):
$env:CARGO_TARGET_DIR = "C:\TOOL\agent-fleet-upgrade\.tmp\rust-target"
powershell -ExecutionPolicy Bypass -File scripts/slint-preview.ps1 -Action test
powershell -ExecutionPolicy Bypass -File scripts/slint-preview.ps1 -Demo
powershell -ExecutionPolicy Bypass -File scripts/package-slint.ps1
```

Lưu ý Windows Low-IL: nếu thư mục repo kế thừa ACL `Mandatory Label\Low Mandatory Level`, chạy trực tiếp `cargo test` vào `native-slint/target` sẽ fail 4 test ConPTY spawn `node.exe` trong `win_pty::tests` với lỗi `0xC0000142` (`52/56`). Khi trỏ `CARGO_TARGET_DIR` sang `.tmp\rust-target` hoặc chạy bản đóng gói `dist\AgentFleetSlint-0.1.2` (Medium IL), toàn bộ **56/56 test** đều pass (`backend` 3/3, `protocol` 3/3, `terminal` 5/5, `term_session` 5/5, `dsh_bridge` 31/31, `win_pty` 9/9).

## Phạm vi (0.1.2)

- Danh sách Jobs thật; chọn công việc để đọc 250 sự kiện gần nhất của lần chạy mới nhất.
- Jobs/log cập nhật mỗi giây trên worker, không chặn UI. Lỗi kết nối hiện rõ, có Tải lại.
- Terminal: chọn Codex/Qoder/AGY/OpenCode/DSH rồi Mở. Server tạo workspace CLI riêng;
  không tự tiếp quản công việc đang chạy, không tự gửi prompt hoặc đồng ý trust/login.
- Terminal dùng `term_session::TerminalBuffer` (lịch sử 4.000 dòng, 200 KiB replay): màu 16/256/RGB, con trỏ, alternate screen, `encode_key` 5 tham số (phím mũi tên, F1–F12, Shift+Tab, AltGr), `mouse_wheel_bytes` (SGR 1006 / alt-screen), resize chống lặp, và thanh tìm kiếm trên scrollback (EN/VI). Đổi tab Jobs/Terminal giữ phiên.
- Reconnect WebSocket qua `Backend::instance_id()` (`GET /api/health`): tự thử nối lại tối đa 3 lần khi cùng `instanceId` của server mà không lặp output; báo rõ nếu server Fleet đã đổi instance.
- Dán nội dung qua ô nhập, hỗ trợ bracketed paste nếu CLI bật. Nút Nội dung mở
  văn bản của màn hình để chọn/copy bằng Ctrl+C. Chưa có chọn vùng ngay trên grid.
- Dừng/thoát gửi DELETE đúng phiên do preview tạo; không đóng server Fleet hoặc
  phiên của app khác.
- Hạ tầng Rust đã sẵn sàng qua Gate G1 (chưa nối thành runner chính):
  - `win_pty`: `OwnedPty` + `JobGuard` (`JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`), tìm Node và đọc private bytes tiến trình.
  - `dsh_bridge`: dựng argv/env chuẩn (`ELECTRON_RUN_AS_NODE=1`, `DSH_CHAT_FLEET=1`, `commandPolicy`, `externalTempDir`), đọc catalog `models --json`, parse JSONL (tránh cộng trùng streaming `usage` với `step_end`) và phân loại lỗi `quota`.
- Sáng/tối, một số nhãn EN/VI; theme/ngôn ngữ chưa lưu bền và thông báo backend còn tiếng Việt.
- Mục ⓘ có AboutSlint để ghi công Slint.

## Kiểm chứng và giới hạn

```powershell
.\dist\AgentFleetSlint-0.1.2\AgentFleetSlint.exe --data-dir "C:\Fleet data" --smoke
.\dist\AgentFleetSlint-0.1.2\AgentFleetSlint.exe --demo --terminal --dark --width 768 --capture ".tmp\slint-terminal.png"
.\dist\AgentFleetSlint-0.1.2\AgentFleetSlint.exe --local-pty-smoke | Out-String
npx tsx scripts/slint-smoke.mts dist/AgentFleetSlint-0.1.2/AgentFleetSlint.exe
npx tsx scripts/renew-p1-spike.mts --idle-sec 60
```

`--smoke` kiểm tra HTTP thật (jobs và log), chỉ in số lượng, không in token/nội dung.
`--capture` chụp bằng renderer Slint rồi thoát. `--open-agent codex` mở tương tác
theo yêu cầu rõ ràng; không tự gửi tác vụ model. `--local-pty-smoke` kiểm tra
ConPTY + Job Object cục bộ hoàn toàn trong Rust.

`--capture -` xuất PNG nhị phân qua stdout khi môi trường không cho EXE ghi file.
Smoke tích hợp dùng server Fleet và ConPTY thật trong thư mục tạm có dấu cách/
tiếng Việt, thay lệnh agent bằng tiến trình Node giả lập. Không gọi model hoặc
đọc tài khoản agent. Gói `AgentFleetSlint-0.1.2` gồm EXE `16.528.896` bytes (~`15,76 MiB`), tổng thư mục unpacked `19.431.353` bytes (~`18,53 MiB`) và thông báo giấy phép dependency; ZIP `8.383.281` bytes (~`7,99 MiB`). Kết quả đo chi tiết P1 xem [p1-spike-metrics.json](../docs/renew/p1-spike-metrics.json) và [p1-dsh-spike.md](../docs/renew/p1-dsh-spike.md).

Chưa có tạo/chạy/retry/merge Jobs, diff, Dashboard quota, bảng giá, đo GPU,
khởi động server tự động hoặc CLI `fleet` bằng Rust. Terminal UI vẫn kết nối server Node trong khi `win_pty` + `dsh_bridge` đã hoàn tất kiểm chứng cục bộ cho bước chuyển đổi P2+.
