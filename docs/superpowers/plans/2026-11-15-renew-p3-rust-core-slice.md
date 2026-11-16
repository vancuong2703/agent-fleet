# Renew P3 — Lát cắt Rust Core đầu tiên (`agent-fleet-core`)

Ngày: 15/11/2026. Thuộc kế hoạch tổng [`2026-11-14-agent-fleet-renew-rust-slint.md`](2026-11-14-agent-fleet-renew-rust-slint.md) (mục **P3 — Lát cắt Rust core đầu tiên**, nối tiếp [P0-B kiến trúc](../../renew/p0-architecture-contract.md) và P2 `AgentFleetSlint-0.2.0`).

Trạng thái: **Đã hoàn thành và kiểm chứng** trong [`AgentFleetSlint-0.3.0`](../../releases/slint-0.3.0.md) (`AgentFleetSlint.exe` + `agent-fleet-core.exe` ~1,91 MiB; `109/109` Rust test + đối chứng hai backend `contract-v1.json` PASS).

## 1. Mục tiêu lát cắt P3

Chứng minh toàn bộ xương sống backend có thể chạy hoàn toàn bằng Rust trên Windows mà vẫn **tương thích 100% dây truyền (wire/disk/CLI)** với bản Node đang phát hành:

1. **Profile / Instance / Single-writer lock (`W1`–`W7`)**:
   - Đọc `FLEET_DATA_DIR` (hoặc `%LOCALAPPDATA%\AgentFleetDesktop`), tạo `token` 32-hex CSPRNG (`BCryptGenRandom`), `fleet.config.json` defaults, `instanceId` UUIDv4 CSPRNG.
   - Giữ khoá độc quyền `core.lock` qua Win32 `CreateFileW` (`dwShareMode = 0`) + kiểm tra `server.pid` / `server.json` (từ chối khởi động nếu process writer khác — Rust core hoặc Node `server/main.ts` — còn sống trên cùng `FLEET_DATA_DIR`), ghi `server.json` atomic (`.tmp` + rename) kèm actual bound port, và chỉ xoá `server.json` / `server.pid` nếu khớp `pid` + `instanceId` của chính mình khi thoát.
2. **Store SQLite + JSONL event journal tương thích byte-cho-byte**:
   - Load động `C:\Windows\System32\winsqlite3.dll` (`LoadLibraryW`/`GetProcAddress`, FFI `extern "system"`, `SQLITE_OPEN_READWRITE | SQLITE_OPEN_CREATE | SQLITE_OPEN_FULLMUTEX`, zero C compiler / zero crate mới ngoài `Cargo.lock`).
   - `PRAGMA journal_mode = WAL; PRAGMA busy_timeout = 5000; PRAGMA user_version = 2;`
   - Khởi tạo đủ 7 bảng (`plans`, `tasks`, `runs`, `run_model_usage`, `quota_samples`, `task_reviews`, `bench_scores`) và 7 index trùng khít tên cột, kiểu, `notnull`, `dflt_value`, `pk` trong `test/fixtures/renew/contract-v1.json`.
   - Event log `<dataDir>/logs/<runId>.jsonl`: `appendEvent`, `readEvents(afterSeq, tail)` đọc ngược từng chunk 64 KiB tránh cắt UTF-8 và bỏ qua dòng rách cuối file, seed `takeSeq` từ `lastSeqInFile`.
3. **Git & Worktree Engine (`core/worktree.rs`)**:
   - Chạy `git.exe` UTF-8 (`shell: false`, `CREATE_NO_WINDOW`), khoá repo theo `git-common-dir` (cùng khóa mutex trong process + ổn định cho linked worktrees).
   - `currentBranch`, `createWorktree` + `.fleet-tmp` + `ensureExcludeEntry(commonDir, "/.fleet-tmp/")` + `depsMode` (`link` tạo junction/copy `.bin`, `copy`, `none`), `diffWorktree` dùng temporary `GIT_INDEX_FILE` + `merge-base` + `diff --cached --numstat -z` (giữ `binary: true`, tên file Unicode/khoảng trắng), `commitAll` (`stripBom`), `reconcileWorktreeOnFinish` (`.fleet/commit-message.txt`, xử lý switched/diverged branch, `wip: timeout -`), `mergeBranch` (check `dirty`/`allowDirtyUnrelated`/`wrong_branch`/`conflict` abort + trả danh sách `files`), `removeWorktree` (gỡ junction trước khi `worktree remove --force` rồi `branch -D`).
