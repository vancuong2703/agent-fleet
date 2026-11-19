# Renew P6 — Di trú dữ liệu, Chính sách đóng UI Mode A/B & Nghiệm thu Gate G3 (`AgentFleetSlint-0.6.0`)

> **Trạng thái:** Đã hoàn thành và kiểm chứng trong [`AgentFleetSlint-0.6.0`](../../releases/slint-0.6.0.md) (17/11/2026). Hoàn tất module di trú/backup/verify/rollback profile (`migration.rs`, `fleet profile ...`, `agent-fleet-core --import-profile|--backup-profile|--verify-profile|--rollback-profile`), chính sách đóng UI Mode A (`ATTACHED`) vs Mode B (`DETACHED`) cùng hộp thoại xác nhận `close-confirm-open`, tối ưu `GET /api/dashboard` (`where_exe_in` + đọc `effective_config()` 1 lần), và đạt toàn bộ **Gate G3 + 6/6 mục tiêu hiệu năng §7** (`p6-g3-check.json`, `p6-soak-report.json`, `p6-benchmark.json`, `354/354` Rust tests, `57` PNG smoke, `11/11` Vitest contracts/release). Tuỳ chọn chạy soak 8 giờ (`--duration-min 480`) và cutover/dọn legacy có kiểm soát chờ xác nhận của người dùng.

Ngày: 17/11/2026. Thuộc kế hoạch tổng [`2026-11-14-agent-fleet-renew-rust-slint.md`](2026-11-14-agent-fleet-renew-rust-slint.md) (mục **P6 — Dữ liệu và phát hành thay thế**, **Gate G3 — Có thể dùng làm bản chính**, **§7 Đo hiệu năng**, **§8 Dữ liệu, chuyển bản và quay lại**), nối tiếp [P0-B kiến trúc](../../renew/p0-architecture-contract.md) và [P5.1 `AgentFleetSlint-0.5.1`](../../releases/slint-0.5.1.md).

**Goal:** Đưa bản thuần Rust + Slint (`AgentFleetSlint.exe`, `agent-fleet-core.exe`, `fleet.exe`) đạt đủ điều kiện **Gate G3** để có thể dùng làm bản chính:
1. **Di trú dữ liệu, Backup, Kiểm toàn vẹn & Rollback an toàn (§8, W1/W5/W7):** Chuyển dữ liệu từ profile cũ (`%LOCALAPPDATA%\AgentFleetDesktop`) sang profile native (`%LOCALAPPDATA%\AgentFleetNative` qua `CorePaths::resolve_native_default()`) mà không làm hỏng profile nguồn, không bỏ sót WAL, loại trừ tuyệt đối token/lockfile, chuyển job dở sang `interrupted`, giữ `user_version == 2` cho tương thích quay lại `2.7.45`, và cho phép rollback từ snapshot.
2. **Chính sách đóng UI Mode A / Mode B & Sở hữu tiến trình Core (§1.3 W4/W5, §1.4, J1–J3):** Phân định rõ Mode A (`Attached` — UI khởi chạy và gắn Win32 `JobGuard` `KILL_ON_JOB_CLOSE` cho `agent-fleet-core.exe`) và Mode B (`Detached` — UI kết nối tới core nền qua `--detached`, `--server-url`, `--token-file`, `FLEET_SERVER_URL` hoặc server đang sống, không bao giờ gọi `/api/shutdown` khi thoát), kèm bảng quyết định và hộp thoại xác nhận song ngữ VI/EN.
3. **Bộ công cụ nghiệm thu Gate G3 & Tối ưu đường nóng HTTP (§6 G3, §7, §9):** Bổ sung `scripts/renew-soak.mts`, `scripts/renew-g3-check.mts`, mở rộng `scripts/renew-benchmark.mts` và `scripts/slint-smoke.mts` (`768×1024`), xử lý nút thắt `GET /api/dashboard` trên workload 10.000 tasks để đạt 6/6 chỉ tiêu §7 trên gói `dist/AgentFleetSlint-0.6.0/`.

---

## Bản đồ file & Thành phần P6

