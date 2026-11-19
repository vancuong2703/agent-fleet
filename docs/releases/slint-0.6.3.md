# Agent Fleet Slint 0.6.3 — Loại bỏ treo khởi động >10 giây do `/api/tasks/file-counts` & tách tải nền Dashboard (17/11/2026)

Bản vá hiệu năng **`AgentFleetSlint-0.6.3`** xử lý triệt để nguyên nhân mở app Slint tốn hơn 10 giây mới hiển thị dữ liệu (so với ~2 giây ở bản Node/Electron `2.7.45`), đồng thời đóng gói lại tại `dist/AgentFleetSlint-0.6.3/` và `dist/AgentFleetSlint-0.6.3-win-x64.zip`.

## 1. Nguyên nhân Slint tốn >10 giây & Các thay đổi chính

- **Tách `/api/tasks/file-counts` khỏi đường găng khởi động Bus (`native-slint/src/bus.rs`, `native-slint/src/backend.rs`):**
  - Trước đây `refresh_snapshot` gọi `backend.task_file_counts()` (với `DEFAULT_TIMEOUT = 10 s`) đồng bộ **trước khi** commit `plans` / `tasks` vào `FleetCache` và trước khi nối WebSocket `/ws`. Trên hồ sơ thật nhiều worktree (`254` task, `232` mục đếm tệp / ~`179+` worktree trên đĩa), `/api/tasks/file-counts` cũ chạy tuần tự bị quá hạn `>30 s`, khiến UI bị giữ trống đúng `10 s` cho tới khi request timeout.
  - Bổ sung `Backend::task_file_counts_with_timeout` và `spawn_file_counts_refresh` (`FileCountsInFlightGuard`, timeout `30 s`, đối chiếu `expected_instance` trước khi ghi `cache.file_counts`); `refresh_snapshot` commit `plans` + `tasks` ngay (`cache.dirty = true`) và nạp `batch_usage_summary` rồi mới kích hoạt tải nền `file_counts`.
  - Bổ sung test `timeout_variants_forward_requests_and_enforce_caller_budget` và `refresh_snapshot_updates_plans_and_tasks_without_blocking_on_slow_file_counts`.
- **Tối ưu & cache TTL cho `/api/tasks/file-counts` phía core (`native-slint/src/core/worktree.rs`, `native-slint/src/core/http_server.rs`):**
  - Tách `diff_worktree_inner(worktree_path, base_branch, include_patch)` và thêm `diff_worktree_counts` (`include_patch = false`) để bỏ `git diff --cached --no-ext-diff` lấy nội dung patch khi chỉ cần số liệu đếm tệp.
  - Bổ sung `FileCountsCache` (`FILE_COUNTS_RUNNING_TTL_MS = 10_000`, `FILE_COUNTS_SETTLED_TTL_MS = 300_000`, `FILE_COUNTS_WORKERS = 4`, `collect_lock` + `entries`) vào `HttpServer`, đọc batch plan/task/run một lượt và chia `FILE_COUNTS_WORKERS = 4` worker chạy song song các worktree chưa có trong cache TTL.
  - Bổ sung test `test_file_counts_cache_collect_caches_settled_and_invalidates_on_status_change`.
- **Tách `/api/observability` khỏi đường găng Dashboard (`native-slint/src/main.rs`, `native-slint/src/backend.rs`):**
  - Biến `UiEvent::DashboardLoaded.observability` thành `Option<...>`; `trigger_dashboard_fetch` chỉ chờ `dashboard`, `fetch_stats` và `usage_report`, sau đó gọi `trigger_observability_poll()` nền (dùng `observability_with_timeout(None, Duration::from_secs(30))`), giúp lượt chạy đầu khi chưa có `observability-run-cache.json` không làm chậm hiển thị Dashboard. `trigger_usage_fetch` cũng chuyển sang `observability_with_timeout(..., 30 s)`.
- **Song song hóa probe 5 Agent CLI (`native-slint/src/core/service.rs`, `native-slint/src/core/http_server.rs`):**
  - Cập nhật `TaskService::list_agents` dùng `std::thread::scope` chạy đồng thời 5 adapter `detect(&cfg)` và giữ đúng thứ tự `["codex", "qodercli", "agy", "opencode", "dsh"]`; thêm test `test_list_agents_returns_canonical_order`.