4. **Scheduler / Recovery / Runner (`fake` adapter qua `JobGuard`) (`core/service.rs`)**:
   - `recover()` chạy **trước** khi nhận job mới: đóng mọi `running` còn sót thành `interrupted` (giết PID mồ côi nếu thuộc tiến trình adapter đang chạy), rồi gọi `schedule()`.
   - Hàng đợi FIFO tôn trọng `maxParallelTotal` và per-agent `maxParallel`; mỗi attempt chạy `fake` adapter (`test/fixtures/fake-agent.mjs` hoặc `FLEET_FAKE_AGENT_SCRIPT`, mặc định hỗ trợ `renew-agent.mjs` khi truyền qua env) được gắn vào Win32 `JobGuard` (`KILL_ON_JOB_CLOSE`), đọc brief UTF-8 qua stdin, lưu `<dataDir>/briefs/<runId>.md`, parse stdout JSON/raw thành `FleetEvent` (`session`, `usage`, `message`, `command`, `file_edit`, `error` quota/agent, `raw`), tổng hợp `inputTokens`/`outputTokens`/`costUsd`/`sessionId`/`finalMessage`/`errorCategory`, chạy `checkCmd` qua `cmd.exe /d /s /c "..."`, gọi `reconcileWorktreeOnFinish`, cập nhật `tasks` (`review` / `failed` / `timeout` / `quota`) & `runs`, và đánh thức `wait()`.
   - Hỗ trợ đầy đủ state machine P3: `createPlan`, `run`, `retry`, `continue`, `stop`, `takeOver`, `markDone`, `merge` (gồm `captureFiles` → `filesSnapshot` & `--force`/`allowDirtyUnrelated`), `discard`, `wait(ids, timeoutMs, any)`.
5. **HTTP/1.1 + WebSocket Server tương thích (`core/http_server.rs` + bin `agent-fleet-core`)**:
   - `std::net::TcpListener` (`127.0.0.1`), keep-alive HTTP/1.1 + `tungstenite::accept` cho `/ws` (dùng crate có sẵn trong `Cargo.lock`, ZERO dependency mới).
   - Guardrails bảo mật: `GET /api/health` miễn kiểm tra trả `{ok:true,service:"agent-fleet",instanceId}`; mọi route khác check `Host` (`127.0.0.1:<port>`/`localhost:<port>` -> `403 {error:"forbidden"}`), check `Origin` (`403 {error:"forbidden"}`), constant-time token check (`x-fleet-token` / cookie `fleet_token=` / `?token=` cho `/ws*` -> `401 {error:"unauthorized",message:"Invalid or missing fleet token"}`), cookie-auth mutation non-JSON -> `415 {error:"unsupported_media_type"}`.
   - Routes P3: `/api/health`, `/auth`, `/ws`, `/api/plans` (`GET`/`POST`), `/api/tasks` (`GET` filter `planId`/`status`, `POST` validation trùng khớp thông báo lỗi AJV của `contract-v1.json`!), `/api/tasks/file-counts`, `/api/tasks/:id` (`GET`), `/api/tasks/:id/summary`, `/api/tasks/:id/runs`, `/api/tasks/:id/diff`, `/api/tasks/:id/{retry,continue,stop,takeover,done,discard,merge}`, `/api/runs`, `/api/runs/:id/events` (`afterSeq`, `tail`), `/api/wait`, `/api/model-usage`, `/api/tasks/:id/model-usage`, `/api/agents`, `/api/agents/:id/reasoning` (Qoder `/effort` table + unknown model message), `/api/shutdown` (202 graceful shutdown + giải phóng `JobGuard`/SQLite/`core.lock`/`server.pid`/`server.json`).