```text
native-slint/
  Cargo.toml                           # Nâng version 0.6.0 (slint 1.18.1: renderer-software + accessibility, 0 MCP/testing-backend)
  src/
    protocol.rs                        # ProfileCounts, WorktreeDiagnostic, ProfileMigrationManifest, ProfileImportResult, ProfileVerifyResult, ProfileBackupResult, ProfileRollbackResult
    core/
      mod.rs                           # pub mod migration; CorePaths::{native_default_dir,resolve_native_default,backups_dir,migration_manifest}; where_exe_in thuần Rust không spawn where.exe
      migration.rs                     # NEW: ensure_profile_offline, import_profile, backup_profile, verify_profile, rollback_profile
      http_server.rs                   # dashboard_tools đọc service.effective_config() 1 lần + dashboard_tool_with_config
    bin/
      agent_fleet_core.rs              # --import-profile <src>, --backup-profile, --verify-profile, --rollback-profile <manifest>, --dry-run, --json
      fleet.rs                         # fleet profile import|backup|verify|rollback (offline)
    backend.rs                         # CoreAttachmentMode, OwnedCoreHandle (JobGuard), configure_cli_overrides, connect_or_spawn, shutdown_core_gracefully, terminate_owned_core
    main.rs                            # --detached, --server-url, --token-file, evaluate_close_policy, probe_close_state, on_close_requested, close-confirm-cancel/proceed
  ui/
    app.slint                          # core-mode-label ("ATTACHED"/"DETACHED"/"DEMO"), close-confirm-open modal song ngữ VI/EN
scripts/
  renew-benchmark.mts                  # Mở rộng đo Mode A connected, Rust core 10k/50MiB workload, 30-session ConPTY leak check, đánh giá 6/6 target §7
  renew-soak.mts                       # NEW: soak liên tục (--duration-min, --restart-every), đo PrivatePageCount slope, audit redaction [redacted], db check
  renew-g3-check.mts                   # NEW: cargoAudit, packageAudit, cleanRoom ngoài repo, uiaProbe (System.Windows.Automation / AccessKit)
  slint-smoke.mts                      # Bổ sung 768x1024 Light/Dark vào ma trận (57 PNGs) + live agent-fleet-core connection history
docs/renew/
  p6-g3-check.json                     # Kết quả audit Gate G3 trên dist/AgentFleetSlint-0.6.0
  p6-soak-report.json                  # Kết quả soak 2 phút trên dist/AgentFleetSlint-0.6.0
  p6-benchmark.json                    # Kết quả đo §7 đối chứng Legacy 2.7.45 vs AgentFleetSlint-0.6.0
```

---

## Kiến trúc đã triển khai & Hợp đồng đã kiểm chứng

### 1. Di trú Profile, Backup, Verify & Rollback (`core/migration.rs`, `bin/agent_fleet_core.rs`, `bin/fleet.rs`)

- **Từ chối khi profile đang hoạt động (`ensure_profile_offline`):** Trước mọi thao tác ghi (`import_profile`, `backup_profile`, `rollback_profile`), kiểm tra cả profile nguồn và đích theo 3 lớp:
  1. `core.lock` qua Win32 `CreateFileW` với `FILE_SHARE_NONE` (`is_lock_file_held`).
  2. `server.pid` còn sống và là tiến trình `node.exe` / `agent-fleet-core` / `agent-fleet-slint` (`is_fleet_or_node_pid`).
  3. `server.json` có cổng loopback đang trả `GET /api/health` (`probe_local_health`) hoặc `pid` đang sống.
