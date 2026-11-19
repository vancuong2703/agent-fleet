# Renew P5 — Hoàn thiện sản phẩm (`AgentFleetSlint-0.5.0`)

> **Trạng thái:** Đã hoàn thành và kiểm chứng trong [`AgentFleetSlint-0.5.0`](../../releases/slint-0.5.0.md) (16/11/2026). Đạt 100% 7/7 phần của `contract-v2.json` trên cả Node lẫn Rust (`dbMaintenance` section 7 đã port xong sang Rust), đóng gói đủ 3 binary thuần Rust (`AgentFleetSlint.exe`, `agent-fleet-core.exe`, `fleet.exe`) và 6 trang giao diện Slint (`dashboard`, `jobs`, `terminal`, `eval`, `usage`, `settings`).

Ngày: 16/11/2026. Thuộc kế hoạch tổng [`2026-11-14-agent-fleet-renew-rust-slint.md`](2026-11-14-agent-fleet-renew-rust-slint.md) (mục **P5 — Hoàn thiện sản phẩm**), nối tiếp [P4 `AgentFleetSlint-0.4.0`](../../releases/slint-0.4.0.md).

**Goal:** Hoàn thiện toàn bộ ma trận tính năng bắt buộc của sản phẩm Agent Fleet trên nền Rust + Slint:
1. Bổ sung đầy đủ các route và mô-đun còn thiếu trong `agent-fleet-core.exe`: `POST /api/repositories/validate`, `GET /api/connections`, `GET /api/leader-guide`, `GET /api/observability`, `GET /api/stats`, `POST /api/dashboard/check` (parser đầy đủ cho Codex/Qoder/AGY/OpenCode/DSH + Qoder ConPTY picker), và bảo trì SQLite `db_maintenance` (`--repair-db`, section 7 `contract-v2.json`).
2. Xây dựng binary CLI thuần Rust `fleet.exe` (`native-slint/src/bin/fleet.rs`) tương thích JSON output, exit code, headers và instance pinning của `cli/fleet.ts`.
3. Hoàn thiện 6 trang Slint UI (`dashboard`, `jobs`, `terminal`, `eval`, `usage`, `settings` gồm Connected Tools & Leader Guide) và tự khởi chạy `agent-fleet-core.exe` (`Backend::ensure_core_running`).

---

## Bản đồ file & Chia Wave

```text
native-slint/
  Cargo.toml                        # Wave 0: version 0.5.0 + [[bin]] name = "fleet"
  src/
    protocol.rs                     # Wave 0: RepositoryValidation, ConnectedClient, LeaderGuideResponse, AgentStats, DbCheckResult, DbRepairResult, Dashboard*, Observability*
    core/
      mod.rs                        # Wave 0: pub mod dashboard_status; pub mod db_maintenance; pub mod observability;
      worktree.rs                   # Wave 0: validate_repository(input)
      db_maintenance.rs             # Wave 1A: check_database, backup_database, ensure_recent_backup, repair_database (reindex -> recreate-indexes -> rebuild)
      observability.rs              # Wave 1A: ConnectionRegistry, compute_stats, leader_guide, Observability (Win32 process/RAM/CPU/GPU sampler)
      dashboard_status.rs           # Wave 1B: parse_cli_status, enrich_dashboard_status, qoder_terminal_status (ConPTY + vt100), Codex JWT/TOML, AGY TSV, OpenCode stats/key-pool
      http_server.rs                # Wave 2A: /api/repositories/validate, /api/connections, /api/leader-guide, /api/observability, /api/stats, full /api/dashboard/check
    bin/
      agent_fleet_core.rs           # Wave 2A: --repair-db, ensure_recent_backup, Observability lifecycle
      fleet.rs                      # Wave 1C: pure-Rust fleet CLI binary
    backend.rs                      # Wave 2B: ensure_core_running, P5 API methods
    view_model.rs                   # Wave 2B: Dashboard/Eval/Usage/Settings mappers, --demo data
    main.rs                         # Wave 2B: 6-page navigation, callbacks, --page dashboard|jobs|terminal|eval|usage|settings
  ui/
    types.slint                     # Wave 0: DashboardToolRow, ModelCatalogRow, EvalModelRow, BenchScoreRow, UsageRow, ResourceProcessRow, ConnectionRow
    dashboard_panel.slint           # Wave 1D: 5 Agent CLI cards, Check button, Model Catalog, Fleet summary
    eval_panel.slint                # Wave 1D: Model Leaderboard, period selector, Bench history, Custom Model Prices CRUD
    usage_panel.slint               # Wave 1D: Token & Cost summary, By-Agent/By-Model tables, Live System/App/Agent RAM & CPU
    settings_panel.slint            # Wave 2B: + Connected Tools & Leader Guide sections with copy-to-clipboard
    app.slint                       # Wave 2B: 6-page navigation rail & mobile bar
```

