# Renew — sổ triển khai

Theo [plan Rust + Slint](../superpowers/plans/2026-11-14-agent-fleet-renew-rust-slint.md).
Mỗi đợt hoàn thành một lát cắt có kiểm chứng; không đánh dấu xong toàn bộ P0 khi
chưa đo baseline và chưa khóa đầy đủ các hợp đồng.

## P0-A — baseline chức năng và hợp đồng đầu tiên

Trạng thái: **đã kiểm chứng và đóng gói trong [2.7.40](../releases/2.7.40.md)**;
Slint preview **0.1.1**. Node có 1.280 tests pass, Rust 6 tests pass; smoke chính
artifact Slint đạt HTTP/WS/ConPTY/cleanup. P0 tổng thể vẫn đang làm.

Baseline ứng dụng: **2.7.39**, gồm bản sửa Qoder effort; Git HEAD còn ở 2.7.35 và
có thay đổi chưa commit từ những đợt trước. Không tạo worktree mới từ HEAD rồi coi
nó là baseline hiện tại.

- `scripts/renew-baseline.mts`: ghi HEAD/branch, danh sách file dirty, SHA-256 các
  nguồn lõi, thông số máy và kích thước/hash artifact 2.7.39 + Slint 0.1.0.
  Không đọc profile/token/config tài khoản. Kết quả đặt trong `.tmp/renew baseline */`.
  [Snapshot đã lưu](p0-source-snapshot.json) là working tree đang làm P0-A, bao gồm
  thay đổi chưa commit; không phải bản source sạch từ tag 2.7.39.
- `scripts/renew-contract.mts`: tạo repo có khoảng trắng/tiếng Việt và profile
  riêng trong `.tmp`; chỉ chạy fixture Node `test/fixtures/renew-agent.mjs`.
  CLI được pin vào URL + instance + token file của server thử, không tự kết nối app đang dùng.
- [Fixture hợp đồng v1](../../test/fixtures/renew/contract-v1.json) lấy từ API/CLI
  đang chạy thật; dùng chung cho Node integration test và Rust protocol test.
- `native-slint/src/protocol.rs`: kiểu đọc Task/RunRef/EventEnvelope, sử dụng
  ngay trong backend Slint. Chưa phải domain model hoặc Rust core đầy đủ.
- [Bản kiểm kê parity](p0-parity-inventory.md): DeepSeek Harness chuẩn bị, main agent
  rà lại theo source. Không dùng model khác trong đợt này.

### Hợp đồng v1 đã bao phủ

HTTP health và auth; lỗi 400/401/403/404/409; tạo plan/task; thành công và agent exit 3;
task `review` khác run `done`/`failed`; CLI `wait` thất bại exit 1 nhưng `result` exit 0;
retry/continue tăng attempt; events qua WS khớp JSONL đọc qua REST, `afterSeq`;
merge giữ snapshot hai file (text + binary) sau khi xóa worktree fixture; Qoder thinking
metadata của model đã biết/chưa biết; schema 7 bảng và `user_version` thực tế.

Chuẩn hóa chỉ ID, instance, đường dẫn fixture, timestamp, PID, duration; giữ đúng
kiểu số của timestamp/PID/duration. Không chuẩn hóa mất `null`, `0`, status,
exit code, sequence, Unicode, model/thinking, token/cost hoặc nội dung event.
Thứ tự trường JSON không quan trọng; thứ tự event và attempt có nghĩa.

Fixture không chứa token; không snapshot request headers hoặc môi trường tiến trình.
`--write-reference` chỉ tạo fixture khi chưa tồn tại, không tự ghi đè baseline để làm test pass.

```powershell
npx tsx scripts/renew-baseline.mts
npx tsx scripts/renew-contract.mts
npx vitest run test/renew/contract.test.ts --maxWorkers=1 --testTimeout=20000
powershell -ExecutionPolicy Bypass -File scripts/slint-preview.ps1 -Action test
```

Profile/repo tạm được giữ để kiểm tra bằng chứng; không có junction `node_modules`.
Chỉ merge/remove worktree do chính fixture tạo, không đổi nhánh hoặc merge repo dự án này.

### Chưa bao phủ (P0-A)

Xem mục **P0-B** bên dưới; từ thời điểm chốt P0-B, các giới hạn trên của P0-A đã được mở rộng và đo đạt bằng dữ liệu thật.

## P0-B — đo baseline hiệu năng, hợp đồng v2 và hợp đồng kiến trúc

Trạng thái: **đã hoàn thành và kiểm chứng** (trước khi mở **P1**).

- `scripts/renew-benchmark.mts` (OpenCode + Leader review/chỉnh sửa): đo kiểm soát trên profile `.tmp/renew benchmark */`, không đọc/ghi `%LOCALAPPDATA%`. Kết quả lưu ở [docs/renew/p0-benchmark.json](p0-benchmark.json) (5 lần mở legacy, 60s idle, 5 lần Slint demo + 10s idle UI-only, workload 10.000 tasks + 50 MiB JSONL, và kích thước gói):
  - **Legacy `AgentFleet-2.7.40`**: cold **1,40 s**, warm p95 **1,18 s** (`windowMs` ~1,80–2,08 s), whole-tree idle App RAM median **358 MiB** (`375.414.784` bytes, `agentPrivateBytes = 0`), CPU median **0,978 %**, gói unpacked **152,45 MiB** (9 tiến trình cây con: `AgentFleet.exe`, `node.exe`, `conhost.exe`, `msedgewebview2.exe`).
  - **Slint preview `0.1.1` (`ui_preview_only_no_core`)**: demo render p95 **2,07 s** (`1100×760` PNG verified), connected startup **~0,24 s**, UI Private Bytes median **10,4 MiB** (chưa có core/PTY/runtime), node runner **246,5 MiB**, gói unpacked **18,3 MiB**.
  - **Workload lớn (10.000 tasks, 50 MiB JSONL trên 26 file, 1 file 10 MiB)**: `/api/tasks` p50 **102,17 ms** / p95 **135,97 ms**; `/api/runs/:id/events?tail=250` p95 **28,54 ms**; `/api/dashboard` p50 **15,52 ms**.