- **Backup nhất quán & Flushing WAL:** `backup_profile` và bước pre-import của `import_profile` copy tạm (`fleet.db`, `-wal`, `-shm`), kiểm tra `db_maintenance::check_database`, thực thi `PRAGMA wal_checkpoint(TRUNCATE)` rồi xuất ảnh đơn nguyên vẹn bằng `VACUUM INTO` (bảo toàn `PRAGMA user_version`), kèm `configs/`, `logs/*.jsonl`, `briefs/*.md` và `backup-meta.json`.
- **Staging Import & Kiểm toàn vẹn (`import_profile`):**
  - Toàn bộ thao tác chuẩn bị nằm trong thư mục staging tạm (`.import-staging-*`) trên đích (hoặc `temp_dir()` khi `--dry-run`); nếu nguồn hỏng trước khi công bố thì đích cũ giữ nguyên, lỗi trong lúc công bố tự động phục hồi từ bản backup `pre-import`.
  - Xác nhận đủ 7 bảng bắt buộc (`plans`, `tasks`, `runs`, `run_model_usage`, `quota_samples`, `task_reviews`, `bench_scores`), `PRAGMA integrity_check` pass, `PRAGMA user_version == 2` và khớp số đếm `ProfileCounts` (`plans`, `tasks`, `runs`, `run_model_usage`, `quota_samples`, `reviews`, `bench_scores`, `log_files`, `brief_files`) giữa `counts_src` và `counts_dst`.
  - Chuyển mọi `tasks` và `runs` mang trạng thái `running` / `queued` / `taken_over` sang `interrupted` (đặt `pid = NULL` trên `runs`, gán `finishedAt`/`endedAt` bằng `COALESCE(..., now)`) để bản native tuyệt đối không tự gửi lại prompt cũ.
  - Kiểm tra worktree chỉ-đọc (`inspect_worktrees` qua `git --no-optional-locks`) ghi chẩn đoán `WorktreeDiagnostic` vào `migration-manifest.json` mà không di chuyển/xoá worktree hay repo gốc.
  - Chỉ merge/copy 5 file cấu hình an toàn (`desktop-settings.json`, `fleet.config.json`, `model-prices.json`, `model-catalog.json`, `connection-history.json`, luôn strip key `token`); loại trừ hoàn toàn `token`, `server.pid`, `server.json`, `core.lock`, `startup-error.json`, `desktop.log`, `server.log`, `.env*`, `*.key`, `*.pem`, `auth.json`, `credentials*`.
- **Kiểm tra & Quay lại (`verify_profile`, `rollback_profile`):**
  - `verify_profile` kiểm tra trên bản copy staging tạm để không làm đổi `-wal`/`-shm`/`mtime` của profile được kiểm, xác nhận `downgrade_compatible` (`user_version == 2` + đủ 7 bảng cho `2.7.45`), kiểm JSON configs, từng dòng JSONL trong `logs/*.jsonl` (cho phép cảnh báo dòng cuối bị cắt dở nhưng báo lỗi JSON hỏng giữa file), `briefs/*.md` và trạng thái worktree.
  - `rollback_profile` khôi phục `dst` về snapshot `pre-import` (hoặc dọn sạch file vừa import nếu `dst_existed_before == false`) và kiểm tra profile nguồn `src` vẫn giữ nguyên vẹn (`src_integrity_ok`, `src_user_version == 2`, `src_ready_for_legacy`) để mở lại bằng `2.7.45`.
- **Giao diện dòng lệnh:**
  - `fleet.exe profile`: `import <src> [--to <dst>] [--dry-run]`, `backup [--data-dir <dir>]`, `verify [<dir>]`, `rollback --manifest <file> [--dry-run]` (hỗ trợ `--json`).
  - `agent-fleet-core.exe`: `--import-profile <src-dir>`, `--backup-profile`, `--verify-profile`, `--rollback-profile <manifest-path>`, `--dry-run`, `--json` (kết hợp `--data-dir <dst>`).

### 2. Chính sách đóng UI Mode A/B & Sở hữu Core (`backend.rs`, `main.rs`, `ui/app.slint`)

- **`CoreAttachmentMode` & `OwnedCoreHandle` (`backend.rs`):**
  - `Backend::connect_or_spawn(directory, explicit_detached)` trả về `(Backend, CoreAttachmentMode, Option<OwnedCoreHandle>)`.
  - Nếu có `--server-url` / `FLEET_SERVER_URL` (`validate_loopback_origin` chỉ cho phép `http://127.0.0.1`), `--detached`, hoặc `probe_directory` phát hiện core đã chạy trước đó, UI bắt buộc dùng **`CoreAttachmentMode::Detached` (Mode B)** và không giữ `JobGuard` hay gọi `/api/shutdown` khi thoát.
  - Nếu UI tự khởi chạy `agent-fleet-core.exe` (mặc định khi chưa có server và không truyền `--detached`), UI gắn **`CoreAttachmentMode::Attached` (Mode A)** kèm `OwnedCoreHandle` giữ Win32 `JobGuard` (`JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`), đảm bảo nếu UI crash hoặc thoát đột ngột thì cây `agent-fleet-core.exe` vẫn bị thu dọn sạch (`Drop` / `terminate_tree`).
  - `Backend::shutdown_core_gracefully(&self, owned, timeout)`: strict no-op nếu `owned` là `None` (Mode B); gọi `POST /api/shutdown` và chờ thoát, fallback `terminate_tree()` nếu treo (Mode A).
