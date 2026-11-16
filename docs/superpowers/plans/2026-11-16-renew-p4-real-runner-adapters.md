# Renew P4 — Runner và agent thật (Parity Gate G2)

> **Trạng thái:** Đã hoàn thành và kiểm chứng trong [`AgentFleetSlint-0.4.0`](../../releases/slint-0.4.0.md) (16/11/2026). Ngoại trừ `POST /api/dashboard/check` hiện mới port phần quota Codex/AGY (parser plan/models/key-pool/qoder PTY giữ sang P5–P6) và nhánh 7 SQLite `dbMaintenance` giữ bên Node tới P6.

> **For agentic workers:** Mỗi task dưới đây sở hữu danh sách file hoàn toàn tách biệt trong cùng wave để Leader điều phối song song qua Agent Fleet worktrees (`--deps link`), rồi review diff, re-test độc lập và merge vào `main` theo từng wave.

Ngày: 16/11/2026. Thuộc kế hoạch tổng [`2026-11-14-agent-fleet-renew-rust-slint.md`](2026-11-14-agent-fleet-renew-rust-slint.md) (mục **P4 — Runner và agent thật** và **Gate G2 — Đúng hành vi nghiệp vụ**), nối tiếp [P0-B kiến trúc](../../renew/p0-architecture-contract.md), [hợp đồng v2](../../../test/fixtures/renew/contract-v2.json) và [P3 `AgentFleetSlint-0.3.0`](../../releases/slint-0.3.0.md).

**Goal:** Thay hoàn toàn phần điều phối chạy agent thật bằng `agent-fleet-core.exe` thuần Rust: đủ 5 adapter (`codex`, `qodercli`, `agy`, `opencode`, `dsh`) + `fake`, process ownership Windows (`CREATE_SUSPENDED` + `JobGuard` + `cleanup_process_tree`), runner watchdogs (total/80%-warn/idle/network/Qoder auto-fallback retry), thinking/model/permission/quota auto-retry, takeover PTY (`/ws/pty`), dashboard terminal (`/ws/terminal` + `/api/terminal-sessions`), usage metering/calibration/quota sampling, model-prices/reviews/bench/eval/usage-report APIs, và vượt qua **Parity Gate G2** cùng đối chứng `contract-v2.json`.

**Architecture:** Mở rộng `native-slint/src/core/` (không thêm crate mới vào `Cargo.toml`/`Cargo.lock`) theo các module đơn trách nhiệm (`adapters/*`, `process`, `runner`, `token_meter`, `usage`, `quota`, `prices`, `eval`, `pty_manager`), tái sử dụng `crate::win_pty` (ConPTY + `JobGuard`) và `crate::dsh_bridge` (DSH runtime IPC/probes), sau đó nối vào `TaskService` (`service.rs`) và `HttpServer` (`http_server.rs`) ở Wave 2 và kiểm chứng chéo Node vs Rust ở Wave 3.

**Tech Stack:** Rust 2024 (`native-slint`, MSVC `x86_64-pc-windows-msvc`, `winsqlite3.dll`, Win32 FFI, `tungstenite`, `serde_json`), Node/Vitest cho dual-backend contract tests (`test/renew/contract*.test.ts`), `.tmp\rust-portable` + `CARGO_TARGET_DIR = C:\TOOL\agent-fleet-upgrade\.tmp\rust-target`.