- `scripts/renew-contract-v2.mts` + [test/fixtures/renew/pty-echo.mjs](../../test/fixtures/renew/pty-echo.mjs) + [test/fixtures/renew/contract-v2.json](../../test/fixtures/renew/contract-v2.json) + `test/renew/contract-v2.test.ts`: khóa thêm AGY `commandPolicy`/`allowedCommands`, `/stop`, `/takeover` + `/ws/pty` + `/done` + `/discard`, `TaskService.recover()` sau crash (giữ trạng thái `interrupted`, không tự chạy lại prompt), `/review` + `/bench-scores` + `/model-prices` + `/eval` + `/usage-report`, `/agents` + `codex` model prefs + `PATCH` + Qoder reasoning + schema `desktop-settings.json`, `/api/terminal-sessions` + `/ws/terminal` detach/replay/`DELETE`, và `checkDatabase`/`repairDatabase` trên chỉ mục hỏng (`idx_runs_taskId`).
- [Hợp đồng kiến trúc P0-B](p0-architecture-contract.md) (DSH soạn, Leader rà và chốt mục 6 Q1–Q7): phân định single-writer W1–W7 theo `FLEET_DATA_DIR`, UI close policy Mode A (`attached` mặc định) / Mode B (`detached`), phục hồi crash, Windows Job Object J1–J6, protocol/session IDs, và đặc tả DSH bridge S1–S4 cho P1.

```powershell
npx vitest run test/renew/contract.test.ts test/renew/contract-v2.test.ts --maxWorkers=1 --testTimeout=30000
npx tsc --noEmit
npx tsx scripts/renew-benchmark.mts --idle-sec 60 --launches 5 --write-doc docs/renew/p0-benchmark.json
```

## P1 — Spike ConPTY / Job Object & DSH Bridge (Gate G1)

Trạng thái: **đã hoàn thành và kiểm chứng** (bản Rust + Slint **0.1.2**, đóng gói tại `dist/AgentFleetSlint-0.1.2`).

- **`native-slint` 0.1.2 (`win_pty`, `term_session`, `dsh_bridge`, `protocol`, `terminal`, `backend`)**:
  - **ConPTY + Job Object (`native-slint/src/win_pty.rs`)**: `OwnedPty` + `JobGuard` (`JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`, `CREATE_SUSPENDED` → `AssignProcessToJobObject` → `ResumeThread`). Test `win_pty::tests` (9/9 PASS ở Medium IL) xác minh 30 phiên ConPTY tuần tự (`60` PIDs đều tắt, mức tăng private bytes phiên 5→30 `< 32 MiB`), kill sạch cây tiến trình con tách rời (`detached descendant`) + nested job, UTF-8 `Tiếng Việt` / ANSI / resize, và `AgentFleetSlint-0.1.2 --local-pty-smoke` (`154,5 ms`, `EXIT=0`, `LOCAL CONPTY SMOKE OK`).
  - **Terminal & reconnect (`native-slint/src/term_session.rs`, `terminal.rs`, `backend.rs`, `ui/app.slint`)**: nâng cấp `TerminalBuffer` (4.000 dòng scrollback, 200 KiB replay), thanh tìm kiếm scrollback EN/VI, `encode_key` 5 tham số (F1–F12, Shift+Tab, AltGr), `mouse_wheel_bytes` (SGR 1006 / alt-screen), kiểm tra `instanceId` (`/api/health`) để phát hiện đổi server và reconnect WebSocket tối đa 3 lần khi cùng instance. Smoke `scripts/slint-smoke.mts` với `dist/AgentFleetSlint-0.1.2/AgentFleetSlint.exe` pass trọn vẹn (`SMOKE OK`, `TERMINAL SMOKE OK`, `GUI SHUTDOWN OK`, `SESSION CLEANUP OK`).
  - **DSH Bridge Rust (`native-slint/src/dsh_bridge.rs`, 31/31 test PASS)**: parity 2.7.43 (`commandPolicy`, `externalTempDir`, phân loại lỗi `quota`), giải mã `DshEvent::Model`, và test `parses_real_dsh_smoke_jsonl_without_double_counting_usage` đối chiếu [test/fixtures/renew/dsh-real-smoke.jsonl](../../test/fixtures/renew/dsh-real-smoke.jsonl) để không cộng đúp streaming `{"type":"usage"}` với `step_end`.
  - **Kiểm thử Rust & lưu ý Windows Low-IL**: ở Medium IL (`$env:CARGO_TARGET_DIR = "C:\TOOL\agent-fleet-upgrade\.tmp\rust-target"`), toàn bộ crate đạt **56 passed, 0 failed, 0 ignored** trong `2,81 s` (`backend` 3/3, `protocol` 3/3, `terminal` 5/5, `term_session` 5/5, `dsh_bridge` 31/31, `win_pty` 9/9). Khi chạy mặc định ở thư mục repo mang `Low Mandatory Level` (`native-slint/target`), 4 test ConPTY spawn `node.exe` gặp `0xC0000142` (`52 passed, 4 failed`), trong khi `.tmp\rust-target` và bản đóng gói `dist/AgentFleetSlint-0.1.2` (Medium IL) pass 100%.