## 2. Số đo & Kiểm chứng (`0.6.3`)

### Đo lại trên bản sao hồ sơ thật (`%LOCALAPPDATA%\AgentFleetDesktop`, `37` plans, `254` tasks, `246` model-usage rows, `server.json` stale PID/port)

| Hạng mục đo | Trước (`0.6.2`) | Sau (`0.6.3`) |
| --- | ---: | ---: |
| Khởi động Mode A (`AgentFleetSlint.exe` spawn core mới → `/api/health`) | `273–300 ms` | **`254 ms`** (`server.json`) / **`273 ms`** (`/api/health`); core riêng: **`78 ms`** |
| `GET /api/plans` + `GET /api/tasks` + `GET /api/model-usage?taskIds=...` | Bị giữ **`10,000+ ms`** phía sau `file-counts` | **`16 ms`** + **`9 ms`** + **`7 ms`** (UI nhận plans/tasks ngay ~`300 ms`) |
| `GET /api/dashboard` + `GET /api/stats?sinceDays=7` + `GET /api/usage-report?days=7` | Chờ thêm `observability` (tối đa `10 s` nếu cold) | **`37 ms`** / **`7 ms`** / **`15 ms`** (tải song song, tách `observability` chạy nền) |
| `GET /api/observability` (có sẵn `observability-run-cache.json`) | `67–98 ms` | **`99 ms`** |
| `GET /api/agents` (5 CLI probe) | `811–868 ms` (tuần tự) | **`424 ms`** (song song 5 probe) |
| `GET /api/tasks/file-counts` lần 1 (cold mem, 232 entries) | Timeout `>30,000 ms` (chặn UI `10 s`) | **`49,463 ms`** phía server (chạy nền, **0 ms** chặn UI; lưu ý nếu cold scan >30 s thì lượt gọi nền đầu của client timeout ở 30 s trong khi core hoàn tất và điền cache 5 phút) |
| `GET /api/tasks/file-counts` lần 2 (TTL cache hit) | Chưa có cache | **`10 ms`** |

### Thành phần đóng gói (`dist/AgentFleetSlint-0.6.3`)

| Thành phần đóng gói | Kích thước (bytes) |
| --- | ---: |
| `dist/AgentFleetSlint-0.6.3/AgentFleetSlint.exe` | `46,107,136` |
| `dist/AgentFleetSlint-0.6.3/agent-fleet-core.exe` | `7,436,800` |
| `dist/AgentFleetSlint-0.6.3/fleet.exe` | `3,514,368` |
| `dist/AgentFleetSlint-0.6.3-win-x64.zip` | `20,008,804` |

### Kiểm thử tự động

- **Rust tests (`scripts/slint-preview.ps1 -Action test`, `CARGO_TARGET_DIR=.tmp\rust-target`):** **`364 passed, 0 failed, 0 ignored`** (`252` `src/lib.rs`, `2` `src/bin/agent_fleet_core.rs`, `97` `src/main.rs`, `13` `src/bin/fleet.rs`).
- **Smoke & 57 ảnh PNG trên binary đóng gói (`dist/AgentFleetSlint-0.6.3/AgentFleetSlint.exe`):**
  - `.\dist\AgentFleetSlint-0.6.3\AgentFleetSlint.exe --local-pty-smoke | Out-String`: `LOCAL CONPTY SMOKE OK: child+grandchild killed, UTF-8/ANSI/resize verified`.
  - `npx tsx scripts/slint-smoke.mts dist/AgentFleetSlint-0.6.3/AgentFleetSlint.exe`: PASS (`CONNECTION HISTORY OK`, `SMOKE OK: 1 jobs; selected log 54 bytes`, `TERMINAL SMOKE OK`, `FLEET CLI SMOKE OK`, `GUI CAPTURE OK: 57 PNGs rendered`, `GUI SHUTDOWN OK`, `SESSION CLEANUP OK`).
- **TypeScript & Release:** `npx tsc --noEmit` (exit `0`), `npx vitest run test/release.test.ts` (`4/4` tests pass).