6. **Kiểm chứng chéo Dual-Backend & Đóng gói (`0.3.0`)**:
   - Tham số hoá `scripts/renew-contract.mts` + `test/renew/contract.test.ts` để chạy toàn bộ hợp đồng `contract-v1.json` (KHÔNG sửa `contract-v1.json`, KHÔNG nới assertion!) trên **cả Node backend lẫn Rust `agent-fleet-core.exe`**.
   - Thêm kiểm thử tích hợp chứng minh **single-writer `core.lock`** chặn writer thứ hai và **UI Slint (`AgentFleetSlint.exe`)** kết nối thực tế tới `agent-fleet-core.exe`.
   - Đóng gói `AgentFleetSlint-0.3.0` (`AgentFleetSlint.exe` + `agent-fleet-core.exe`) qua `scripts/package-slint.ps1` (`--locked --offline`), cập nhật docs & `graphify update .`.

## 2. Cấu trúc module & Phân công 4 Agorn

```text
native-slint/
  Cargo.toml               # + default-run="agent-fleet-slint", [lib] agent_fleet_core, [[bin]] agent-fleet-core
  src/
    lib.rs                 # export pub mod core, protocol, win_pty
    protocol.rs            # tinh chỉnh skip_serializing_if để JSON output khớp contract-v1 100%
    bin/agent_fleet_core.rs# CLI entrypoint: --data-dir, --port, --fake-agent-script, --print-ready
    core/
      mod.rs               # hợp đồng chung: CorePaths, FleetConfig, FleetError, Bus, ids (new_id, slugify), crypto_rng
      sqlite.rs            # dynamic winsqlite3.dll FFI + Connection/Statement RAII (Worker A)
      store.rs             # Store SQLite schema v2 + JSONL event log + unit tests (Worker A)
      worktree.rs          # Git runner, repo lock, create/diff/reconcile/merge/remove + unit tests (Worker B)
      lock.rs              # ProfileLock (Win32 CreateFileW exclusive + PID guard + server.json) (Worker C)
      service.rs           # TaskService, FIFO scheduler, JobGuard runner, fake adapter, reasoning (Worker C)
      http_server.rs       # HTTP/1.1 + WS /ws server + Fastify-compatible error/validation shapes (Wave 2)
```

### Quy tắc chia Wave
- **Wave 0 (Leader):** Khoá `Cargo.toml`, `lib.rs`, `main.rs`, `protocol.rs`, `core/mod.rs`, `core/lock.rs` interface & stub các module; verify `cargo check --manifest-path native-slint/Cargo.toml --locked --offline` pass.
- **Wave 1 (Song song 3 `flash` workers):**
  - **Worker A:** `core/sqlite.rs` + `core/store.rs` + unit tests kiểm schema `user_version=2`, 7 bảng, `afterSeq`/`tail`/torn line.
  - **Worker B:** `core/worktree.rs` + unit tests kiểm UTF-8/dấu cách, `createWorktree`, `diffWorktree` (text + binary), `reconcileWorktreeOnFinish`, `mergeBranch` (ok/dirty/conflict), `removeWorktree` (giữ nguyên node_modules gốc).
  - **Worker C:** `core/lock.rs` + `core/service.rs` + unit tests kiểm W1–W7 (`core.lock` từ chối writer thứ 2), `recover()`, FIFO schedule, `fake` adapter (`success`, `fail`, `hang` + timeout/stop kill sạch `JobGuard`), `retry`/`continue`/`merge` (`filesSnapshot`).
- **Wave 2 (Leader / `flash` worker):** Hoàn thiện `core/http_server.rs` + `src/bin/agent_fleet_core.rs` nối `TaskService` + `Store` + `Bus` + `ProfileLock`.
- **Wave 3 (Dual-backend contract & Slint integration):** Nối `scripts/renew-contract.mts` + `test/renew/contract.test.ts` chạy 2 backend, thêm test `AgentFleetSlint` kết nối Rust core, đóng gói `0.3.0`, cập nhật docs.

## 3. Lệnh kiểm chứng chuẩn P3

```powershell
$env:CARGO_TARGET_DIR = "C:\TOOL\agent-fleet-upgrade\.tmp\rust-target"
powershell -ExecutionPolicy Bypass -File scripts/slint-preview.ps1 -Action test
npx tsc --noEmit
npx vitest run test/renew/contract.test.ts test/renew/contract-v2.test.ts --maxWorkers=1 --testTimeout=30000
powershell -ExecutionPolicy Bypass -File scripts/package-slint.ps1
```