- **Đo S1–S4 & RAM/CPU 60s thực tế (`scripts/renew-p1-spike.mts --idle-sec 60` → [p1-spike-metrics.json](p1-spike-metrics.json), [p1-dsh-spike.md](p1-dsh-spike.md))**, 0 cuộc gọi LLM upstream:
  - **S1 (`DeepSeek Harness.exe` `0.2.2-rc.2` + `ELECTRON_RUN_AS_NODE=1` + `DSH Chat 0.3.0`)**: `-V` `164,6 ms` (exit `0`); `--check` median `219,6 ms`; `models --json` + `DSH_CHAT_FLEET=1` `2173,5 ms` (`6` models / `3` providers, `reasoningLevels=["off","low","high","max"]` default `"high"`, `warning=""`); F1 trap `--install <dir> -V` exit `1` (`70,4 ms`). Ghi nhận `DeepSeek Harness.exe` là binary GUI-subsystem nên PowerShell cần pipe (`Stdio::piped()` / `| Out-String`).
  - **S2/S3 (`mock-provider.mjs` prompt `"P1_SPIKE_LOCAL"`)**: `session` sau **`1211,9 ms`**, `final` sau **`1296,3 ms`**; thu 10 IPC frame `run` (xác nhận `state` đến trước `ready`/`bootstrap` và `final.model` là object `{provider,model}`) + 1 frame `listing` (`models`); `createDshParser` (Node) và `dsh_bridge.rs` (Rust) cùng khớp `1` session, `1` message deduped, `1` usage (`64/12` tokens) trên `dsh-real-smoke.jsonl`.
  - **S4 & Tài nguyên (60s idle sau `final`)**: crash tree kill `431,7 ms` diệt sạch 2/2 PIDs; 2 tiến trình DSH idle 60s có `PrivateMemorySize64` **median `184,01 MiB`** (p95 `207,85 MiB`, giảm còn ~`160 MiB` sau ~31 s GC), `WorkingSet64` median `211,19 MiB` (p95 `234,54 MiB`), CPU idle mean **`0,03 %`** (`<= 1 %`). Mô hình spawn theo lượt (`dsh-chat run`) giữ RAM sidecar idle giữa các lượt ở **`0 MiB`**.
  - **Kích thước gói**: `dist/AgentFleetSlint-0.1.2` (`18,53 MiB` unpacked; EXE `16.528.896` B / `15,76 MiB`; ZIP `8.383.281` B / `7,99 MiB`) + `plugins/dsh-chat` runtime (`112.568` B / `0,107 MiB`, bỏ `test/`) = **`19.543.921` B (`18,64 MiB` ≤ 80 MiB)** (`ELECTRON_RUN_AS_NODE=1` tránh kẹp `node.exe` ~89 MiB).
- **Kiểm chứng chéo qua Agent Fleet (`p-8u5lin`, base `main` `76b9abf`, các task check-only đã discard sạch)**: `t-y40ylr` (`dsh` chạy `fleet-smoke.mts` PASS, `r-807xx4`), `t-yairm5` (`qodercli` chạy `contract.test.ts` + `contract-v2.test.ts` 4/4 PASS, `r-8o304b`), `t-ge4n7s` (`codex` kiểm tra parity `server/adapters/dsh.ts` vs P0-B, `r-litosm`).

```powershell
$env:CARGO_TARGET_DIR = "C:\TOOL\agent-fleet-upgrade\.tmp\rust-target"
powershell -ExecutionPolicy Bypass -File scripts/slint-preview.ps1 -Action test
powershell -ExecutionPolicy Bypass -File scripts/package-slint.ps1
.\dist\AgentFleetSlint-0.1.2\AgentFleetSlint.exe --local-pty-smoke | Out-String
npx tsx scripts/slint-smoke.mts dist/AgentFleetSlint-0.1.2/AgentFleetSlint.exe
npx tsx scripts/renew-p1-spike.mts --idle-sec 60
npx vitest run test/renew/contract.test.ts test/renew/contract-v2.test.ts --maxWorkers=1 --testTimeout=30000
npx tsc --noEmit
```

## P2 — UI native dùng được (`AgentFleetSlint-0.2.0`)

Trạng thái: **đã hoàn thành và kiểm chứng** ([AgentFleetSlint-0.2.0](../releases/slint-0.2.0.md), đóng gói tại `dist/AgentFleetSlint-0.2.0`).

- **`native-slint` 0.2.0 (`ui/*.slint`, `src/view_model.rs`, `src/main.rs`, `src/preferences.rs`, `src/bus.rs`, `src/terminal.rs`):**
  - Hoàn thiện shell Calm Workspace responsive (`375` / `768` / `1440`, `Sáng`/`Tối`/`Theo hệ thống`, `Trắng thoáng`/`Giấy ấm`, `VI`/`EN`, cỡ chữ, motion) và đồng bộ CLI flags (`to_prefs_ui_with_overrides`).
  - Nối đầy đủ luồng Jobs với backend Node qua HTTP/WS (`/ws` + đọc bù `afterSeq`): Plan + Composer (model catalog, thinking, `MetadataRequestTracker`), chi tiết **Nhật ký / Diff / Đánh giá**, hành động `Retry` / `Continue` / `Stop` / `Takeover PTY` / `Mark Done` / `Merge` (có nhắc Force Merge & file xung đột) / `Discard`.
  - Terminal ConPTY đa tab, chọn vùng + copy Win32 clipboard (`CF_UNICODETEXT`), tìm kiếm scrollback, reconnect theo `instanceId`, và dọn phiên khi thoát (`TerminalManager::shutdown_all(5s)`).
  - Đọc/ghi bền `desktop-settings.json` không mất key của app cũ và hiện trạng thái WS trong Settings.
