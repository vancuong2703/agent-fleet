# Agent Fleet Slint 0.5.0 — Renew P5 Hoàn thiện sản phẩm: 6 trang UI Slint, CLI `fleet.exe` & 7/7 Contract v2 (16/11/2026)

Hoàn thành đợt **P5 — Hoàn thiện sản phẩm (`AgentFleetSlint-0.5.0`)** theo [kế hoạch tổng Renew Rust + Slint](../superpowers/plans/2026-11-14-agent-fleet-renew-rust-slint.md) và [kế hoạch chi tiết P5](../superpowers/plans/2026-11-16-renew-p5-product-completion.md), đóng gói trọn bộ 3 thực thi thuần Rust (`AgentFleetSlint.exe`, `agent-fleet-core.exe`, `fleet.exe`) tại `dist/AgentFleetSlint-0.5.0/`.

> **Phạm vi mốc 0.5.0 (P5):** Toàn bộ ma trận tính năng bắt buộc của Agent Fleet đã chạy thuần Rust + Slint: giao diện 6 trang (`dashboard`, `jobs`, `terminal`, `eval`, `usage`, `settings`), tự khởi chạy `agent-fleet-core.exe`, CLI `fleet.exe` thuần Rust, bảo trì/sửa chữa cơ sở dữ liệu SQLite (`db_maintenance` / `--repair-db`), giám sát tài nguyên RAM/CPU/GPU theo tiến trình (`Observability`), và vượt qua 100% đối chứng hai backend trên cả [`contract-v1.json`](../../test/fixtures/renew/contract-v1.json) lẫn toàn bộ **7/7 phần** của [`contract-v2.json`](../../test/fixtures/renew/contract-v2.json).

## Những điểm đã hoàn thành (Renew P5)

- **Hoàn thiện 6 trang giao diện Slint (`native-slint/ui/*`, `src/view_model.rs`, `src/main.rs`, `src/backend.rs`):**
  - **Tổng quan (`dashboard_panel.slint`):** Hiển thị 5 thẻ công cụ Agent CLI (`codex`, `qodercli`, `agy`, `opencode`, `dsh`) với trạng thái cài đặt, đăng nhập, model mặc định, hạn mức quota còn lại, nút kiểm tra tức thời (`POST /api/dashboard/check`), bảng danh mục model tập trung (`ModelCatalogRow`) và thanh tóm tắt đội agent.
  - **Đánh giá & Bảng giá (`eval_panel.slint`):** Bảng xếp hạng model (`EvalModelRow`: điểm TB `/10`, điểm hoàn thành, tok/s, chi phí TB, tỷ lệ lỗi, bench score), lọc theo kỳ (`today`, `7d`, `30d`, `all`), lịch sử điểm chuẩn (`BenchScoreRow`) và quản lý đơn giá tùy chỉnh (`POST /api/model-prices`).
  - **Mức dùng & Tài nguyên (`usage_panel.slint`):** Thống kê tiêu thụ token (IN / Cache / OUT) và chi phí theo Agent & Model (`UsageRow`), kèm bảng đo trực tiếp RAM/CPU/GPU hệ thống, App RAM và Agent RAM theo từng tiến trình/lượt chạy (`ResourceProcessRow`).
  - **Cài đặt, Công cụ kết nối & Hướng dẫn Leader (`settings_panel.slint`):** Mở rộng trang Cài đặt với bảng **Công cụ đang kết nối** (`/api/connections`) và **Hướng dẫn kết nối Leader / CLI** (`/api/leader-guide`) kèm nút sao chép nhanh lệnh kết nối vào clipboard; kiểm tra nhánh/repo khi tạo Plan (`POST /api/repositories/validate`).
  - **Tự khởi chạy Core (`Backend::ensure_core_running`):** Khi mở `AgentFleetSlint.exe` (ngoài chế độ `--demo`) mà chưa có server sống trong `FLEET_DATA_DIR`, UI tự tìm và khởi chạy nền `agent-fleet-core.exe` cùng thư mục rồi chờ `/api/health` sẵn sàng.
- **CLI `fleet.exe` thuần Rust (`native-slint/src/bin/fleet.rs`):**
  - Port đầy đủ mọi lệnh và cờ của `cli/fleet.ts`, `cli/eval.ts`, `cli/client.ts`: `plan create|list`, `run`, `wait`, `result`, `log`, `diff`, `retry`, `continue`, `stop`, `discard`, `merge`, `list`, `doctor`, `connection`, `connect`, `review`, `reviews`, `bench list|add|delete|import-default`, `db check|backup|repair`, `ui`, `server`, `server stop`, `--json`.
  - Giữ nguyên cơ chế instance pinning (`FLEET_INSTANCE_ID`), header định danh client (`x-fleet-client-*`), mã thoát (`wait` trên task lỗi trả exit `1`, `result` trả exit `0`) và thông báo hướng dẫn khi lệch token (`401`) hoặc lệch instance (`409`).
