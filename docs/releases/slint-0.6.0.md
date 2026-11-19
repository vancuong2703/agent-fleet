# Agent Fleet Slint 0.6.0 — Renew P6 Di trú Profile, Chính sách đóng UI Mode A/B & Nghiệm thu Gate G3 (17/11/2026)

Hoàn thành đợt **P6 — Dữ liệu, Chính sách đóng UI & Nghiệm thu Gate G3 (`AgentFleetSlint-0.6.0`)** theo [kế hoạch tổng Renew Rust + Slint](../superpowers/plans/2026-11-14-agent-fleet-renew-rust-slint.md) và [kế hoạch chi tiết P6](../superpowers/plans/2026-11-17-renew-p6-migration-close-policy-g3.md), đóng gói trọn bộ 3 thực thi thuần Rust (`AgentFleetSlint.exe`, `agent-fleet-core.exe`, `fleet.exe`) tại `dist/AgentFleetSlint-0.6.0/` và file nén `dist/AgentFleetSlint-0.6.0-win-x64.zip`.

> **Phạm vi mốc 0.6.0 (P6 / Gate G3):** Toàn bộ tiêu chí **Gate G3** và **6/6 chỉ tiêu hiệu năng §7** đã được kiểm chứng trực tiếp trên gói phân phối `dist/AgentFleetSlint-0.6.0/`: di trú/backup/verify/rollback profile an toàn (giữ nguyên profile nguồn và schema `user_version == 2`), chính sách đóng UI Mode A (`ATTACHED`) / Mode B (`DETACHED`) kèm modal xác nhận song ngữ VI/EN, tối ưu đường nóng `/api/dashboard` đạt `37.8 ms` p95 trên `10.000` tasks, chạy thử clean-room ngoài repo, kiểm tra Windows UI Automation (`AccessKit`) và soak kiểm tra rò rỉ bộ nhớ / che bí mật. Bản legacy `AgentFleet-2.7.45` vẫn được giữ nguyên song song để quay lại an toàn cho đến khi người dùng chốt lệnh cutover.

## Những điểm đã hoàn thành (Renew P6)

- **Di trú Profile, Backup nhất quán, Kiểm toàn vẹn & Rollback (`native-slint/src/core/migration.rs`, `src/core/mod.rs`, `src/protocol.rs`, `src/bin/agent_fleet_core.rs`, `src/bin/fleet.rs`):**
  - Bổ sung đường dẫn profile native mặc định `CorePaths::resolve_native_default()` (`%LOCALAPPDATA%\AgentFleetNative`, hỗ trợ biến môi trường `FLEET_NATIVE_DATA_DIR`), cùng `backups_dir()` và `migration_manifest()`.
  - Bảo vệ single-writer (`ensure_profile_offline`): từ chối thao tác offline nếu profile nguồn hoặc đích đang bị giữ `core.lock` (`CreateFileW` `FILE_SHARE_NONE`), có `server.pid` đang sống, hoặc `server.json` có cổng loopback đang phản hồi `/api/health`.
  - Backup & Import an toàn qua thư mục staging: tự động copy kèm `-wal`/`-shm`, kiểm tra `db_maintenance::check_database`, chạy `PRAGMA wal_checkpoint(TRUNCATE)` + `VACUUM INTO`, xác nhận đủ 7 bảng (`plans`, `tasks`, `runs`, `run_model_usage`, `quota_samples`, `task_reviews`, `bench_scores`), `PRAGMA user_version == 2` (tương thích mở lại trên `2.7.45`) và đối chiếu khớp số bản ghi `ProfileCounts` (`plans`, `tasks`, `runs`, `reviews`, `bench_scores`, `logs/*.jsonl`, `briefs/*.md`).
  - Tự động chuyển các task/run đang ở trạng thái `running` / `queued` / `taken_over` sang `interrupted` (đặt `pid = NULL`) khi import để bản native không tự gửi lại prompt cũ; kiểm tra worktree chỉ-đọc và ghi `WorktreeDiagnostic` vào `migration-manifest.json`; loại trừ tuyệt đối `token`, `server.pid`, `server.json`, `core.lock`, `.env*`, `*.key`, `*.pem`, `auth.json`, `credentials*`.
  - Hỗ trợ đầy đủ trên cả `fleet.exe profile` (`import <src> [--to <dst>] [--dry-run]`, `backup [--data-dir <dir>]`, `verify [<dir>]`, `rollback --manifest <file> [--dry-run]`, kèm `--json`) và `agent-fleet-core.exe` (`--import-profile`, `--backup-profile`, `--verify-profile`, `--rollback-profile`, `--dry-run`, `--json`).
