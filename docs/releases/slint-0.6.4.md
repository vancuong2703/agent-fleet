# Agent Fleet Slint 0.6.4 — Tái cấu trúc Cargo Workspace 4 Crate, Slint `export global` & Vertical Slices theo từng trang (18/11/2026)

Bản phát hành **`AgentFleetSlint-0.6.4`** tái cấu trúc toàn bộ mã nguồn `native-slint/` và các script phát triển/kiểm chứng để rút ngắn mạnh chu kỳ sửa UI, sửa Rust và chạy test, đồng thời đóng gói lại tại `dist/AgentFleetSlint-0.6.4/` và `dist/AgentFleetSlint-0.6.4-win-x64.zip`.

## 1. Các thay đổi kiến trúc chính

- **Tách Cargo Workspace 4 crate cô lập (`native-slint/Cargo.toml`):**
  - `crates/agent-fleet-core` (`agent_fleet_core` lib + `agent-fleet-core.exe`): Toàn bộ lõi HTTP/WS, SQLite, JSONL store, migration, worktree, observability, 5 adapter CLI, `win_pty` và `dsh_bridge` (thuần Rust, 0 phụ thuộc `slint`). Hợp nhất `dsh_bridge` vào `agent_fleet_core`, loại bỏ 2 bản biên dịch trùng via `#[path]`, bổ sung `find_repo_root_from`, và đồng nhất chữ ký `GetProcAddress` giữa `core/sqlite.rs` và `core/observability.rs`.
  - `crates/fleet-cli` (`fleet.exe`): Tách file đơn `src/bin/fleet.rs` (`4,978` dòng) thành 7 module gọn (`main.rs`, `client.rs`, `format.rs`, `jobs.rs`, `review.rs`, `ops.rs`, `tests.rs`), 0 phụ thuộc `slint`.
  - `crates/fleet-slint-ui` (`fleet_slint_ui`): Cô lập `slint_build::compile("../../ui/app.slint")` và `slint::include_modules!()` (`out/app.rs` `326,289` dòng) vào crate riêng để mọi chỉnh sửa mã Rust UI (`src/pages/*`, `app_state.rs`, `backend.rs`, `bus.rs`, `terminal.rs`) không biên dịch lại mã Slint sinh sẵn.
  - Root package `agent-fleet-slint` (`AgentFleetSlint.exe`): Giữ nguyên ràng buộc Slint production (`default-features = false`, `renderer-software`, `accessibility`, `0` MCP/testing-backend) và bổ sung `[profile.dev.build-override] opt-level = 2` cùng `[profile.dev.package."*"] opt-level = 1`.
- **Chuyển Slint UI sang mô hình `export global` theo từng trang (`native-slint/ui/state/` & `ui/sidebar.slint`):**
  - Tạo 10 global state độc lập (`ShellState`, `DashboardState`, `AgentsState`, `JobsState`, `JobDetailState`, `TerminalUiState`, `EvalState`, `UsageState`, `DiagnosticsState`, `SettingsState`) trong `native-slint/ui/state/*.slint` và re-export qua `native-slint/ui/app.slint`.
  - Tách `NavVectorIcon` và `SidebarRail` ra `native-slint/ui/sidebar.slint` (`469` dòng).
  - Loại bỏ toàn bộ ~258 properties + ~87 callbacks khoan qua đỉnh `App` (`ui/app.slint` giảm từ `1,906` xuống `770` dòng), giúp 10 panel (`dashboard_panel.slint`, `agents_panel.slint`, `jobs_panel.slint`, `job_detail.slint`, `terminal_panel.slint`, `eval_panel.slint`, `usage_panel.slint`, `connections_panel.slint`, `guide_panel.slint`, `settings_panel.slint`) bind trực tiếp vào state global của mình.
- **Tách `main.rs` (`5,980` dòng) & `view_model.rs` (`5,903` dòng) thành Rust Vertical Slices:**
  - `src/main.rs` còn `436` dòng entrypoint; `src/view_model.rs` được thay thế hoàn toàn bởi `src/app_state.rs`, `src/cli_args.rs`, `src/clipboard.rs`, `src/close_policy.rs`, `src/demo.rs`, `src/pages/common.rs` và 9 module trang chuyên biệt trong `src/pages/` (`dashboard.rs`, `agents.rs`, `jobs.rs`, `job_detail.rs`, `terminal.rs`, `eval.rs`, `usage.rs`, `connections.rs`, `settings.rs`).
