# Agent Fleet Slint 0.4.0 — Renew P4 Runner, 5 Agent thật & Parity Gate G2 (16/11/2026)

Hoàn thành đợt **P4 — Runner và agent thật (`agent-fleet-core`)** theo [kế hoạch tổng Renew Rust + Slint](../superpowers/plans/2026-11-14-agent-fleet-renew-rust-slint.md) và [kế hoạch chi tiết P4](../superpowers/plans/2026-11-16-renew-p4-real-runner-adapters.md), đóng gói kèm giao diện tại `dist/AgentFleetSlint-0.4.0/`.

> **Phạm vi mốc 0.4.0 (P4 / Gate G2):** `agent-fleet-core.exe` (`4,11 MiB`) đã đảm nhiệm toàn bộ vòng đời chạy 5 agent CLI thật (`codex`, `qodercli`, `agy`, `opencode`, `dsh`) + `fake`, ConPTY `/ws/pty` & `/ws/terminal`, metering/calibration/quota sampling, bảng giá/đánh giá/báo cáo usage và vượt qua đối chứng hai backend `contract-v1.json` + sections 1–6 của [`contract-v2.json`](../../test/fixtures/renew/contract-v2.json). Giao diện Slint mở rộng (Dashboard, Agent CLI, Usage/Resources, Eval/Bảng giá), CLI `fleet` bằng Rust, nhánh `dbMaintenance` (section 7 `contract-v2.json`) và thay thế hoàn toàn app C#/WebView2 thuộc P5–P6.

## Những điểm đã hoàn thành (Renew P4)

- **5 Adapter CLI thật, Metadata & Quyền lệnh (`native-slint/src/core/adapters/*`):**
  - Port đầy đủ `codex.rs`, `qodercli.rs`, `agy.rs`, `opencode.rs`, `dsh.rs`, `fake.rs` kèm parser stream thật (`AGENTS.md` + fixture Node tương ứng), phát hiện CLI `detect_bin` + `detect_cli`, `apply_model_arg`, `apply_reasoning_arg` (`metadata.rs`), phân loại lỗi (`quota`, `auth`, `permission`, `agent`, `system`), và phân quyền `commandPolicy` / `allowedCommands` / `allowedReadDirs` (`permissions.rs`) cho AGY `--settings` và DSH sandbox (`has_dsh_full_access`).
  - Hỗ trợ đọc toàn bộ `fleet.config.json` giữ nguyên explicit `null` và `maxParallelTotal: 0` / `networkMin: 0` (`native-slint/src/core/mod.rs`).
- **Process Ownership & Runner (`native-slint/src/core/process.rs`, `runner.rs`):**
  - Spawn fail-closed qua Win32 `JobGuard` (`CREATE_SUSPENDED` → `AssignProcessToJobObject` `KILL_ON_JOB_CLOSE` → `ResumeThread`), dọn sạch cây con thoát console qua `Toolhelp32` + guard `GetProcessTimes` (`cleanup_process_tree`), xử lý `ERROR_ACCESS_DENIED` khi chờ JobObject đóng trong `terminate()`.
  - Watchdog tổng (cảnh báo 80% thời gian), idle, mạng (`curl`/`iwr`/`aria2c`), thử lại tối đa 3 lần khi Qoder tự rơi về `auto`, drain giới hạn khi OpenCode giữ descriptor con, `checkCmd` via `cmd.exe /d /s /c`, và che thông tin nhạy cảm (`redact_sensitive`).
- **Metering, Calibration, Quota Sampling & Pricing/Eval (`native-slint/src/core/token_meter.rs`, `usage.rs`, `quota.rs`, `prices.rs`, `eval.rs`):**
  - `create_qoder_meter` (`attributionOnly` delta, bỏ trùng lặp dòng), `UsageRecorder` (chờ model thật với alias Qoder, phân phối `result_credits`, quy đổi `creditSource: "converted"`), model catalog/preferences 24h cache, calibrated rates, Codex RPC + AGY `/usage` + rollout reader và `build_quota_samples` (lọc reset/outlier).
  - `ModelPrices` atomic save & validation (`USD`, alias/cycle check), `compute_eval`, `compute_eval_detail`, `compute_usage_report` giữ tách biệt tuyệt đối `null` vs `0`.
- **ConPTY Server & Tích hợp Service/HTTP (`native-slint/src/core/pty_manager.rs`, `service.rs`, `http_server.rs`, `bin/agent_fleet_core.rs`):**
  - `PtyManager` (`/ws/pty` takeover) và `DashboardTerminals` (`/api/terminal-sessions`, `/ws/terminal` replay buffer 200 KiB + detach grace 300 s + TTY unclaimed 60 s).
  - `TaskService`: chạy adapter thật, hướng dẫn sandbox DSH khi không `auto`, cảnh báo `model_mismatch`, `reconcile_worktree_on_finish` (`actualBranch`/`wipCommitted`), hẹn `retryOnQuota` (tối đa 12h) hủy khi `stop`/`discard`/`merge`/`retry`/`close`, khóa nguyên tử `active_attempts` trong `schedule_queued` tránh spawn đúp khi gọi `recover()` / `schedule()` liên tiếp, và `worktree_guards` đóng PTY trước khi retry/merge/discard.
  - `HttpServer`: URL-segment decode giữ `%2F`, toàn bộ API P4 (`/api/agents*`, `/api/model-prices`, `/api/tasks/:id/review`, `/api/reviews*`, `/api/bench-scores*`, `/api/eval*`, `/api/usage-report`, `/api/dashboard`, `/api/terminal-sessions*`, `/ws/pty`, `/ws/terminal`) và chuỗi dọn sạch tài nguyên khi `/api/shutdown`.