- **Chính sách đóng UI Mode A (`ATTACHED`) vs Mode B (`DETACHED`) & Sở hữu Core (`native-slint/src/backend.rs`, `src/main.rs`, `native-slint/ui/app.slint`):**
  - Bổ sung `CoreAttachmentMode::{Attached, Detached}`, `OwnedCoreHandle` giữ Win32 `JobGuard` (`JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`), `Backend::connect_or_spawn`, `Backend::shutdown_core_gracefully` và `Backend::configure_cli_overrides` cùng các cờ CLI mới của `AgentFleetSlint.exe`: `--detached`, `--server-url <url>`, `--token-file <path>`.
  - Mode A (`ATTACHED`): khi UI tự khởi chạy `agent-fleet-core.exe`, giữ `JobGuard` để không bao giờ rò core mồ côi khi crash; nếu đang có task active (`running`/`queued`/`taken_over`) hoặc phiên terminal thì bật modal xác nhận rồi gọi `POST /api/shutdown` + dọn sạch cây tiến trình.
  - Mode B (`DETACHED`): kích hoạt khi truyền `--detached`, `--server-url` / `FLEET_SERVER_URL` hoặc kết nối vào server đang chạy sẵn (`probe_directory`). Đóng UI tuyệt đối không gọi `/api/shutdown`, hiển thị rõ `instanceId` của core tiếp tục chạy nền, số lượng task active / PTY takeover còn sống và cảnh báo phiên terminal dashboard hết hạn sau `reconnectGraceMs` (`5 phút` / `300,000 ms`) nếu không có client gắn lại. Khi lỗi dò trạng thái, UI luôn hỏi xác nhận (`Cancel` / `Confirm Exit`) chứ không im lặng thoát.
  - Bổ sung huy hiệu chế độ (`ATTACHED` / `DETACHED` / `DEMO`) ở chân sidebar + hộp thoại About và modal `close-confirm-open` song ngữ VI/EN trong `app.slint`.
- **Tối ưu đường nóng `GET /api/dashboard` (`native-slint/src/core/mod.rs`, `src/core/http_server.rs`):**
  - Thay thế lời gọi `where.exe` đồng bộ trong `where_exe` bằng tra cứu `PATH` + `PATHEXT` trực tiếp trong tiến trình (`where_exe_in`, vẫn bỏ qua `.cmd`/`.bat` và fallback `known_agent_paths`), đồng thời để `dashboard_tools()` gọi `service.effective_config()` một lần cho cả 5 agent — giảm p95 `/api/dashboard` trên workload 10.000 tasks xuống **`37.8 ms`**.
- **Bộ công cụ đo kiểm & nghiệm thu Gate G3 (`scripts/renew-benchmark.mts`, `scripts/renew-soak.mts`, `scripts/renew-g3-check.mts`, `scripts/slint-smoke.mts`):**
  - `renew-benchmark.mts` mở rộng đo đồng thời Legacy `2.7.45`, Native Mode A kết nối core thật, workload Rust core 10.000 tasks + 50 MiB JSONL, vòng đời 30 phiên ConPTY và tự động chấm 6/6 mục tiêu §7.
  - `renew-soak.mts` chạy soak liên tục có restart `recover()` + `fleet db check` định kỳ, đo độ dốc RAM (`PrivatePageCount`) và kiểm tra rò rỉ secret / `[redacted]` trên log & WS.
  - `renew-g3-check.mts` kiểm tra feature `Cargo.toml`/`Cargo.lock`, bản quyền `dependencies.json` + `licenses/`, chạy cô lập clean-room ngoài cây repo và dò cây Windows UI Automation (`AccessKit`).
  - `slint-smoke.mts` bổ sung viewport `768×1024` (Light/Dark) nâng ma trận ảnh PNG lên **57 ảnh** (`1440×900`, `768×1024`, `375×812` + `live-terminal`, `live-jobs`, `settings warm`).

## Đóng gói & Số đo Gate G3 (`AgentFleetSlint-0.6.0`)

### 1. Kích thước gói phân phối

| Thành phần | `AgentFleetSlint-0.6.0` | `AgentFleet-2.7.45` (Legacy) |
| --- | ---: | ---: |
| Binary UI chính (`AgentFleetSlint.exe` / `AgentFleet.exe`) | `45,861,888` B (`43.74 MiB`) | `52,001,407` B (`49.59 MiB`) |
| `agent-fleet-core.exe` | `7,211,520` B (`~6.88 MiB`) | — (kèm Node server) |
| `fleet.exe` | `3,510,784` B (`~3.35 MiB`) | — |
| Tệp phụ trợ (`dependencies.json`, `README.md`, `Demo.cmd`, `licenses/`) | `52,005` B + `9,577` B + `46` B + `licenses/` | — |
| **Tổng thư mục unpacked (`506` tệp)** | **`59,491,605` B (`56.74 MiB` ≤ `80 MiB`)** | **`159,941,887` B (`152.53 MiB`)** |
| **Gói nén `-win-x64.zip`** | **`19,847,596` B (`18.93 MiB`)** | **`86,924,739` B (`82.9 MiB`)** |

