# Agent Fleet Slint 0.3.0 — Renew P3 Rust Core đầu tiên (15/11/2026)

Hoàn thành đợt **P3 — Lát cắt Rust core đầu tiên (`agent-fleet-core`)** theo [kế hoạch tổng Renew Rust + Slint](../superpowers/plans/2026-11-14-agent-fleet-renew-rust-slint.md) và [kế hoạch chi tiết P3](../superpowers/plans/2026-11-15-renew-p3-rust-core-slice.md), đóng gói kèm bản UI tại `dist/AgentFleetSlint-0.3.0/`.

> **Phạm vi mốc 0.3.0 (P3):** Toàn bộ xương sống profile/lock/SQLite/JSONL/Git-worktree/HTTP/WebSocket/scheduler và `fake` agent runner đã chạy thuần bằng `agent-fleet-core.exe` (~1,91 MiB) mà **không cần Node server**, giữ tương thích dây truyền 100% với [`contract-v1.json`](../../test/fixtures/renew/contract-v1.json) và kết nối trực tiếp với `AgentFleetSlint.exe` + CLI `fleet`. Việc port các agent thật (`codex`, `qodercli`, `agy`, `opencode`, `dsh`) và trang Dashboard/Usage/Resources/Eval/CLI Rust thuộc P4–P6.

## Những điểm đã hoàn thành (Renew P3)

- **Profile, định danh & khóa single-writer (`native-slint/src/core/mod.rs`, `lock.rs`):**
  - Đọc `FLEET_DATA_DIR` hoặc `%LOCALAPPDATA%\AgentFleetDesktop`, tạo `token` 32-byte hex và `instanceId` UUIDv4 bằng CSPRNG Windows `BCryptGenRandom`.
  - Khóa profile độc quyền (`core.lock` qua Win32 `CreateFileW` với `dwShareMode = 0`) + guard `server.pid` (chặn writer thứ hai đang chạy `node.exe`, `agent-fleet-core.exe` hoặc `agent-fleet-slint.exe`), ghi `server.json` nguyên tử qua file tạm + rename và chỉ dọn khi trùng `pid` + `instanceId`.
- **SQLite động `winsqlite3.dll` & JSONL event store (`native-slint/src/core/sqlite.rs`, `store.rs`):**
  - Load động `C:\Windows\System32\winsqlite3.dll` qua Win32 FFI (`WAL`, `busy_timeout = 5000`, `user_version = 2`), không cần C compiler hay crate mới trong `Cargo.lock`.
  - Khởi tạo đủ 7 bảng (`plans`, `tasks`, `runs`, `run_model_usage`, `quota_samples`, `task_reviews`, `bench_scores`) và 7 index khớp schema Node v2.
  - Ghi/đọc event log JSONL (`logs/<runId>.jsonl`), đọc ngược theo chunk 64 KiB cho `afterSeq` / `tail`, upsert `run_model_usage` (`add_model_usage`) và tổng hợp usage.
- **Git & Worktree Engine (`native-slint/src/core/worktree.rs`):**
  - Thực thi `git.exe` UTF-8 (`CREATE_NO_WINDOW`), khóa theo `git-common-dir`, xử lý tên thư mục/tệp Unicode và có khoảng trắng.
  - Đầy đủ `current_branch`, `create_worktree` (`depsMode`: `link` junction/copy `.bin`, `copy`, `none`, ghi `/.fleet-tmp/` vào git exclude), `diff_worktree` (tạm index tách biệt, text + binary), `commit_all`, `reconcile_worktree_on_finish`, `merge_branch` (`force` / `allowDirtyUnrelated` / conflict abort) và `remove_worktree` (gỡ junction an toàn không xóa `node_modules` repo gốc).
- **TaskService, FIFO scheduler, crash recovery & `JobGuard` runner (`native-slint/src/core/service.rs`):**
  - `recover()` chạy trước khi mở cổng HTTP, dọn run `running` mồ côi thành `interrupted` và lập lịch lại hàng đợi `queued`.
  - Chạy `fake` adapter (`test/fixtures/fake-agent.mjs` / `renew-agent.mjs`) trong Win32 `JobGuard` (`KILL_ON_JOB_CLOSE`), cấp brief qua stdin, stream JSONL sự kiện (`session`, `usage`, `message`, `command`, `file_edit`, `error`), phát `BusMsg` (`Plan`, `Task`, `Run`, `Event`, `ModelUsage`), chạy `checkCmd`, hỗ trợ `retry` / `continue` / `stop` / `takeOver` / `markDone` / `merge` (`filesSnapshot`) / `discard` / `wait`, và bảng Qoder `/effort`.
