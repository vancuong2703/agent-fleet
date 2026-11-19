# Agent Fleet Slint 0.6.2 — Sửa treo "Đang khởi động lõi..." & Tăng tốc nạp `/api/observability` (17/11/2026)

Bản vá hiệu năng **`AgentFleetSlint-0.6.2`** xử lý tình trạng mở app chậm ở bước `"Đang khởi động lõi..."` và tối ưu đọc log lịch sử khi nạp Dashboard, đồng thời đóng gói lại tại `dist/AgentFleetSlint-0.6.2/` và `dist/AgentFleetSlint-0.6.2-win-x64.zip`.

## 1. Nguyên nhân & Các thay đổi chính

- **Loại bỏ độ trễ `2–4+ giây` khi dò/khởi chạy lõi (`native-slint/src/backend.rs`):**
  - Trước đây `probe_directory` dùng `Backend::from_directory` với `connect_timeout(2s)`. Khi `server.json` giữ PID cũ đã thoát hoặc cổng `fleet.config.json` chưa mở, mỗi lần dò cổng đóng `127.0.0.1` trên Windows bị kẹt `~2,027 ms` (`WSAECONNREFUSED` / SYN retry) — xảy ra cả trước khi spawn lẫn ở nhịp poll `120 ms` đầu tiên trong `spawn_core_process` (khi `agent-fleet-core.exe` cần `~145–214 ms` để sẵn sàng).
  - Bổ sung `tcp_port_reachable` kiểm tra nhanh cổng loopback (`PROBE_TCP_TIMEOUT = 60 ms`), tách `Backend::new_with_timeouts` / `instance_id_with_timeout` (`PROBE_HTTP_TIMEOUT = 1,500 ms`) cho thao tác probe, và gộp logic phân giải endpoint vào `resolve_directory_endpoint`.
  - Trong `spawn_core_process`: lưu `pre_spawn_server_info` trước khi spawn, thu ngắn chu kỳ poll còn `25 ms` (`SPAWN_POLL_INTERVAL`), ưu tiên đợi `server.json` mới được lõi ghi ra trước khi gọi `probe_directory`, và giữ fallback probe sau `400 ms` (`SPAWN_FALLBACK_PROBE_INTERVAL = 120 ms`) cho trường hợp core tùy biến.
  - Bổ sung 2 test hồi quy: `probe_directory_fails_fast_on_closed_loopback_port_with_stale_server_json` và `connect_or_spawn_with_stale_server_json_does_not_stall_before_spawning_core`.
- **Tải song song API trang Dashboard & Tài nguyên (`native-slint/src/main.rs`):**
  - Dùng `std::thread::scope` trong `trigger_dashboard_fetch` và `trigger_usage_fetch` để chạy song song các request `/api/dashboard`, `/api/stats`, `/api/usage-report` và `/api/observability` thay vì tuần tự.
- **Đọc stream JSONL một lượt & Cache `RunInfo` các run đã kết thúc (`native-slint/src/core/mod.rs`, `src/core/store.rs`, `src/core/observability.rs`):**
  - Thêm `CorePaths::log_file_path` (không gọi `fs::create_dir_all` khi chỉ đọc/stat) và `Store::visit_events` / `visit_all_events` đọc bằng `BufReader` `64 KiB` với một `String` dùng lại, tránh cấp phát `Vec<StoredEvent>` cho `read_all_events`.
  - Hợp nhất cold scan trong `Observability::ensure_info_and_seed` thành **1 lượt đọc** (chỉ giữ tạm các dòng `"raw"` khi chưa gặp đủ cả `"model"` lẫn `"usage"` và giải phóng ngay khi đủ), thay cho việc mở và parse file JSONL 2 lần.
  - Bổ sung sidecar `observability-run-cache.json` (`version: 1`, không thay đổi cấu trúc `observability.json`) lưu `CachedRunInfo` kèm `LogFingerprint` (`file_exists`, `file_len`, `modified_secs`, `modified_nanos`) cho các run đã kết thúc (`!matches!(status, "running" | "queued" | "taken_over")`), tự động vô hiệu và đọc lại khi file log thay đổi.
  - Bổ sung test `visit_events_streams_without_creating_logs_dir_and_matches_read_events`, `ensure_info_and_seed_single_pass_matches_normalized_and_raw_only_runs`, và `terminal_run_cache_persists_across_restart_invalidates_on_change_and_skips_active_runs`.

## 2. Số đo & Kiểm chứng (`0.6.2`)

### Đo lại trên bản sao hồ sơ thật (`%LOCALAPPDATA%\AgentFleetDesktop`, `283` logs / `89.7 MB`, `server.json` PID cũ đã thoát)

| Hạng mục đo | Trước (`0.6.1`) | Sau (`0.6.2`) |
| --- | ---: | ---: |
| Khởi động Mode A warm (`server.json` mới → `/api/health`) | `~2,174 – 4,200+ ms` | **`273 ms`** / **`300 ms`** |
| `GET /api/observability` khi khởi động lại có `observability-run-cache.json` (`276,857 B`) | `460 ms` (warm OS cache) / `22,367–25,923 ms` (cold copy) | **`98 ms`** |
| `GET /api/observability` khi chưa có cache (single-pass) | `460 ms` (warm OS cache) / `22,367–25,923 ms` (cold copy) | **`420 ms`** (warm OS cache) / `23,961 ms` (cold copy lần đầu) |

### Thành phần đóng gói (`dist/AgentFleetSlint-0.6.2`)

| Thành phần đóng gói | Kích thước (bytes) |
| --- | ---: |
| `dist/AgentFleetSlint-0.6.2/AgentFleetSlint.exe` | `46,329,856` |
| `dist/AgentFleetSlint-0.6.2/agent-fleet-core.exe` | `7,362,048` |
| `dist/AgentFleetSlint-0.6.2/fleet.exe` | `3,503,616` |
| `dist/AgentFleetSlint-0.6.2-win-x64.zip` | `20,025,554` |

### Kiểm thử tự động

- **Rust tests (`scripts/slint-preview.ps1 -Action test`, `CARGO_TARGET_DIR=.tmp\rust-target`):** **`360 passed, 0 failed, 0 ignored`** (`250` `src/lib.rs`, `2` `src/bin/agent_fleet_core.rs`, `95` `src/main.rs`, `13` `src/bin/fleet.rs`).
- **Smoke & 57 ảnh PNG trên binary đóng gói (`dist/AgentFleetSlint-0.6.2/AgentFleetSlint.exe`):**
  - `.\dist\AgentFleetSlint-0.6.2\AgentFleetSlint.exe --local-pty-smoke | Out-String`: `LOCAL CONPTY SMOKE OK: child+grandchild killed, UTF-8/ANSI/resize verified`.
  - `npx tsx scripts/slint-smoke.mts dist/AgentFleetSlint-0.6.2/AgentFleetSlint.exe`: PASS (`CONNECTION HISTORY OK`, `SMOKE OK: 1 jobs; selected log 54 bytes`, `TERMINAL SMOKE OK`, `FLEET CLI SMOKE OK`, `GUI CAPTURE OK: 57 PNGs rendered`, `GUI SHUTDOWN OK`, `SESSION CLEANUP OK`).
- **TypeScript & Release:** `npx tsc --noEmit` (exit `0`), `npx vitest run test/release.test.ts` (`4/4` tests pass).