### 2. Tổng hợp 6/6 chỉ tiêu hiệu năng §7 ([`docs/renew/p6-benchmark.json`](../renew/p6-benchmark.json))

Đo ngày 17/11/2026 trên `Windows_NT 10.0.26300` (`Windows 11 Home Single Language`, `13th Gen Intel(R) Core(TM) i7-13700HX`, `24` logical CPUs, `16,886,128,640` B RAM, commit `89abbb728c2989af7e5336d89237b9f8d5f237ac`, `--launches 5 --idle-sec 30`, 0 warning):

| Chỉ tiêu §7 | Ngưỡng mục tiêu | Đo trên `AgentFleetSlint-0.6.0` | Đối chiếu `AgentFleet-2.7.45` | Kết quả |
| --- | --- | --- | --- | --- |
| **Startup Mode A** (`startupColdWarmP95`) | Cold & Warm p95 `≤ 3,000 ms` | Cold `224.5 ms`, Warm p95 `2,202.8 ms` (window p95 `223 ms`) | Cold `1,168.7 ms`, Warm p95 `1,306.9 ms` | **PASS** |
| **RAM App nhàn rỗi** (`idleAppRam`) | `≤ 200 MiB` và giảm `≥ 30%` | **`18.05 MiB`** (`18,923,520` B: UI `15.16 MB` + Core `2.43 MB` + `conhost` `1.29 MB`) | `361.3 MiB` (`378,851,328` B, `9` tiến trình) | **PASS** (giảm **`95.01%`**) |
| **CPU nhàn rỗi** (`idleCpuPct`) | Trung bình `≤ 1%` | Mean **`0.529%`**, Median `0.512%`, p95 `0.889%` | Mean `0.972%`, Median `0.877%`, p95 `1.862%` | **PASS** |
| **Workload 10.000 tasks + 50 MiB JSONL** (`workloadP95`) | p95 `≤ 100 ms` | Max p95 **`64.83 ms`** (`/api/tasks` `64.83 ms`, `/api/dashboard` `37.8 ms`, `events?tail=250` `16.34 ms`, `afterSeq` `30.33 ms`, `/api/eval` `16.1 ms`, `/api/usage-report` `16.83 ms`) | Node `/api/tasks` `170.74 ms`, `events?tail=250` `25.48 ms`, `/api/dashboard` `16.58 ms` | **PASS** |
| **Vòng đời 30 phiên ConPTY** (`sessions30LeakFree`) | Không rò PID / không tăng tuyến tính | `30/30` phiên (p95 `140.7 ms`), `0` PID sót, `0` phiên dư, RAM delta 5→30 `0.02 MiB`, slope `0.001 MiB/phiên` | — | **PASS** |
| **Kích thước portable** (`unpackedSize`) | `≤ 80 MiB` unpacked | **`56.74 MiB`** (`59,491,605` B) | `152.53 MiB` (`159,941,887` B) | **PASS** |

Ghi chú: chế độ `--demo` đo riêng `3/3` lượt chụp `1360×860` PNG (`210,428` B) có `startupAndRenderMs` median `2,112.3 ms` (p95 `2,133.2 ms`).

### 3. Kiểm chứng bảo mật, Clean-Room, UIA, Soak & Contracts

- **Rust tests (`scripts/slint-preview.ps1 -Action test`, `CARGO_TARGET_DIR=.tmp\rust-target`):** **`354 passed, 0 failed, 0 ignored`** (`agent_fleet_core` lib `247`, `agent-fleet-core` bin `2`, `agent-fleet-slint` bin `92`, `fleet` bin `13`).
- **Gate G3 Audit & Clean-Room (`scripts/renew-g3-check.mts` → [`docs/renew/p6-g3-check.json`](../renew/p6-g3-check.json)):** `status: "passed"`, `failures: []`:
  - `cargoAudit`: `585` packages trong `Cargo.lock`, bật `["std", "backend-winit", "renderer-software", "accessibility", "compat-1-2"]`, `0` MCP / `testing-backend`.
  - `packageAudit`: `506` tệp (`56.74 MiB`), `283` dependencies trong `dependencies.json` (Slint `1.18.1`, `3` tệp notice, `271` thư mục bản quyền có nội dung), `63` tệp text quét 0 secret.
  - `cleanRoom`: copy `dist/AgentFleetSlint-0.6.0` sang `%TEMP%` ngoài cây repo với `PATH` chỉ gồm Windows System32 — `agent-fleet-core.exe` sẵn sàng sau `478.3 ms`, `fleet connection --json` xác thực `true`, `AgentFleetSlint.exe --smoke` PASS, `--demo --capture` `768×1024` PNG (`70,477` B), `/api/shutdown` thoát `0`, `fleet db check` `ok: true`.
  - `uiaProbe`: cửa sổ `"Agent Fleet · 0.6.0"` (`ControlType.Window`) hiển thị **`210` phần tử UIA** qua AccessKit (`ControlType.Text: 192`, `ControlType.Button: 18`), đóng qua `WindowPattern.Close()` thoát mã `0`.