- **Tối ưu script phát triển & giữ tương thích Gate G3 (`scripts/`):**
  - `scripts/slint-preview.ps1`: Gỡ trần `--jobs 4` (tận dụng toàn bộ luồng CPU), thêm `-Jobs`, `-Package`, `-Bin`, `-Workspace`, và `-UseLld` (opt-in `rust-lld.exe`).
  - `scripts/package-slint.ps1`: Hỗ trợ workspace 4 crate và thêm `-Fast` cho vòng lặp phát triển cục bộ.
  - `scripts/slint-smoke.mts`: Thêm `--pages <csv>`, `--variants <csv>`, `--skip-live`, `--skip-core`, `--skip-cli`, `--skip-warm` để kiểm tra nhanh 1 trang (mặc định vẫn chạy đủ ma trận 57 PNG + live + core + CLI).
  - `scripts/renew-g3-check.mts`: Kiểm tra đủ feature Slint production và license trên cấu trúc 4 workspace crates.

## 2. Số đo tốc độ biên dịch tăng lượng & Đóng gói (`0.6.4`)

- **Đo biên dịch tăng lượng (làm mới `LastWriteTime` từng lớp mã nguồn):**
  - Sửa logic UI Rust (`src/pages/dashboard.rs`) → `cargo build -p agent-fleet-slint`: **`6.43 s`** (`fleet-slint-ui` & `agent-fleet-core` không biên dịch lại).
  - Sửa lõi Rust (`crates/agent-fleet-core/src/core/process.rs`) → `cargo test -p agent-fleet-core`: **`15.77 s` warm** (`3.30 s` compile + `10.16 s` chạy `223` tests; 0 chạm Slint).
  - Sửa CLI Rust (`crates/fleet-cli/src/format.rs`) → `cargo test -p fleet-cli`: **`4.16 s`** (`1.45 s` compile + `2.17 s` chạy `13` tests).
  - Smoke nhanh 1 trang (`--pages dashboard --variants 1440x900-light --skip-live --skip-core --skip-cli --skip-warm`): **`3.61 s`** (so với `39.00 s` đủ 57 PNGs).

| Thành phần đóng gói (`dist/AgentFleetSlint-0.6.4`) | Kích thước (bytes) |
| --- | ---: |
| `dist/AgentFleetSlint-0.6.4/AgentFleetSlint.exe` | `46,167,552` |
| `dist/AgentFleetSlint-0.6.4/agent-fleet-core.exe` | `7,393,792` |
| `dist/AgentFleetSlint-0.6.4/fleet.exe` | `3,525,120` |
| `dist/AgentFleetSlint-0.6.4-win-x64.zip` | `20,085,593` |

## 3. Kiểm chứng tự động trên `0.6.4`

- **Rust workspace tests (`scripts/slint-preview.ps1 -Action test`, `CARGO_TARGET_DIR=.tmp\rust-target`):** **`325 passed, 0 failed, 0 ignored`** (`agent-fleet-core` lib `221` + bin `2`, `agent-fleet-slint` bin `89`, `fleet-cli` bin `13`, `fleet-slint-ui` `0` — loại bỏ `62` lượt chạy trùng `dsh_bridge` trước đây, giữ đủ 100% test duy nhất).
- **Gate G3 Audit (`npx tsx scripts/renew-g3-check.mts --dist-dir dist/AgentFleetSlint-0.6.4`):** **PASSED** (`cargoAudit: passed`, `packageAudit: passed` `57.25 MiB` unpacked / `286` deps, `cleanRoom: passed`, `uiaProbe: passed` `207` UIA controls).
- **Smoke & 57 ảnh PNG trên bản đóng gói (`dist/AgentFleetSlint-0.6.4/AgentFleetSlint.exe`):**
  - `--local-pty-smoke`: `LOCAL CONPTY SMOKE OK: child+grandchild killed, UTF-8/ANSI/resize verified`.
  - `npx tsx scripts/slint-smoke.mts dist/AgentFleetSlint-0.6.4/AgentFleetSlint.exe`: PASS (`CONNECTION HISTORY OK`, `SMOKE OK: 1 jobs; selected log 54 bytes`, `TERMINAL SMOKE OK`, `FLEET CLI SMOKE OK`, `GUI CAPTURE OK: 57 PNGs rendered`, `GUI SHUTDOWN OK`, `SESSION CLEANUP OK`).
- **Contracts, TypeScript & Release:** `npx vitest run test/renew/contract.test.ts test/renew/contract-v2.test.ts` (**`7/7` passed** trên binary `0.6.4`), `npx tsc --noEmit` (exit `0`), `npx vitest run test/release.test.ts` (**`4/4` passed**).