**Spec:**
- [`docs/superpowers/plans/2026-11-14-agent-fleet-renew-rust-slint.md`](2026-11-14-agent-fleet-renew-rust-slint.md) (§6 P4, Gate G2, §9)
- [`docs/renew/p0-architecture-contract.md`](../../renew/p0-architecture-contract.md) (J1–J6, W1–W7, §2.4, §2.5, §3, §6 #7)
- [`scripts/renew-contract-v2.mts`](../../../scripts/renew-contract-v2.mts) & [`test/fixtures/renew/contract-v2.json`](../../../test/fixtures/renew/contract-v2.json)
- Đối chiếu hành vi gốc: `server/{runner,process,service,reasoning,model-list,model-catalog,model-prices,usage-recorder,token-meter,calibration,quota-sampler,eval,eval-api,usage-report,usage-report-api,codex-status,agy-status,command-permissions,pty,dashboard,api}.ts` và `server/adapters/*`

## Global Constraints

- **Zero new Rust crates:** giữ nguyên `native-slint/Cargo.toml` `[dependencies]` và `Cargo.lock` trong `--locked --offline` builds (không kéo thêm `regex`, `tiktoken-rs`, `toml`, v.v.; dùng `std` + crate đã lock).
- **Windows Low-IL workaround:** mọi lệnh Rust test/build chạy với `$env:CARGO_TARGET_DIR = "C:\TOOL\agent-fleet-upgrade\.tmp\rust-target"` qua `powershell -ExecutionPolicy Bypass -File scripts/slint-preview.ps1 -Action test`.
- **Fail-closed Process Ownership (J1, J5):** mọi child process agent chạy headless PHẢI spawn với `CREATE_SUSPENDED`, gán vào `JobGuard` (`KILL_ON_JOB_CLOSE`), rồi mới `ResumeThread`. Nếu `AssignProcessToJobObject` lỗi, `TerminateProcess` ngay và trả lỗi, tuyệt đối không thả tiến trình mồ côi.
- **Bảo mật & Redaction (W/§6):** không ghi token, `Authorization`, `eyJ*`, `sk-*` vào log, JSONL event, fixture hoặc stderr; mọi kiểm tra `checkCmd`, AGY `--settings`, DSH env/temp đều chạy cách ly theo từng run (`--settings` theo phiên, không sửa global config của CLI).
- **Null ≠ 0:** giữ tách biệt `null` (chưa đo/không biết) và `0` (đo thật bằng 0) trên mọi cấu trúc usage, cost, token/s, review, eval.
- **Single source of truth for tests:** không sửa `test/fixtures/renew/contract-v1.json`, không nới assertion trong `contract-v2.json`.

## Review Focus

1. **Nested Job / Orphan Descendants:** OpenCode hoặc CLI sinh tiến trình con tách khỏi console vẫn phải bị `JobGuard` + `cleanup_process_tree(pid, started_at_ms)` dọn sạch dựa trên parent chain + `GetProcessTimes >= started_at_ms` — không bao giờ quét giết toàn máy theo tên exe.
2. **Qoder `auto` fallback & dual usage attribution:** Khi `qodercli` báo `model: "auto"` dù đã chọn model cụ thể, `runner.rs` dừng sớm và thử lại tối đa 2 lần (tổng 3 lượt); `usage_recorder` trì hoãn attribution khi gặp `qfmodel`/`auto`/`qmodel*`, không cộng đúp `attributionOnly` hay `cumulative` vào tổng run.
3. **DSH external temp & model source of truth:** `TMP`/`TEMP`/`TMPDIR` của `dsh` luôn trỏ ra ngoài `cwd` (`external_temp_dir`) để sandbox DSH không lỗi EPERM; model ưu tiên selected → JSONL `model` → `cordis.patch.yml` → `dsh-profile` theo P0-B §6 #7.
4. **AGY read-only permission denial & Windows cmd escaping:** Exit 0 kèm `jetski: ... auto-denied` hoặc `tool_info.error` phải tạo `error { category: 'permission' }`, và `checkCmd` pass vẫn KHÔNG xóa lỗi permission; `checkCmd` chạy qua `cmd.exe /d /s /c "..."` nguyên văn không escape sai dấu ngoặc.
5. **Quota auto-retry bounded & stoppable:** Chỉ tự hẹn `retry` khi `retryOnQuota == true`, `errorCategory == 'quota'`, và `quotaResetAt <= now + 12h`; hủy timer ngay khi `stop`, `merge`, `discard`, manual `retry`, hoặc `TaskService::close()`.

---

## Bản đồ file & Chia Wave (Zero-Overlap)

```text
native-slint/src/
  win_pty.rs                  # Wave 1B: + spawn_piped_in_job (CREATE_SUSPENDED + JobGuard)
  protocol.rs                 # Wave 0:  + AgentModel(manual_rates, calibrated), BenchScore, ModelPrices, EvalResponse, EvalDetail, UsageReport, QuotaSample
  core/
    mod.rs                    # Wave 0:  khai báo module P4 + helper paths (model_catalog, model_prices, dsh_home, codex_home, opencode_config)
    store.rs                  # Wave 1C: + quota_samples, replace_model_usage_tokens, task_reviews CRUD, bench_scores CRUD
    adapters/                 # Wave 1A: toàn bộ 6 adapters + parsers + metadata + command-permissions
      mod.rs
      metadata.rs
      permissions.rs
      codex.rs
      qodercli.rs
      agy.rs
      opencode.rs
      dsh.rs
      fake.rs
    process.rs                # Wave 1B: Win32 Toolhelp32 cleanup_process_tree, is_alive, process_image, kill_tree
    runner.rs                 # Wave 1B: run_attempt (sandbox env, watchdogs, Qoder auto-fallback retry, checkCmd)
    token_meter.rs            # Wave 1C: create_qoder_meter (attributionOnly delta)
    usage.rs                  # Wave 1C: UsageRecorder, ModelCatalog/Prefs, ModelList, Reasoning(AGY /effort), Calibration
    quota.rs                  # Wave 1C: codex_status RPC, agy_status_reports, rollout reader, build_quota_samples
    prices.rs                 # Wave 1D: ModelPrices load/save atomic & full validation
    eval.rs                   # Wave 1D: canonicalModel, compute_eval, compute_eval_detail, compute_usage_report
    pty_manager.rs            # Wave 1D: PtyManager (/ws/pty takeover) + DashboardTerminals (/api/terminal-sessions, /ws/terminal)
    service.rs                # Wave 2A: nối real runner, adapters, usage recorder, quota retry timers, sampleQuota, worktree guards
    http_server.rs            # Wave 2B: nối routes P4 + /ws/pty + /ws/terminal + model-prices/reviews/bench/eval/usage-report/models
  bin/agent_fleet_core.rs     # Wave 2B: wired Shutdown (pty_manager.kill_all + dashboard_terminals.close_all + service.close)
```

---

### Wave 0 (Leader direct): Khoá hợp đồng Rust & Stubs biên dịch được

**Files:**
- Modify: `native-slint/src/protocol.rs`
- Modify: `native-slint/src/core/mod.rs`
- Create (stubs `pub mod`): `native-slint/src/core/{adapters/mod.rs,process.rs,runner.rs,token_meter.rs,usage.rs,quota.rs,prices.rs,eval.rs,pty_manager.rs}`

**Steps:**
- [ ] **Step 1:** Bổ sung vào `native-slint/src/protocol.rs`:
  - Mở rộng `AgentModel` với `manual_rates: Map<String, Value>` (hoặc struct `ModelRates { credit, pct5h, pct_week }`) và `calibrated: Vec<CalibratedRate>` khớp JSON `shared/model-data.ts`.
  - Thêm structs serialize/deserialize chính xác tên trường camelCase (`serde(rename_all = "camelCase")`): `QuotaSample`, `BenchScore`, `ModelPrice`, `CreditPrice`, `RankWeights`, `ModelPrices`, `EvalTokens`, `EvalCost`, `EvalSpeed`, `EvalReviewSummary`, `EvalRow`, `EvalResponse`, `EvalDaily`, `EvalDetail`, `UsageReportMetrics`, `UsageReport`.
- [ ] **Step 2:** Cập nhật `native-slint/src/core/mod.rs` thêm helper đường dẫn:
  - `CorePaths::model_catalog(&self) -> PathBuf` (`model-catalog.json`)
  - `CorePaths::model_prices(&self) -> PathBuf` (`model-prices.json`)
  - `CorePaths::terminal_workspace(&self, agent: &str) -> PathBuf` (`terminal-workspaces/<agent>`)
  - `CorePaths::agy_status_workspace(&self) -> PathBuf` (`status-workspaces/agy`)
  - Khai báo `pub mod adapters; pub mod eval; pub mod prices; pub mod process; pub mod pty_manager; pub mod quota; pub mod runner; pub mod token_meter; pub mod usage;`
- [ ] **Step 3:** Tạo các file module stub tối thiểu với chữ ký interface công khai đã chốt để 4 worker Wave 1 chạy song song không xung đột `mod.rs` hay `protocol.rs`.
- [ ] **Step 4:** Chạy `scripts/slint-preview.ps1 -Action test` (`109/109` pass) và `npx tsc --noEmit`, commit `chore(renew): lock P4 module contracts and protocol types (Wave 0)`.

---

### Wave 1 (Song song 4 Agent Fleet workers — Không trùng file)

#### Task 1A: Adapters, Parsers, Metadata & Command Permissions (`qodercli` / `Qwen4-Max-Preview`)

**Files owned (chỉ sửa trong thư mục này):**
- `native-slint/src/core/adapters/mod.rs`
- `native-slint/src/core/adapters/metadata.rs`
- `native-slint/src/core/adapters/permissions.rs`
- `native-slint/src/core/adapters/codex.rs`
- `native-slint/src/core/adapters/qodercli.rs`
- `native-slint/src/core/adapters/agy.rs`
- `native-slint/src/core/adapters/opencode.rs`
- `native-slint/src/core/adapters/dsh.rs`
- `native-slint/src/core/adapters/fake.rs`

**Interfaces:**
- Produces:
  - `pub struct HeadlessSpec { pub cmd: String, pub args: Vec<String>, pub env: Vec<(String, String)>, pub stdin: Option<String> }`
  - `pub struct InteractiveSpec { pub cmd: String, pub args: Vec<String> }`
  - `pub struct DetectResult { pub ok: bool, pub version: Option<String>, pub reason: Option<String> }`
  - `pub trait AgentAdapter: Send + Sync { fn id(&self) -> &str; fn detect(&self, cfg: &AgentConfig) -> DetectResult; fn headless(&self, input: &HeadlessInput) -> Result<HeadlessSpec, FleetError>; fn create_parser(&self) -> Box<dyn LineParser>; fn final_message(&self, events: &[Value]) -> Option<String>; fn interactive(&self, input: &InteractiveInput) -> InteractiveSpec; }`
  - `pub fn get_adapter(id: &str) -> Box<dyn AgentAdapter>`
  - `pub fn parse_json_record`, `pub fn detect_cli` (10s timeout, `"chưa cài"`, `"không đọc được phiên bản"`).
  - `metadata.rs`: `is_auto_model`, `parse_fallback_model_notice`, `with_metadata`, `reported_concrete_model`, `configured_model`, `is_valid_model_id`, `apply_model_arg`, `apply_reasoning_arg`, `is_reasoning_level`.
  - `permissions.rs`: `CommandOptions`, `validate_command_options`, `validate_allowed_read_dirs`, `validate_agent_command_policy`, `agy_command_args`, `dsh_command_args`, `has_dsh_full_access`.
  - `codex.rs`: `codex_sandbox_args`, `is_quota_error_text`, `parse_quota_reset_hint`, `parse_codex_line`.
  - `qodercli.rs`: `QODER_NO_MCP_ARGS`, `normalize_qoder_cli_model_arg`, `parse_qoder_line`.
  - `dsh.rs`: tái sử dụng `crate::dsh_bridge` (`resolve_default_dsh_spec`, `parse_models_response`), thêm `read_headless_model`, `profile_model`, `external_temp_dir`, `dsh_cli_args`, `create_dsh_parser` (giữ rule P0-B §6 #7: ưu tiên model chọn -> dòng `model` -> profile/DSH_UNKNOWN_MODEL).

**Acceptance tests (embedded in `adapters/*.rs` `#[cfg(test)]`):**
- Parse 5 fixture thật bằng `include_str!`:
  - `server/adapters/__fixtures__/codex/success.stdout.txt` → session + messages + commands + usage.
  - `server/adapters/__fixtures__/qodercli/success.stdout.txt` & `result-only-1.1.85.jsonl` + `with_metadata` (credits + `attributionOnly` + `result.modelUsage` + fallback `"auto"`).
  - `server/adapters/__fixtures__/agy/success.stdout.txt` + `jetski:` stderr `auto-denied` → `error { category: "permission" }` + `step_update` `inputExcludesCache` + sorted flush on `result`.
  - `server/adapters/__fixtures__/opencode/success.stdout.txt` + `provider.quota` → `quota`, `auth`, `opencodeNoMcpEnv`.
  - `server/adapters/__fixtures__/dsh/basic.jsonl` & `test/fixtures/renew/dsh-real-smoke.jsonl` + `status{phase:step_end}` & `step_end` dedup & `interaction_required` & `SERVER`/`503` → `system`.
- Kiểm thử `is_quota_error_text` (bao gồm smart apostrophe `\u{2019}` và HTTP 429 có/không có context) + `parse_quota_reset_hint` (ISO-8601, relative duration, clock time `"try again at 1:13 PM"`, `"resets 3:17 PM on 4 Nov"`).
- Kiểm thử `agy_command_args` & `validate_command_options` cho khớp 100% nhánh `commandPermissions` trong `contract-v2.json`.

#### Task 1B: Suspended-Job Child Spawn, Win32 Process Tree & Headless Runner (`codex` / `gpt-6.1-sol`)

**Files owned:**
- `native-slint/src/win_pty.rs` (chỉ thêm `spawn_piped_in_job`, không phá `OwnedPty`/`JobGuard`)
- `native-slint/src/core/process.rs`
- `native-slint/src/core/runner.rs`

**Interfaces:**
- Consumes: `crate::core::adapters::{AgentAdapter, HeadlessInput, LineParser, with_metadata, configured_model, is_auto_model}`, `crate::core::token_meter::create_qoder_meter`, `crate::win_pty::JobGuard`
- Produces:
  - `win_pty::spawn_piped_in_job(cmd, args, cwd, env_overrides, stdin_bytes)` → `io::Result<JobPipedChild>` (`CREATE_SUSPENDED | CREATE_NO_WINDOW | CREATE_UNICODE_ENVIRONMENT`, `AssignProcessToJobObject` trước `ResumeThread`, thất bại ở `assign` là kill + fail-closed J5).
  - `process.rs`: `is_alive(pid: u32) -> bool`, `process_image(pid: u32) -> Option<String>`, `kill_tree(pid: u32) -> Result<(), FleetError>`, `cleanup_process_tree(root_pid: u32, started_at_ms: u64) -> Result<(), FleetError>` (dùng Win32 `CreateToolhelp32Snapshot` + `GetProcessTimes`, chỉ kill con cháu có creation time ≥ `started_at_ms`).
  - `runner.rs`: `RunAttemptInput`, `RunOutcome`, `run_attempt(input: RunAttemptInput) -> RunOutcome`:
    - Ghi `brief_file`, tạo `.fleet-tmp/{tmp,npm-cache,vite-cache}` + `PWD`, kiểm tra giới hạn 30.000 ký tự dòng lệnh Windows.
    - Chạy watchdogs: `total_ms` (kèm cảnh báo ở `80%`: `warning { code: "timeout_approaching", remainingMs, text }`), `idle_ms` (reset theo line flush), `network_ms` (`NETWORK_COMMAND` cho `command` chưa có `exitCode` hoặc shell `tool`; chỉ bị huỷ bởi `PROGRESS_KINDS`).
    - **Qoder auto-fallback retry:** tối đa 2 lần thử lại nếu model yêu cầu không phải `auto` nhưng CLI báo `model: "auto"`; phát warning `model_mismatch`, kill sớm và thử lại; hết lượt thì phát error `agent` và exit 1.
    - Xử lý `usageIds` dedup + `attributionOnly` + `cumulative`, drain pipe 2s khi process thoát, dọn con cháu `opencode` qua `cleanup_process_tree`, và chạy `checkCmd` qua `cmd.exe /d /s /c "..."` (20k buffer, giữ nguyên `last_error_category` nếu agent đã báo lỗi trước đó).

**Acceptance tests (embedded in `process.rs` & `runner.rs`):**
- `cleanup_process_tree` tìm & kill đúng grandchild tách launcher trong test, KHÔNG chạm process anh/em cùng tên hoặc sinh trước `started_at_ms`.
- Watchdog tests (tương đương `test/server/runner.test.ts`): `curl`/`wget`/`iwr`/`irm` treo bị `network_ms` cắt kèm thông điệp `"Lệnh mạng không phản hồi sau ... phút"`; `PROGRESS_KINDS` huỷ timer còn `usage` không huỷ; 80% warning phát ra; idle & total timeout kill sạch cây; Qoder fallback `"auto"` thử lại rồi lỗi; `checkCmd` chạy dù trước đó exit 0 + `permission` error không bị `check` pass xoá mất.

#### Task 1C: Store Extensions, Token Meter, Usage Recorder, Models & Quota Sampler (`opencode` / `deepseek-v4.1-flash`)

**Files owned:**
- `native-slint/src/core/store.rs` (chỉ thêm `replace_model_usage_tokens`, `quota_samples`, `task_reviews`, `bench_scores` CRUD — giữ nguyên các method P3 hiện có)
- `native-slint/src/core/token_meter.rs`
- `native-slint/src/core/usage.rs`
- `native-slint/src/core/quota.rs`

**Interfaces:**
- Produces:
  - `store.rs`: `replace_model_usage_tokens`, `add_quota_sample`, `list_quota_samples`, `upsert_task_review`, `get_task_review`, `list_task_reviews`, `delete_task_review`, `add_bench_score`, `add_bench_scores`, `list_bench_scores`, `delete_bench_score`.
  - `token_meter.rs`: `count_tokens(text: &str) -> Option<u64>`, `create_qoder_meter(brief: &str) -> Box<dyn FnMut(&str) -> Vec<Value> + Send>`.
  - `usage.rs`:
    - `UsageRecorder` (`new`, `record(&mut self, event: &Value, ts: u64, on_row: &mut dyn FnMut(RunModelUsage))`, `finalize`, `observed_reported_models`).
    - `read_model_prefs`, `update_model_pref`, `read_model_catalog`, `apply_model_catalog`.
    - `codex_default_model`, `codex_cached_models`, `dsh_default_model`, `list_agent_models` (với cache 24h & OpenCode descendant cleanup).
    - `reasoning_options_with_bin(agent, bin, model)` (bổ sung nhánh probe **AGY `/effort` read-only** kèm cache 24h vào logic hiện có từ P3!).
    - `calibrated_rates`, `effective_rate`, `local_day(ts_ms)`.
  - `quota.rs`: `codex_quota_data`, `codex_status`, `agy_version`, `supports_agy_reports`, `agy_status_reports`, `read_codex_rollout`, `build_quota_samples` (kèm parser tối giản `5h`/`week` cho stdout Codex/AGY phục vụ `quotaSnapshot`).

**Acceptance tests:**
- `store.rs`: roundtrip `upsert_task_review` (giữ `id` khi update cùng `(runId, reviewer)`), `add_bench_scores` rollback nguyên khối nếu item sai, `quota_samples` query theo `sinceMs`.
- `token_meter.rs`: `count_tokens("") == Some(0)`, `> 2_000_000 == None`, fixture `qodercli/success.stdout.txt` đo đủ `measured` + `attributionOnly` + dedup lặp dòng + brief tính đúng 1 lần.
- `usage.rs`: `UsageRecorder` Qoder alias (`qfmodel` chờ model thật, phân phối `result_credits`, quy đổi `creditSource: "converted"`).
- `quota.rs`: đọc `server/adapters/__fixtures__/codex/rollout-sample.jsonl`, `agy/print-usage-1.5.8.txt`, test `build_quota_samples` loại đúng `reset` / `negative` / `outlier` (≥ 3× median lịch sử).

#### Task 1D: Model Prices, Eval & Usage Report Engine, Takeover/Dashboard PTY Manager (`qodercli` hoặc `codex`)

**Files owned:**
- `native-slint/src/core/prices.rs`
- `native-slint/src/core/eval.rs`
- `native-slint/src/core/pty_manager.rs`

**Interfaces:**
- Produces:
  - `prices.rs`: `empty_prices`, `default_prices` (từ `include_str!("../../../../shared/model-prices.json")`), `load_prices(&CorePaths)`, `save_prices(&CorePaths, &Value)` (atomic write + rename), `validate_model_prices(&Value) -> Result<ModelPrices, FleetError>`.
  - `eval.rs`: `canonical_model`, `resolve_market_price`, `estimate_cost`, `estimate_market_cost`, `tokens_per_second`, `rank_score`, `compute_eval(store, &prices, days, category, all, now_ms)`, `compute_eval_detail(store, &prices, agent, provider, model, days, category, now_ms)`, `compute_usage_report(store, &prices, days, now_ms)`.
  - `pty_manager.rs`:
    - `PtyTarget { pub cmd: String, pub args: Vec<String>, pub cwd: String, pub env: Vec<(String, String)> }`
    - `PtyManager` (1 `OwnedPty`/taskId, replay buffer `200 * 1024` bytes khởi đầu `\x1b[0m\x1b[49m`, `open_or_attach`, `subscribe`, `write`, `resize`, `kill`, `kill_all`).
    - `DashboardTerminals` (`DEFAULT_MAX_SESSIONS = 8`, `DEFAULT_UNCLAIMED_TTL_MS = 60_000`, `DEFAULT_RECONNECT_GRACE_MS = 300_000`, `create`, `attach`, `detach`, `delete`, `list`, `close_for_task`, `close_all`, `term-<24 hex>` IDs).

**Acceptance tests:**
- `prices.rs`: test `validate_model_prices` từ chối số âm, cycle `equivalentOf`, alias trùng, thiếu `USD` / toàn weight 0; kiểm giữ `0` ≠ `null`.
- `eval.rs`: tái tạo kịch bản `m-priced` + `m-unpriced` + `agy` missing + `fake` zero trong `scripts/renew-contract-v2.mts` §4 và đối chiếu `EvalResponse` + `EvalDetail` + `UsageReport` từng field `null` vs `0`.
- `pty_manager.rs`: spawn `node test/fixtures/renew/pty-echo.mjs` qua `OwnedPty`, kiểm replay buffer khi detach/reattach WS, `resize`, `kill_all` sạch PID.

---

### Wave 2 (Tích hợp Core — Leader điều phối 2 task không đụng nhau)

#### Task 2A: Nối `TaskService` (`native-slint/src/core/service.rs`)

**Files owned:** `native-slint/src/core/service.rs`
- Nối `TaskService::execute_run` sang `adapters::get_adapter` + `runner::run_attempt` + `usage::UsageRecorder` + `apply_model_arg` / `apply_reasoning_arg` + `agy_command_args` / `dsh_command_args` + `time budget` & hướng dẫn sandbox DSH (`!has_dsh_full_access`).
- Kiểm tra `verify_model`, `verify_reasoning` (kèm `dsh_default_model` & `AGY /effort`), `list_agents` dùng `detect` thật, `owns_pid` dùng `process::process_image` + `dsh` host basename.
- Thực thi `model_display_summary` → phát `warning { code: "model_mismatch" }`; `reconcile_worktree_on_finish` → cập nhật `actual_branch` / `branch_warning` / `wip_committed`.
- Thực thi `worktree_guards` trước `retry`, `merge`, `discard` (kể cả `pty_manager.kill` + `dashboard_terminals.close_for_task`).
- Thêm timer `retryOnQuota` (`quotaResetAt <= now + 12h`, tự gọi `retry` với note `"Tự động chạy lại sau khi reset hạn mức"` và huỷ timer khi `stop`/`merge`/`discard`/`retry`/`close`).
- Thêm background `sample_quota` sau run kết thúc hợp lệ + `settle_quota_samples()` trong `close()`.

#### Task 2B: Nối `HttpServer` & `agent_fleet_core.rs` (`http_server.rs`, `bin/agent_fleet_core.rs`)

**Files owned:** `native-slint/src/core/http_server.rs`, `native-slint/src/bin/agent_fleet_core.rs`
- Cài đặt đầy đủ các route HTTP & WebSocket tương thích Node v2 (`server/api.ts`, `server/eval-api.ts`, `server/usage-report-api.ts`, `server/dashboard.ts` terminal routes):
  - `GET /api/agents` (detect thật), `GET /api/agents/:id/models?refresh=`, `PATCH /api/agents/:id/models/:model`, `GET /api/agents/:id/reasoning?model=`
  - `GET/PUT /api/model-prices`
  - `POST /api/tasks/:id/review`, `GET /api/tasks/:id/reviews`, `GET /api/reviews?model=`, `DELETE /api/reviews/:id`
  - `GET/POST /api/bench-scores`, `POST /api/bench-scores/import`, `DELETE /api/bench-scores/:id`
  - `GET /api/eval`, `GET /api/eval/model`, `GET /api/usage-report`
  - `POST /api/terminal-sessions`, `DELETE /api/terminal-sessions/:id`, `GET /api/dashboard` (trả `terminalSessions` đang sống + trạng thái tối thiểu hợp lệ cho v2 contract)
  - `WS /ws/pty?taskId=&cols=&rows=` (cổng trạng thái → `1008`, `create_pty_resolver`, `{t:'in'|'resize'}`, `{t:'out'|'exit'}`)
  - `WS /ws/terminal?sessionId=&cols=&rows=` (attach, replay buffer, detach chỉ bắt `graceTimer`, id lạ/hết hạn → `{t:'exit',code:1}` + `1008`)
- Thứ tự đóng server trong `agent_fleet_core.rs`: ngắt WS → `pty_manager.kill_all()` → `dashboard_terminals.close_all()` → `service.close()` → `store`.

---

### Wave 3 (Parity Gate G2, Live Safe Smoke & Đóng gói `0.4.0` — Leader thực thi & kiểm chứng)

1. Mở rộng `scripts/renew-contract-v2.mts` + `test/renew/contract-v2.test.ts` hỗ trợ `captureContractV2('node' | 'rust')`: chạy chính `agent-fleet-core.exe` kiểm chứng các nhánh 1–6 (`commandPermissions`, `lifecycleAndTakeover` `/ws/pty`, `recovery`, `evalReviewBenchPrices`, `agentsModelsSettings`, `terminalSessions` `/ws/terminal`) khớp 100% [`contract-v2.json`](../../../test/fixtures/renew/contract-v2.json) (nhánh 7 `dbMaintenance` CLI `--repair-db` kiểm riêng cho Node trong P4 và sẽ nối Rust ở P6). Không sửa `contract-v2.json`.
2. Thêm test chứng minh P4 crash/hang/real-adapter lifecycle: giả lập các kịch bản lỗi `codex`/`qodercli`/`agy`/`opencode`/`dsh`, kiểm diệt cây tiến trình khi `stop`/crash và không gửi lại prompt khi `recover()`.
3. Kiểm thử an toàn chỉ-đọc với các CLI agent đã cài trên máy (chỉ đọc version/models/`/effort` qua `agent-fleet-core.exe`, **không** gửi prompt tiêu tốn quota và **không** sửa config tài khoản).
4. Nâng phiên bản `native-slint/Cargo.toml` lên `0.4.0`, chạy toàn bộ check:
   - `$env:CARGO_TARGET_DIR = "C:\TOOL\agent-fleet-upgrade\.tmp\rust-target"`
   - `powershell -ExecutionPolicy Bypass -File scripts/slint-preview.ps1 -Action test`
   - `powershell -ExecutionPolicy Bypass -File scripts/package-slint.ps1` → tạo `dist/AgentFleetSlint-0.4.0/`
   - `npx tsc --noEmit`
   - `npx vitest run test/renew/contract.test.ts test/renew/contract-v2.test.ts --maxWorkers=1 --testTimeout=60000`
   - `.\dist\AgentFleetSlint-0.4.0\AgentFleetSlint.exe --local-pty-smoke | Out-String`
   - `npx tsx scripts/slint-smoke.mts dist/AgentFleetSlint-0.4.0/AgentFleetSlint.exe`
5. Viết [`docs/releases/slint-0.4.0.md`](../../releases/slint-0.4.0.md), cập nhật [`docs/renew/README.md`](../../renew/README.md), trạng thái trong [`2026-11-14-agent-fleet-renew-rust-slint.md`](2026-11-14-agent-fleet-renew-rust-slint.md) và [`docs/README.md`](../../README.md), chạy `graphify update .`.