- **Endurance Soak (`scripts/renew-soak.mts --duration-min 2` → [`docs/renew/p6-soak-report.json`](../renew/p6-soak-report.json)):** `status: "passed"` (`2.07` phút thực tế), `24` chu kỳ (`12` retry, `12` continue, `24` phiên ConPTY, `4` lần restart `recover()`, `5/5` `fleet db check` pass), RAM core `2.59..3.68 MiB` (`postWarmupDeltaMiB: 0.69`, `steadyStateSlopeMiBPerHour: 9.59`, `memoryLeakDetected: false`), `maxQueueDepthSeen: 0`, `maxActiveChildCountSeen: 0`, `maxHistoryEntriesSeen: 5` (trần `200`), `48/48` file log có `[redacted]` và `leaksFound: 0`.
- **ConPTY, Matrix Smoke & Contracts:**
  - `.\dist\AgentFleetSlint-0.6.0\AgentFleetSlint.exe --local-pty-smoke`: `LOCAL CONPTY SMOKE OK: child+grandchild killed, UTF-8/ANSI/resize verified`.
  - `npx tsx scripts/slint-smoke.mts dist/AgentFleetSlint-0.6.0/AgentFleetSlint.exe`: exit `0` (`CONNECTION HISTORY OK`, `SMOKE OK: 1 jobs; selected log 54 bytes`, `TERMINAL SMOKE OK`, `FLEET CLI SMOKE OK`, `GUI CAPTURE OK: 57 PNGs rendered`, `GUI SHUTDOWN OK`, `SESSION CLEANUP OK`).
  - `npx vitest run test/renew/contract.test.ts test/renew/contract-v2.test.ts test/release.test.ts --maxWorkers=1 --testTimeout=60000`: **`3` files / `11` tests PASS** (`contract.test.ts` `4/4`, `contract-v2.test.ts` `3/3`, `release.test.ts` `4/4`, `59.80s`) và `npx tsc --noEmit` exit `0`.

## Hướng dẫn di trú, quay lại & Cutover có kiểm soát

1. **Sao lưu và di trú sang profile native (`%LOCALAPPDATA%\AgentFleetNative`):** Đóng hoàn toàn Agent Fleet cũ, sau đó chạy thử và thực thi từ thư mục `dist/AgentFleetSlint-0.6.0`:
   ```powershell
   .\dist\AgentFleetSlint-0.6.0\fleet.exe profile backup --data-dir "$env:LOCALAPPDATA\AgentFleetDesktop" --json
   .\dist\AgentFleetSlint-0.6.0\fleet.exe profile import "$env:LOCALAPPDATA\AgentFleetDesktop" --dry-run --json
   .\dist\AgentFleetSlint-0.6.0\fleet.exe profile import "$env:LOCALAPPDATA\AgentFleetDesktop" --json
   .\dist\AgentFleetSlint-0.6.0\fleet.exe profile verify "$env:LOCALAPPDATA\AgentFleetNative" --json
   ```
   Profile nguồn `%LOCALAPPDATA%\AgentFleetDesktop` không bị chỉnh sửa; job đang dở chuyển thành `interrupted` và bảng `fleet.db` giữ `user_version == 2`.
2. **Quay lại bản `2.7.45` khi cần:** Đóng `AgentFleetSlint.exe` (và `fleet server stop` nếu chạy Mode B), chạy `.\dist\AgentFleetSlint-0.6.0\fleet.exe profile rollback --manifest "$env:LOCALAPPDATA\AgentFleetNative\migration-manifest.json" --json` để khôi phục đích và xác nhận `srcReadyForLegacy: true`, rồi mở lại `AgentFleet-2.7.45`.
3. **Bước tiếp theo (tuỳ chọn & chờ xác nhận người dùng):**
   - **Soak 8 giờ tuỳ chọn:** Người dùng có thể chạy thêm kiểm thử bền 8 giờ (`npx tsx scripts/renew-soak.mts --duration-min 480 --core-exe dist/AgentFleetSlint-0.6.0/agent-fleet-core.exe --cli-exe dist/AgentFleetSlint-0.6.0/fleet.exe --write-doc docs/renew/p6-soak-8h-report.json`) khi sẵn sàng.
   - **Cutover có kiểm soát:** Việc chuyển bản phát hành mặc định và dọn bỏ mã legacy (`desktop/`, `server/`, `web/`) đang **chờ xác nhận từ người dùng** sau khi dùng thử `AgentFleetSlint-0.6.0`.