- **Bảng quyết định đóng UI (`evaluate_close_policy`, `probe_close_state` trong `main.rs`):**
  - Đếm `active_tasks` (`running` | `queued` | `taken_over`), `terminal_session_count` (max giữa `/api/dashboard` `terminalSessions` và tab local) và `takeover_pty_count`.
  - **Nhàn rỗi (`active_tasks == 0 && terminal_session_count == 0`):** Đóng ngay (`CloseDecision::CloseImmediately`) — Mode A tắt core sở hữu; Mode B tách kết nối và giữ core chạy nền.
  - **Đang bận ở Mode A:** Mở modal `close-confirm-open` cảnh báo đóng sẽ dừng agent đang chạy, đóng phiên terminal và đánh dấu lượt chạy dở là `interrupted`.
  - **Đang bận ở Mode B:** Mở modal cảnh báo nêu rõ `instanceId` của core vẫn tiếp tục chạy với số task active và `takeover_pty_count` PTY takeover vẫn sống, đồng thời cảnh báo các phiên terminal dashboard sẽ hết hạn sau `reconnectGraceMs` (`300.000 ms` / `5 phút`) nếu không gắn lại.
  - **Lỗi dò trạng thái (`Err`):** Không bao giờ im lặng đóng; bắt buộc mở modal tone `error` cho phép `Hủy` hoặc `Xác nhận thoát`.
  - **Tách terminal khi thoát ở Mode B:** Trong `main.rs`, khi thoát ở Mode B thì bỏ qua `terminal_mgr.shutdown_all()` (không gửi `DELETE /api/terminal-sessions/:id`), chỉ đóng socket cục bộ để core bắt đầu đếm `reconnectGraceMs` sạch. Cờ `--demo`, `--capture`, `--smoke` bỏ qua hộp thoại xác nhận để tự động hoá không bị treo.
- **Hiển thị trên UI (`ui/app.slint`):** Huy hiệu `core-mode-label` (`ATTACHED` / `DETACHED` / `DEMO`) ở chân sidebar + hộp thoại About, và overlay `close-confirm-open` hỗ trợ phím `Esc` và click scrim để huỷ.

### 3. Tối ưu đường nóng `GET /api/dashboard` (`core/mod.rs`, `core/http_server.rs`)

- **Nguyên nhân phát hiện trong Gate G3:** Trên bộ fixture 10.000 tasks khi `fleet.config.json` không ghim sẵn đường dẫn `agents.<id>.bin`, mỗi request `GET /api/dashboard` gọi `dashboard_tools()` → lặp 5 lần `service.effective_config()` → `config_with_defaults()` → `detect_bin()` → spawn tiến trình `where.exe` đồng bộ tới 25 lần, đẩy `dashboardP95Ms` lên `2,113.58 ms` (vượt trần `100 ms`).
- **Cách xử lý đã áp dụng:**
  - `native-slint/src/core/mod.rs`: Thay `Command::new("where.exe")` bằng hàm thuần Rust `where_exe_in` duyệt `std::env::split_paths` trên `PATH` và `PATHEXT` (mặc định `.com;.exe`), vẫn bỏ qua `.cmd`/`.bat` (`is_batch_script`) và fallback về `known_agent_paths(agent)`.
  - `native-slint/src/core/http_server.rs`: `dashboard_tools(service)` chỉ gọi `service.effective_config()` một lần rồi truyền `&config` vào `dashboard_tool_with_config`, giữ nguyên JSON trả về.
  - **Kết quả sau sửa:** `GET /api/dashboard` p95 giảm xuống **`37.8 ms`** trên 10.000 tasks / 50 MiB JSONL (`p6-benchmark.json`), kéo `workloadP95.maxRouteP95Ms` xuống **`64.83 ms`** (≤ `100 ms`).

---

## Kiểm chứng Gate G3 trên gói `dist/AgentFleetSlint-0.6.0/`