- **HTTP/1.1 + WebSocket `/ws` server & entrypoint `agent-fleet-core` (`native-slint/src/core/http_server.rs`, `src/bin/agent_fleet_core.rs`):**
  - Dùng `std::net::TcpListener` + `tungstenite = "0.30.0"` (`PrefixedStream`), thực thi đủ kiểm tra `Host` (`403`), `Origin` (`403`), constant-time token header/cookie/`/ws?token=` (`401`), chống CSRF non-JSON `415`, `/auth?token=` cookie login, và schema lỗi `400` khớp hợp đồng Node.
  - Hỗ trợ `--data-dir`, `--port` (kể cả `--port 0`), `--fake-agent-script`, `--print-ready`, `SetConsoleCtrlHandler` và `POST /api/shutdown`.
- **Tích hợp UI Slint & Kiểm chứng chéo hai backend (`src/backend.rs`, `scripts/renew-contract.mts`, `test/renew/contract.test.ts`):**
  - Cập nhật `Backend::from_directory` ưu tiên đọc `server.json` (khi PID còn sống) trước khi fallback `fleet.config.json`, giúp `AgentFleetSlint.exe` kết nối mượt khi `agent-fleet-core` chạy `--port 0`.
  - Tham số hóa `captureContract('node' | 'rust')` kiểm chứng song song cả Node và `agent-fleet-core.exe` khớp 100% [`contract-v1.json`](../../test/fixtures/renew/contract-v1.json), kèm test chặn writer thứ hai `core.lock` và `AgentFleetSlint.exe --smoke`.

## Đóng gói & Kiểm chứng

- **Gói `dist/AgentFleetSlint-0.3.0` (`scripts/package-slint.ps1` `--locked --offline`):**
  - `AgentFleetSlint.exe`: `24,704,000` bytes (~`23.56 MiB`).
  - `agent-fleet-core.exe`: `2,000,896` bytes (~`1.91 MiB`).
  - Thư mục unpacked `dist/AgentFleetSlint-0.3.0`: `505` tệp, `29,610,221` bytes (~`28.24 MiB`, kèm README, `Demo.cmd`, `dependencies.json`, `licenses/`).
  - Bản nén `dist/AgentFleetSlint-0.3.0-win-x64.zip`: `11,290,247` bytes (~`10.77 MiB`).
- **Rust tests (`CARGO_TARGET_DIR=.tmp\rust-target`, `scripts/slint-preview.ps1 -Action test`):**
  - `agent_fleet_core` (lib): **35 passed, 0 failed** (`7.16 s`).
  - `agent_fleet_slint` (bin): **74 passed, 0 failed** (`2.66 s`).
  - Tổng cộng: **109 passed, 0 failed, 0 ignored**.
- **Contract & TypeScript (trỏ thẳng vào 2 `.exe` trong `dist/AgentFleetSlint-0.3.0`):**
  - `npx vitest run test/renew/contract.test.ts test/renew/contract-v2.test.ts --maxWorkers=1 --testTimeout=60000`: **2 test files passed, 6 tests passed** (`contract.test.ts` 4/4 gồm Node + Rust `contract-v1.json` + `core.lock` + live `AgentFleetSlint --smoke`; `contract-v2.test.ts` 2/2).
  - `npx tsc --noEmit`: thoát code `0`.
- **Smoke trên bản đóng gói `dist/AgentFleetSlint-0.3.0/AgentFleetSlint.exe`:**
  - `--local-pty-smoke`: `LOCAL CONPTY SMOKE OK: child+grandchild killed, UTF-8/ANSI/resize verified`.
  - `npx tsx scripts/slint-smoke.mts dist/AgentFleetSlint-0.3.0/AgentFleetSlint.exe`: `SMOKE OK`, `TERMINAL SMOKE OK`, `GUI CAPTURE OK`, `GUI SHUTDOWN OK`, `SESSION CLEANUP OK`.