- **Kích thước & Kiểm chứng đóng gói (`scripts/package-slint.ps1`):**
  - EXE `24.640.512` B (`23,50 MiB`), unpacked `27.545.157` B (`26,27 MiB`), ZIP `10.522.633` B (`10,04 MiB`).
  - Rust Medium-IL (`CARGO_TARGET_DIR=.tmp\rust-target`): **86 passed, 0 failed** (`2,71 s`).
  - Bản đóng gói `dist/AgentFleetSlint-0.2.0/AgentFleetSlint.exe`: `--local-pty-smoke` PASS (`LOCAL CONPTY SMOKE OK`), `npx tsx scripts/slint-smoke.mts` mở rộng PASS (`SMOKE OK`, `TERMINAL SMOKE OK`, `GUI CAPTURE OK`, `GUI SHUTDOWN OK`, `SESSION CLEANUP OK`), cùng kiểm tra trực quan PNG `375`/`768`/`1440`.
- **Chưa làm (mở đường P3–P6):** chưa thay backend Node (Dashboard, Agent CLI, Usage/Resources, Eval, Rust core `SQLite`/runner/`fleet` CLI và gói thay thế hoàn toàn app C#/WebView2).

```powershell
$env:CARGO_TARGET_DIR = "C:\TOOL\agent-fleet-upgrade\.tmp\rust-target"
powershell -ExecutionPolicy Bypass -File scripts/slint-preview.ps1 -Action test
powershell -ExecutionPolicy Bypass -File scripts/package-slint.ps1
.\dist\AgentFleetSlint-0.2.0\AgentFleetSlint.exe --local-pty-smoke | Out-String
npx tsx scripts/slint-smoke.mts dist/AgentFleetSlint-0.2.0/AgentFleetSlint.exe
npx tsc --noEmit
npx vitest run
```

## P3 — Lát cắt Rust Core đầu tiên (`agent-fleet-core` · `AgentFleetSlint-0.3.0`)

Trạng thái: **đã hoàn thành và kiểm chứng** ([AgentFleetSlint-0.3.0](../releases/slint-0.3.0.md), [plan chi tiết P3](../superpowers/plans/2026-11-15-renew-p3-rust-core-slice.md), đóng gói tại `dist/AgentFleetSlint-0.3.0`).

- **`native-slint/src/core/` & `src/bin/agent_fleet_core.rs` (`0.3.0`, zero crate mới ngoài `Cargo.lock`):**
  - `mod.rs` + `lock.rs` (W1–W7): `ProfileLock` dùng Win32 `CreateFileW` (`dwShareMode = 0`) trên `core.lock` + guard `server.pid`, `server.json` atomic, chỉ dọn file khớp `pid` + `instanceId`.
  - `sqlite.rs` + `store.rs`: load động `winsqlite3.dll` (`WAL`, `user_version = 2`), đủ 7 bảng + 7 index, event journal JSONL (`afterSeq`/`tail` đọc ngược 64 KiB chunk), `add_model_usage` và tổng hợp usage.
  - `worktree.rs`: khóa theo `git-common-dir`, `createWorktree` (`depsMode`), `diffWorktree` (text + binary + UTF-8), `commitAll`, `reconcileWorktreeOnFinish`, `mergeBranch`, `removeWorktree` giữ nguyên `node_modules` gốc.
  - `service.rs`: `recover()` chạy trước khi mở HTTP, scheduler FIFO, `fake` adapter trong Win32 `JobGuard` (`KILL_ON_JOB_CLOSE`), phát đủ `BusMsg` (gồm `modelUsage`), Qoder `/effort`, và state machine `run`/`retry`/`continue`/`stop`/`takeOver`/`markDone`/`merge`/`discard`/`wait`.
  - `http_server.rs` + `bin/agent_fleet_core.rs`: `TcpListener` + `tungstenite` `/ws` (`PrefixedStream`), `Host`/`Origin`/constant-time token/`415`/validation `400`, CLI `--data-dir`/`--port`/`--fake-agent-script`/`--print-ready`, `SetConsoleCtrlHandler` + `POST /api/shutdown`.
  - `backend.rs`: `Backend::from_directory` ưu tiên đọc `server.json` (PID sống) trước khi fallback `fleet.config.json`.
- **Kiểm chứng chéo & Đóng gói (`dist/AgentFleetSlint-0.3.0`):**
  - `AgentFleetSlint.exe` (`24.704.000` B / `23,56 MiB`) + `agent-fleet-core.exe` (`2.000.896` B / `1,91 MiB`).
  - Rust Medium-IL: **109 passed, 0 failed** (`35` `agent_fleet_core` + `74` `agent_fleet_slint`).
  - Dual-backend contract (`scripts/renew-contract.mts`, `test/renew/contract.test.ts`, `contract-v2.test.ts` trỏ thẳng EXE đóng gói): **6/6 tests PASS** (cả Node lẫn `agent-fleet-core.exe` khớp 100% [`contract-v1.json`](../../test/fixtures/renew/contract-v1.json), chặn writer thứ hai `core.lock`, live `AgentFleetSlint --smoke`), `npx tsc --noEmit` PASS, `--local-pty-smoke` PASS, `scripts/slint-smoke.mts` PASS.
- **Chưa làm (mở đường P4–P6):** chạy các agent thật (`codex`, `qodercli`, `agy`, `opencode`, `dsh`) từ Rust core, `/ws/pty` & `/ws/terminal` server-side trong `agent-fleet-core`, các trang Dashboard/Usage/Resources/Eval, và CLI `fleet` thuần Rust.

```powershell
$env:CARGO_TARGET_DIR = "C:\TOOL\agent-fleet-upgrade\.tmp\rust-target"
powershell -ExecutionPolicy Bypass -File scripts/slint-preview.ps1 -Action test
powershell -ExecutionPolicy Bypass -File scripts/package-slint.ps1
.\dist\AgentFleetSlint-0.3.0\AgentFleetSlint.exe --local-pty-smoke | Out-String
npx tsx scripts/slint-smoke.mts dist/AgentFleetSlint-0.3.0/AgentFleetSlint.exe
$env:FLEET_RUST_CORE_BIN = "C:\TOOL\agent-fleet-upgrade\dist\AgentFleetSlint-0.3.0\agent-fleet-core.exe"
$env:FLEET_SLINT_BIN = "C:\TOOL\agent-fleet-upgrade\dist\AgentFleetSlint-0.3.0\AgentFleetSlint.exe"
npx vitest run test/renew/contract.test.ts test/renew/contract-v2.test.ts --maxWorkers=1 --testTimeout=60000
npx tsc --noEmit
```

## P4 — Runner và agent thật (Parity Gate G2 · `AgentFleetSlint-0.4.0`)

Trạng thái: **đã hoàn thành và kiểm chứng** ([AgentFleetSlint-0.4.0](../releases/slint-0.4.0.md), [plan chi tiết P4](../superpowers/plans/2026-11-16-renew-p4-real-runner-adapters.md), đóng gói tại `dist/AgentFleetSlint-0.4.0`).

- **`native-slint/src/core/` & `src/bin/agent_fleet_core.rs` (`0.4.0`, zero crate mới ngoài `Cargo.lock`):**
  - `adapters/*` (`codex`, `qodercli`, `agy`, `opencode`, `dsh`, `fake`, `metadata`, `permissions`): port đủ CLI specs/parsers thật, model alias normalization (`Qwen4-Max-Preview` → `qmodel_latest`), command permissions AGY `--settings` và DSH sandbox (`has_dsh_full_access`).
  - `process.rs` + `runner.rs`: `JobGuard` fail-closed + `Toolhelp32` + `GetProcessTimes` cleanup, watchdog tổng (cảnh báo 80%)/idle/mạng, thử lại Qoder `auto` fallback (tối đa 3 lượt), bounded drain OpenCode, `checkCmd`, `redact_sensitive`.
  - `token_meter.rs` + `usage.rs` + `quota.rs`: `create_qoder_meter` (`attributionOnly`), `UsageRecorder`, model catalog/prefs 24h cache, calibrated rates, Codex RPC + AGY `/usage` + rollout + outlier filter (`build_quota_samples`).
  - `prices.rs` + `eval.rs` + `pty_manager.rs`: `ModelPrices` validation, `Eval`/`UsageReport` giữ `null` ≠ `0`, ConPTY `/ws/pty` & `/ws/terminal` (`DashboardTerminals` 60 s unclaimed TTL / 300 s grace / 200 KiB replay).
  - `service.rs` + `http_server.rs` + `bin/agent_fleet_core.rs`: tích hợp đầy đủ adapter thật, `model_mismatch`, `retryOnQuota`, khóa nguyên tử `schedule_queued`, `worktree_guards`, URL segment decode `%2F`, HTTP/WS P4 và thứ tự đóng server sạch.
- **Kiểm chứng chéo & Đóng gói (`dist/AgentFleetSlint-0.4.0`):**
  - `AgentFleetSlint.exe` (`24.561.152` B / `23,42 MiB`) + `agent-fleet-core.exe` (`4.312.576` B / `4,11 MiB`); unpacked `505` tệp (`31.779.666` B), ZIP `12.072.090` B.
  - Rust Medium-IL: **284 passed, 0 failed** (`210` `agent_fleet_core` + `74` `agent_fleet_slint`).
  - Dual-backend contract (`scripts/renew-contract-v2.mts` + `renew-contract-v2-rust.mts` + `test/renew/contract-v2.test.ts` trỏ thẳng EXE đóng gói): **7/7 tests PASS** (cả Node lẫn Rust khớp 100% [`contract-v1.json`](../../test/fixtures/renew/contract-v1.json) và sections 1–6 [`contract-v2.json`](../../test/fixtures/renew/contract-v2.json)), `npx tsc --noEmit` PASS, `--local-pty-smoke` PASS, `scripts/slint-smoke.mts` PASS, probe chỉ-đọc `GET /api/agents*` xác nhận 5/5 CLI cài thật trên máy.
- **Chưa làm (mở đường P5–P6):** `POST /api/dashboard/check` đầy đủ (parser plan/models/key-pool/qoder PTY từ Node), UI Slint cho các trang Dashboard/Agent CLI/Usage/Eval/Bảng giá (P5), nhánh 7 `dbMaintenance` & `--repair-db`, CLI `fleet` Rust và thay thế hoàn toàn app C#/WebView2 (P6).

```powershell
$env:CARGO_TARGET_DIR = "C:\TOOL\agent-fleet-upgrade\.tmp\rust-target"
powershell -ExecutionPolicy Bypass -File scripts/slint-preview.ps1 -Action test
powershell -ExecutionPolicy Bypass -File scripts/package-slint.ps1
.\dist\AgentFleetSlint-0.4.0\AgentFleetSlint.exe --local-pty-smoke | Out-String
npx tsx scripts/slint-smoke.mts dist/AgentFleetSlint-0.4.0/AgentFleetSlint.exe
$env:FLEET_RUST_CORE_BIN = "C:\TOOL\agent-fleet-upgrade\dist\AgentFleetSlint-0.4.0\agent-fleet-core.exe"
$env:FLEET_SLINT_BIN = "C:\TOOL\agent-fleet-upgrade\dist\AgentFleetSlint-0.4.0\AgentFleetSlint.exe"
npx vitest run test/renew/contract.test.ts test/renew/contract-v2.test.ts --maxWorkers=1 --testTimeout=60000
npx tsc --noEmit
```

## P5 — Hoàn thiện sản phẩm (`AgentFleetSlint-0.5.0`)

Trạng thái: **đã hoàn thành và kiểm chứng** ([AgentFleetSlint-0.5.0](../releases/slint-0.5.0.md), [plan chi tiết P5](../superpowers/plans/2026-11-16-renew-p5-product-completion.md), đóng gói tại `dist/AgentFleetSlint-0.5.0`).

- **`native-slint` 0.5.0 (3 binary thuần Rust: `AgentFleetSlint.exe`, `agent-fleet-core.exe`, `fleet.exe`):**
  - `db_maintenance.rs` + `observability.rs` + `dashboard_status.rs`: port đầy đủ `check_database` / `backup_database` / `repair_database` (`reindex` → `recreate-indexes` → `rebuild`, `--repair-db`, section 7 `contract-v2.json`), `ConnectionRegistry` (`/api/connections`), `leader_guide` (`/api/leader-guide`), `compute_stats` (`/api/stats`), `Observability` (`/api/observability`, lấy mẫu RAM/CPU hệ thống + App/Agent Private Bytes theo từng run), `validate_repository` (`/api/repositories/validate`), và `POST /api/dashboard/check` (parser đầy đủ cho 5 agent + Qoder ConPTY picker).
  - `src/bin/fleet.rs`: CLI `fleet.exe` thuần Rust tương thích 100% lệnh, `--json`, mã thoát, client headers và instance pinning của `cli/fleet.ts`.
  - `ui/{dashboard_panel,eval_panel,usage_panel,settings_panel,app}.slint` + `backend.rs` + `view_model.rs` + `main.rs`: hoàn thiện đủ 6 trang giao diện (`dashboard`, `jobs`, `terminal`, `eval`, `usage`, `settings` có Connected Tools & Leader Guide), tự khởi chạy `agent-fleet-core.exe` (`Backend::ensure_core_running`).
- **Kiểm chứng chéo & Đóng gói (`dist/AgentFleetSlint-0.5.0`):**
  - `AgentFleetSlint.exe` (`37.127.680` B / `35,41 MiB`) + `agent-fleet-core.exe` (`6.576.640` B / `6,27 MiB`) + `fleet.exe` (`2.832.384` B / `2,70 MiB`); unpacked `506` tệp (`49.442.952` B / `47,15 MiB`), ZIP `17.138.466` B (`16,34 MiB`).
  - Rust Medium-IL: **326 passed, 0 failed** (`238` `agent_fleet_core` + `77` `agent-fleet-slint` + `11` `fleet`).
  - Dual-backend contract (`test/renew/contract.test.ts` + `test/renew/contract-v2.test.ts` trỏ thẳng 3 EXE đóng gói): **7/7 tests PASS** (cả Node lẫn Rust khớp 100% [`contract-v1.json`](../../test/fixtures/renew/contract-v1.json) và toàn bộ **7/7 phần** của [`contract-v2.json`](../../test/fixtures/renew/contract-v2.json) gồm cả `dbMaintenance`), `npx tsc --noEmit` PASS, `--local-pty-smoke` PASS, `scripts/slint-smoke.mts` PASS (gồm chụp PNG 6 trang và smoke `fleet.exe`).
- **Còn lại (P6 — Dữ liệu và phát hành thay thế):** chạy thử độ bền dài hạn, kiểm thử migration/rollback profile và chuyển gói phát hành mặc định sang bản thuần Rust + Slint.

```powershell
$env:CARGO_TARGET_DIR = "C:\TOOL\agent-fleet-upgrade\.tmp\rust-target"
powershell -ExecutionPolicy Bypass -File scripts/slint-preview.ps1 -Action test
powershell -ExecutionPolicy Bypass -File scripts/package-slint.ps1
.\dist\AgentFleetSlint-0.5.0\AgentFleetSlint.exe --local-pty-smoke | Out-String
npx tsx scripts/slint-smoke.mts dist/AgentFleetSlint-0.5.0/AgentFleetSlint.exe
$env:FLEET_RUST_CORE_BIN = "C:\TOOL\agent-fleet-upgrade\dist\AgentFleetSlint-0.5.0\agent-fleet-core.exe"
$env:FLEET_SLINT_BIN = "C:\TOOL\agent-fleet-upgrade\dist\AgentFleetSlint-0.5.0\AgentFleetSlint.exe"
$env:FLEET_RUST_CLI_BIN = "C:\TOOL\agent-fleet-upgrade\dist\AgentFleetSlint-0.5.0\fleet.exe"
npx vitest run test/renew/contract.test.ts test/renew/contract-v2.test.ts --maxWorkers=1 --testTimeout=60000
npx tsc --noEmit
```

## P5.1 — Bố cục giao diện chuẩn 2.7.45 & Lịch sử Leader kết nối (`AgentFleetSlint-0.5.1`)

Trạng thái: **đã hoàn thành và kiểm chứng** ([AgentFleetSlint-0.5.1](../releases/slint-0.5.1.md), [plan chi tiết P5.1](../superpowers/plans/2026-11-16-renew-ui-layout-and-leader-history.md), đóng gói tại `dist/AgentFleetSlint-0.5.1`).

- **Bố cục Slint 8 trang + Settings Modal (`native-slint/ui/*.slint`, `src/view_model.rs`, `src/main.rs`):**
  - Sidebar bên trái hiển thị đầy đủ 8 trang (`Dashboard`, `Agent CLI`, `Terminal`, `Jobs`, `Evaluate`, `Resources & Usage`, `Connected Tools`, `Leader Guide`) + khối `Hardware` (`CPU`/`RAM App+Agent`/`GPU`) + `SLINT · v0.5.1`; tự động chuyển sang ngăn kéo (drawer) ở `< 960px` (`375×812`).
  - Trang mở mặc định chuyển sang `dashboard`; nút `Settings` góc trên phải mở hộp thoại modal giữa màn hình (`--page settings`).
- **Lịch sử Leader kết nối bền vững (`connection-history.json`):**
  - Lưu trữ tối đa 200 phiên tại `<data_dir>/connection-history.json`, suy luận `projectName` từ `cwd` & `Plan.repo_path` (gồm cả đường dẫn worktree), gom nhóm thông minh các lệnh `fleet.exe` liên tiếp theo `(instanceId, toolId, cwd)` trong cửa sổ 30 phút.
  - Bổ sung `GET /api/connections/history`, `DELETE /api/connections/history` và bảng `Lịch sử leader kết nối` kèm bộ lọc theo công cụ trên trang `Connected Tools`.
- **Kiểm chứng (`dist/AgentFleetSlint-0.5.1`):**
  - `AgentFleetSlint.exe` (`45.394.432` B) + `agent-fleet-core.exe` (`6.646.272` B) + `fleet.exe` (`2.831.872` B), ZIP `19.348.272` B.
  - Rust Medium-IL: **335 passed, 0 failed** (`240` `agent_fleet_core` + `84` `agent-fleet-slint` + `11` `fleet`).
  - `--local-pty-smoke` PASS, `scripts/slint-smoke.mts` PASS (`CONNECTION HISTORY OK` + 39 ảnh PNG kiểm chứng trực quan), `contract.test.ts` + `contract-v2.test.ts` **7/7 PASS**, `npx tsc --noEmit` PASS.

## P6 — Di trú dữ liệu, Chính sách đóng UI Mode A/B & Nghiệm thu Gate G3 (AgentFleetSlint-0.6.0)

Trạng thái: **đã hoàn thành và kiểm chứng** ([AgentFleetSlint-0.6.0](../releases/slint-0.6.0.md), [plan chi tiết P6](../superpowers/plans/2026-11-17-renew-p6-migration-close-policy-g3.md), đóng gói tại `dist/AgentFleetSlint-0.6.0`).

- **Di trú Profile, Backup, Verify & Rollback (`native-slint/src/core/{migration.rs,mod.rs}`, `src/protocol.rs`, `src/bin/{agent_fleet_core,fleet}.rs`):**
  - `CorePaths::resolve_native_default()` (`%LOCALAPPDATA%\AgentFleetNative`), `backups_dir()`, `migration_manifest()`.
  - `ensure_profile_offline` kiểm tra 3 lớp (`core.lock` `FILE_SHARE_NONE`, `server.pid` alive, `server.json` `/api/health`) trước khi thay đổi dữ liệu.
  - `import_profile` & `backup_profile`: sao chép staging + kiểm DB + `PRAGMA wal_checkpoint(TRUNCATE)` + `VACUUM INTO`, đối chiếu đủ 7 bảng, `user_version == 2` (tương thích quay lại `2.7.45`), khớp số bản ghi `ProfileCounts`, chuyển task/run `running`/`queued`/`taken_over` sang `interrupted` (`pid = NULL`), kiểm tra worktree chỉ-đọc (`inspect_worktrees`), giữ nguyên 100% profile nguồn và loại trừ `token`/`server.pid`/`server.json`/`core.lock`.
  - Hỗ trợ `fleet profile import|backup|verify|rollback` (`--to`, `--manifest`, `--dry-run`, `--json`) và `agent-fleet-core --import-profile|--backup-profile|--verify-profile|--rollback-profile`.
- **Chính sách đóng UI Mode A/B (`native-slint/src/{backend.rs,main.rs}`, `ui/app.slint`):**
  - `CoreAttachmentMode::{Attached, Detached}`, `OwnedCoreHandle` giữ Win32 `JobGuard` (`KILL_ON_JOB_CLOSE`), `Backend::connect_or_spawn`, `Backend::shutdown_core_gracefully`, cờ CLI `--detached`, `--server-url`, `--token-file`.
  - `evaluate_close_policy` & `probe_close_state` theo đúng bảng §1.4: đóng ngay khi nhàn rỗi; modal `close-confirm-open` song ngữ VI/EN khi có job active / phiên terminal / lỗi dò trạng thái; Mode B giữ core (`instanceId`) và takeover PTY sống, cảnh báo `reconnectGraceMs` (`5 phút` / `300,000 ms`) cho terminal dashboard; huy hiệu `core-mode-label` (`ATTACHED` / `DETACHED` / `DEMO`) ở chân sidebar.
- **Tối ưu `GET /api/dashboard` & Bộ đo kiểm Gate G3 (`core/{mod,http_server}.rs`, `scripts/renew-{benchmark,soak,g3-check}.mts`, `scripts/slint-smoke.mts`):**
  - Thay spawn `where.exe` trong `where_exe` bằng `where_exe_in` duyệt `PATH`/`PATHEXT` trong tiến trình (bỏ `.cmd`/`.bat`), và đọc `service.effective_config()` 1 lần trong `dashboard_tools()`.
- **Kiểm chứng trên bản đóng gói `dist/AgentFleetSlint-0.6.0`:**
  - `AgentFleetSlint.exe` (`45,861,888` B) + `agent-fleet-core.exe` (`7,211,520` B) + `fleet.exe` (`3,510,784` B); unpacked `506` tệp (**`59,491,605` B / `56.74 MiB`** ≤ `80 MiB`), ZIP **`19,847,596` B (`18.93 MiB`)** (so với Legacy `2.7.45` unpacked `159,941,887` B / `152.53 MiB`, ZIP `86,924,739` B / `82.9 MiB`).
  - Rust Medium-IL (`slint-preview.ps1 -Action test`): **354 passed, 0 failed** (`247` `agent_fleet_core` lib + `2` `agent-fleet-core` bin + `92` `agent-fleet-slint` + `13` `fleet`).
  - Gate G3 audit ([`p6-g3-check.json`](p6-g3-check.json)): `status: "passed"` (`cargoAudit` `585` lock pkgs / 0 MCP/testing-backend; `packageAudit` `283` deps, Slint `1.18.1`; `cleanRoom` ngoài repo `coreReadyMs: 478.3`, `dbCheckOk: true`; `uiaProbe` `210` AccessKit UIA elements, `cleanCloseExitCode: 0`).
  - Endurance soak 2 phút ([`p6-soak-report.json`](p6-soak-report.json)): `status: "passed"` (`24` chu kỳ, `12` retry, `12` continue, `24` ConPTY, `4` restart `recover()`, `5/5` `db check`, RAM core `2.59..3.68 MiB`, `memoryLeakDetected: false`, `48/48` file log `[redacted]`, `0` leak).
  - Hiệu năng §7 ([`p6-benchmark.json`](p6-benchmark.json)): **6/6 mục tiêu PASS** — Mode A startup cold `224.5 ms` / warm p95 `2,202.8 ms` (window p95 `223 ms`); idle App RAM **`18.05 MiB`** (`18,923,520` B, giảm **`95.01%`** so với Legacy `2.7.45` `361.3 MiB`); idle CPU mean **`0.529%`**; workload `10,000` tasks / `52.4 MB` JSONL max route p95 **`64.83 ms`** (`/api/dashboard` `37.8 ms`, `/api/tasks` `64.83 ms`, `events?tail=250` `16.34 ms`); 30 phiên ConPTY p95 `140.7 ms`, `0` PID sót, delta `0.02 MiB`; unpacked `56.74 MiB`.
  - `--local-pty-smoke` PASS, `scripts/slint-smoke.mts` PASS (`57` PNGs gồm `768×1024`, `CONNECTION HISTORY OK`), Vitest `contract.test.ts` + `contract-v2.test.ts` + `release.test.ts` **11/11 PASS**, `npx tsc --noEmit` PASS.
  - **Còn lại (tuỳ chọn & chờ xác nhận):** chạy bền 8 giờ (`--duration-min 480`) và cutover/dọn legacy có kiểm soát chờ xác nhận của người dùng.

```powershell
$env:CARGO_TARGET_DIR = "C:\TOOL\agent-fleet-upgrade\.tmp\rust-target"
powershell -ExecutionPolicy Bypass -File scripts/slint-preview.ps1 -Action test
powershell -ExecutionPolicy Bypass -File scripts/package-slint.ps1
.\dist\AgentFleetSlint-0.6.0\AgentFleetSlint.exe --local-pty-smoke | Out-String
npx tsx scripts/slint-smoke.mts dist/AgentFleetSlint-0.6.0/AgentFleetSlint.exe
npx tsx scripts/renew-g3-check.mts --dist-dir dist/AgentFleetSlint-0.6.0 --write-doc docs/renew/p6-g3-check.json
npx tsx scripts/renew-soak.mts --duration-min 2 --core-exe dist/AgentFleetSlint-0.6.0/agent-fleet-core.exe --cli-exe dist/AgentFleetSlint-0.6.0/fleet.exe --write-doc docs/renew/p6-soak-report.json
npx tsx scripts/renew-benchmark.mts --launches 5 --idle-sec 30 --slint-exe dist/AgentFleetSlint-0.6.0/AgentFleetSlint.exe --core-exe dist/AgentFleetSlint-0.6.0/agent-fleet-core.exe --write-doc docs/renew/p6-benchmark.json
$env:FLEET_RUST_CORE_BIN = "C:\TOOL\agent-fleet-upgrade\dist\AgentFleetSlint-0.6.0\agent-fleet-core.exe"
$env:FLEET_SLINT_BIN = "C:\TOOL\agent-fleet-upgrade\dist\AgentFleetSlint-0.6.0\AgentFleetSlint.exe"
$env:FLEET_RUST_CLI_BIN = "C:\TOOL\agent-fleet-upgrade\dist\AgentFleetSlint-0.6.0\fleet.exe"
npx vitest run test/renew/contract.test.ts test/renew/contract-v2.test.ts test/release.test.ts --maxWorkers=1 --testTimeout=60000
npx tsc --noEmit
```