- **Đóng gói (`scripts/package-slint.ps1`):** `dist/AgentFleetSlint-0.6.0` gồm `506` tệp, tổng **`59,491,605` bytes (`56.74 MiB`)** — `AgentFleetSlint.exe` (`45,861,888` B), `agent-fleet-core.exe` (`7,211,520` B), `fleet.exe` (`3,510,784` B); bản nén `dist/AgentFleetSlint-0.6.0-win-x64.zip` **`19,847,596` bytes (`18.93 MiB`)**.
- **Unit & Integration Tests (`scripts/slint-preview.ps1 -Action test`, `CARGO_TARGET_DIR=.tmp\rust-target`):** **`354 passed, 0 failed`** (`agent_fleet_core` lib `247`, `agent-fleet-core` bin `2`, `agent-fleet-slint` bin `92`, `fleet` bin `13`), gồm test `migration.rs`, CLI `fleet profile`, `backend.rs` Mode A/B + `JobGuard`, `main.rs` ma trận `evaluate_close_policy` và `where_exe_in`.
- **Gate G3 Check (`scripts/renew-g3-check.mts` → [`p6-g3-check.json`](../../renew/p6-g3-check.json)):** `status: "passed"` — `cargoAudit` (`585` lock packages, 0 MCP/testing-backend, đủ `renderer-software` + `accessibility`), `packageAudit` (`56.74 MiB`, `283` deps, Slint `1.18.1`, `3` Slint notice files, `271` non-empty license dirs), `cleanRoom` ngoài repo (`coreReadyMs: 478.3`, `fleet connection` auth OK, `--smoke` OK, `--demo --capture` `768×1024` `70,477` B, `fleet db check` OK), `uiaProbe` (`"Agent Fleet · 0.6.0"`, `210` UIA elements via AccessKit, `cleanCloseExitCode: 0`).
- **Endurance Soak (`scripts/renew-soak.mts --duration-min 2` → [`p6-soak-report.json`](../../renew/p6-soak-report.json)):** `status: "passed"` — `24` chu kỳ (`12` retry, `12` continue, `24` ConPTY terminal, `4` restart `recover()`, `5/5` `db check`), RAM core `2.59..3.68 MiB` (`postWarmupDeltaMiB: 0.69`, `steadyStateSlopeMiBPerHour: 9.59`, `memoryLeakDetected: false`), `48/48` file log có `[redacted]`, `0` rò rỉ token/secret.
- **Hiệu năng §7 (`scripts/renew-benchmark.mts --launches 5 --idle-sec 30` → [`p6-benchmark.json`](../../renew/p6-benchmark.json)):** **6/6 mục tiêu PASS** (`startupColdWarmP95`: cold `224.5 ms`, warm p95 `2,202.8 ms`, window p95 `223 ms`; `idleAppRam`: `18.05 MiB` / `18,923,520` B vs Legacy `2.7.45` `361.3 MiB` giảm **`95.01%`**; `idleCpuPct`: mean `0.529%`; `workloadP95`: max route p95 `64.83 ms` trên `10,000` tasks / `52,420,658` B JSONL; `sessions30LeakFree`: `30/30` phiên p95 `140.7 ms`, `0` PID sót, RAM delta `0.02 MiB`; `unpackedSize`: `56.74 MiB`).
- **Smoke, Contracts & TypeScript:** `--local-pty-smoke` PASS, `scripts/slint-smoke.mts` PASS (`57` PNGs `1440×900` / `768×1024` / `375×812`, `CONNECTION HISTORY OK`), `vitest` (`contract.test.ts` `4/4`, `contract-v2.test.ts` `3/3`, `release.test.ts` `4/4` = `11/11` PASS) và `npx tsc --noEmit` exit `0`.

## Hạng mục tuỳ chọn & Bước Cutover chờ xác nhận người dùng

- **Chạy bền 8 giờ đầy đủ (tuỳ chọn):** Đã chuẩn bị sẵn cờ `--duration-min 480` trong `scripts/renew-soak.mts` để chạy soak 8 giờ liên tục nếu người dùng muốn bổ sung bằng chứng dài hạn trước khi cắt chuyển mặc định.
- **Cutover & dọn mã legacy (chờ xác nhận người dùng):** Bản `AgentFleet-2.7.45` (`desktop/`, `server/`, `web/`) được giữ nguyên vẹn làm phương án quay lại tức thời (`user_version == 2`, profile nguồn không bị sửa bởi `fleet profile import`). Chỉ tiến hành chuyển gói mặc định và dọn legacy khi có lệnh xác nhận cutover từ người dùng.