- **Kiểm chứng Parity hai backend (`scripts/renew-contract-v2.mts`, `scripts/renew-contract-v2-rust.mts`, `test/renew/contract-v2.test.ts`):**
  - Tham số hóa `captureContractV2('node' | 'rust')` dùng `agent-fleet-core.exe` và CLI shim thuần Rust (`cli-shim`) qua ConPTY thật cho sections 1–6 (`commandPermissions`, `lifecycleAndTakeover`, `recovery`, `evalReviewBenchPrices`, `agentsModelsSettings`, `terminalSessions`) khớp byte-for-byte với `contract-v2.json`.

## Giới hạn chuyển tiếp còn lại sang P5–P6

- **Dashboard check phía Rust core:** `POST /api/dashboard/check` hiện tổng hợp quota Codex & AGY; các parser chi tiết plan/models/key-pool/qoder PTY từ `server/dashboard.ts` chưa được port sang `agent-fleet-core.exe`.
- **Database maintenance & CLI/UI:** Nhánh 7 `dbMaintenance` (`checkDatabase`/`repairDatabase`, `--repair-db`) giữ bên Node cho tới P6; giao diện Slint cho Dashboard/Usage/Eval/Bảng giá/Agent CLI (P5), CLI `fleet` viết bằng Rust và thay thế hoàn toàn app C#/WebView2 (P6).

## Đóng gói & Kiểm chứng

- **Gói `dist/AgentFleetSlint-0.4.0` (`scripts/package-slint.ps1` `--locked --offline`):**
  - `AgentFleetSlint.exe`: `24,561,152` bytes (~`23.42 MiB`).
  - `agent-fleet-core.exe`: `4,312,576` bytes (~`4.11 MiB`).
  - Thư mục unpacked `dist/AgentFleetSlint-0.4.0`: `505` tệp, `31,779,666` bytes (~`30.31 MiB`, kèm README, `Demo.cmd`, `dependencies.json`, `licenses/`).
  - Bản nén `dist/AgentFleetSlint-0.4.0-win-x64.zip`: `12,072,090` bytes (~`11.51 MiB`).
- **Rust tests (`CARGO_TARGET_DIR=.tmp\rust-target`, `scripts/slint-preview.ps1 -Action test`):**
  - `agent_fleet_core` (lib): **210 passed, 0 failed** (`14.48 s`), gồm bài kiểm thử lỗi/quota tổng hợp cho cả 5 adapter thật trong `runner.rs` và `test_recover_never_resends_interrupted_prompt` trong `service.rs`.
  - `agent_fleet_slint` (bin): **74 passed, 0 failed** (`2.60 s`).
  - Tổng cộng: **284 passed, 0 failed, 0 ignored**.
- **Contract & TypeScript (trỏ thẳng vào 2 `.exe` trong `dist/AgentFleetSlint-0.4.0`):**
  - `npx vitest run test/renew/contract.test.ts test/renew/contract-v2.test.ts --maxWorkers=1 --testTimeout=60000`: **2 test files passed, 7 tests passed** (`contract.test.ts` 4/4; `contract-v2.test.ts` 3/3 gồm Node 1–7 & Rust sections 1–6 khớp `contract-v2.json`).
  - `npx tsc --noEmit`: thoát code `0`.
- **Smoke trên bản đóng gói `dist/AgentFleetSlint-0.4.0/AgentFleetSlint.exe`:**
  - `--local-pty-smoke`: `LOCAL CONPTY SMOKE OK: child+grandchild killed, UTF-8/ANSI/resize verified`.
  - `npx tsx scripts/slint-smoke.mts dist/AgentFleetSlint-0.4.0/AgentFleetSlint.exe`: `SMOKE OK`, `TERMINAL SMOKE OK`, `GUI CAPTURE OK`, `GUI SHUTDOWN OK`, `SESSION CLEANUP OK`.
- **Probe chỉ-đọc với 5 CLI thật cài trên máy (profile tạm riêng, 0 prompt tốn quota):**
  - `GET /api/agents`: `codex` (`codex-cli 0.169.0`), `qodercli` (`1.1.89`), `agy` (`1.5.9`), `opencode` (`opencode v2.2.5`), `dsh` (`0.2.2-rc.2`) đều `ok: true`.
  - `GET /api/agents/:id/models` & `/reasoning`: `codex` `8` models (`gpt-6.1-sol`, `6` mức thinking), `qodercli` `16` models, `agy` `18` models, `opencode` `80` models, `dsh` `6` models (`tokenharbor/deepseek-v4.1-flash:free`, `4` mức thinking); `POST /api/shutdown` HTTP `202` thoát mã `0`.