- **Bảo trì SQLite, Observability & Dashboard Status trong Rust Core (`native-slint/src/core/{db_maintenance,observability,dashboard_status}.rs`):**
  - `db_maintenance.rs`: `check_database` (`PRAGMA quick_check`, kiểm tra bảng/index bắt buộc), `backup_database`, `ensure_recent_backup`, và `repair_database` 3 bậc (`reindex` → `recreate-indexes` → `rebuild` qua DB tạm + đổi tên nguyên tử), tích hợp vào `agent-fleet-core.exe --repair-db` và `fleet.exe db`.
  - `observability.rs`: `ConnectionRegistry` theo dõi các client HTTP/CLI kết nối gần đây, `compute_stats` (`/api/stats`), `leader_guide` (`/api/leader-guide`), và `Observability` lấy mẫu định kỳ RAM/CPU hệ thống + phân bổ Working Set / Private Bytes giữa App và từng lượt chạy Agent (`resources.json`, `observability.json`).
  - `dashboard_status.rs`: Port trọn vẹn `parse_cli_status`, `enrich_dashboard_status` và `qoder_terminal_status` (`QoderPickerWalk` qua ConPTY `OwnedPty` + `vt100`), đọc JWT/TOML của Codex, TSV `--print` của AGY và `key-pool` OpenCode/DeepSeek 1017.

## Đóng gói & Kiểm chứng

- **Gói `dist/AgentFleetSlint-0.5.0` (`scripts/package-slint.ps1` `--locked --offline`):**
  - `AgentFleetSlint.exe`: `37,127,680` bytes (~`35.41 MiB`).
  - `agent-fleet-core.exe`: `6,576,640` bytes (~`6.27 MiB`).
  - `fleet.exe`: `2,832,384` bytes (~`2.70 MiB`).
  - Thư mục unpacked `dist/AgentFleetSlint-0.5.0`: `506` tệp, `49,442,952` bytes (~`47.15 MiB`, kèm README, `Demo.cmd`, `dependencies.json`, `licenses/`).
  - Bản nén `dist/AgentFleetSlint-0.5.0-win-x64.zip`: `17,138,466` bytes (~`16.34 MiB`).
- **Rust tests (`CARGO_TARGET_DIR=.tmp\rust-target`, `scripts/slint-preview.ps1 -Action test`):**
  - `agent_fleet_core` (lib): **238 passed, 0 failed**.
  - `agent-fleet-slint` (bin): **77 passed, 0 failed**.
  - `fleet` (bin): **11 passed, 0 failed**.
  - Tổng cộng: **326 passed, 0 failed, 0 ignored**.
- **Contract & TypeScript (trỏ thẳng vào 3 `.exe` trong `dist/AgentFleetSlint-0.5.0`):**
  - `npx vitest run test/renew/contract.test.ts test/renew/contract-v2.test.ts --maxWorkers=1 --testTimeout=60000`: **2 test files passed, 7 tests passed** (`contract.test.ts` 4/4; `contract-v2.test.ts` 3/3 gồm cả Node 1–7 và Rust 1–7 khớp 100% `contract-v2.json`, bao gồm cả section 7 `dbMaintenance`).
  - `npx tsc --noEmit`: thoát code `0`.
- **Smoke trên bản đóng gói `dist/AgentFleetSlint-0.5.0/`:**
  - `.\dist\AgentFleetSlint-0.5.0\AgentFleetSlint.exe --local-pty-smoke`: `LOCAL CONPTY SMOKE OK: child+grandchild killed, UTF-8/ANSI/resize verified`.
  - `npx tsx scripts/slint-smoke.mts dist/AgentFleetSlint-0.5.0/AgentFleetSlint.exe`:
    - `FLEET CLI SMOKE OK: connection + plan list + task list JSON verified`
    - `SMOKE OK: 1 jobs; selected log 54 bytes`
    - `TERMINAL SMOKE OK: ANSI, UTF-8, input, resize, session cleanup`
    - `GUI CAPTURE OK: live jobs + dashboard + eval + usage + warm settings + compact 375px terminal rendered PNGs`
    - `GUI SHUTDOWN OK: native terminal rendered; app exited and released its session`
    - `SESSION CLEANUP OK: no owned terminals remain`