---

## Các Wave triển khai (Đã hoàn tất)

### Wave 0: Khóa hợp đồng kiểu dữ liệu Rust & Slint
- [x] Nâng version `native-slint/Cargo.toml` lên `0.5.0`, khai báo `[[bin]] name = "fleet" path = "src/bin/fleet.rs"`, giữ nguyên `Cargo.lock` (0 crate ngoài mới).
- [x] Bổ sung các struct giao thức P5 vào `native-slint/src/protocol.rs` và `native-slint/ui/types.slint`.
- [x] Cài đặt `worktree::validate_repository` kiểm tra git repo, `currentBranch`, `defaultBranch`, `branches`.

### Wave 1: Core Modules, Rust CLI `fleet.exe` & Slint Panels
- [x] **Wave 1A (`db_maintenance.rs` & `observability.rs`):**
  - Port `check_database`, `backup_database`, `ensure_recent_backup`, `repair_database` (`reindex` → `recreate-indexes` → `rebuild` qua `winsqlite3.dll`).
  - Port `ConnectionRegistry`, `compute_stats`, `leader_guide` và `Observability` (lấy mẫu RAM/CPU hệ thống, App Private Bytes, Agent Private Bytes gán theo từng run qua parent chain + `GetProcessTimes`, ghi `resources.json` & `observability.json`).
- [x] **Wave 1B (`dashboard_status.rs`):**
  - Port đầy đủ `parse_cli_status` và `enrich_dashboard_status` cho 5 agent: đọc JWT plan & `config.toml` của Codex, chạy `QoderPickerWalk` qua `OwnedPty` + `vt100` để lấy bảng hệ số model Qoder, parse TSV `--print` của AGY, gộp `opencode stats` + loopback `key-pool` DeepSeek 1017, và probe `dsh`.
- [x] **Wave 1C (`bin/fleet.rs`):**
  - Hoàn thiện CLI `fleet.exe` thuần Rust hỗ trợ `plan`, `run`, `wait`, `result`, `log`, `diff`, `retry`, `continue`, `stop`, `discard`, `merge`, `list`, `doctor`, `connection`, `connect`, `review`, `reviews`, `bench`, `db check|backup|repair`, `ui`, `server`, `server stop`, `--json`, client headers (`x-fleet-client-*`) và instance pinning.
- [x] **Wave 1D (`dashboard_panel.slint`, `eval_panel.slint`, `usage_panel.slint`):**
  - Xây dựng 3 trang giao diện mới theo Calm Workspace / Giấy ấm, đáp ứng cả bố cục rộng `1440px` lẫn hẹp `< 1100px`, hỗ trợ EN/VI và Dark/Light/Warm.

### Wave 2: Tích hợp Core HTTP/CLI & Slint UI 6 trang
- [x] **Wave 2A (`http_server.rs`, `agent_fleet_core.rs`, `renew-contract-v2.mts`, `contract-v2.test.ts`):**
  - Nối toàn bộ route P5 vào `HttpServer`, hỗ trợ `--repair-db` trong `agent_fleet_core.rs`, và bật kiểm chứng Section 7 (`dbMaintenance`) cho `backend === 'rust'` trong `scripts/renew-contract-v2.mts` và `test/renew/contract-v2.test.ts`.
- [x] **Wave 2B (`app.slint`, `settings_panel.slint`, `backend.rs`, `view_model.rs`, `main.rs`):**
  - Nối đủ 6 trang vào `AppWindow`, thêm `Backend::ensure_core_running` tự khởi chạy `agent-fleet-core.exe` khi chưa có server sống, bổ sung phần Connected Tools & Leader Guide vào Settings, và sửa dứt điểm race condition test đóng tab trong `terminal.rs`.

### Wave 3: Đóng gói `AgentFleetSlint-0.5.0` & Kiểm chứng toàn diện
- [x] Cập nhật `scripts/package-slint.ps1` đóng gói cả 3 binary (`AgentFleetSlint.exe`, `agent-fleet-core.exe`, `fleet.exe`) vào `dist/AgentFleetSlint-0.5.0` và `dist/AgentFleetSlint-0.5.0-win-x64.zip`.
- [x] Cập nhật `scripts/slint-smoke.mts` chụp kiểm chứng PNG cho cả `dashboard`, `eval`, `usage`, `jobs`, `settings`, `terminal` và chạy smoke `fleet.exe` (`connection --json`, `plan list --json`, `list --json`).
- [x] Chạy toàn bộ 326 unit/integration test Rust (`238` `agent_fleet_core` + `77` `agent-fleet-slint` + `11` `fleet`), `contract.test.ts` (4/4), `contract-v2.test.ts` (3/3, đủ 7/7 sections trên cả Node và Rust) và `npx tsc --noEmit`.
