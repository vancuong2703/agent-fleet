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
