# P0 — Inventory parity thực tế (Agent Fleet 2.7.39)

Ngày lập: 14/11/2026. Phạm vi: **một file duy nhất** `docs/renew/p0-parity-inventory.md`.

Nguồn đối chiếu: source trong working tree tại thời điểm lập báo cáo.

- `package.json` → `"version": "2.7.39"`.
- `git log -1` → `491fcda feat(ui): redesign warm paper preset… (v2.7.35)`; HEAD **cũ hơn** working tree.
- `git status --porcelain` có nhiều thay đổi chưa commit ở `server/*`, `cli/*`, `web/*`, `desktop/*`,
  `plugins/dsh-chat/*`, `test/*`, và các file chưa track: `native-slint/`, `scripts/package-slint.ps1`,
  `scripts/slint-preview.ps1`, `scripts/slint-smoke.mts`, `scripts/qoder-thinking-smoke.mts`,
  `server/adapters/__fixtures__/qodercli/thinking-1.1.86.json`, `test/fixtures/renew-agent.mjs`,
  `docs/releases/2.7.36–2.7.39.md`, `docs/superpowers/plans/2026-11-14-*.md`.

Mọi số liệu/kết luận dưới đây lấy từ **đọc source**, không chạy test, không chạy agent, không đọc
nội dung file bí mật (`.env`, token, credentials). Những gì chưa xác minh được ghi ở mục 11.

Quy ước: tên symbol/định danh giữ nguyên tiếng Anh; diễn giải bằng tiếng Việt.

---

## 1. Bề mặt UI bắt buộc và endpoint tương ứng

### 1.1 Shell và các trang

`web/src/ui/Workspace.tsx` — nav `NAV` (dòng 27–36), `View`:
`dashboard | agents | terminal | tasks | compare | usage | guide | tool | connections`.

| Trang trong nav | View id | Component |
| --- | --- | --- |
| Dashboard | `dashboard` | `web/src/ui/Dashboard.tsx` |
| Agent CLI | `agents` | `web/src/ui/AgentsPage.tsx` (+ `ToolDetail.tsx` cho `tool`) |
| Terminal | `terminal` | `web/src/ui/Terminal.tsx`, `web/src/components/TerminalPanel.tsx` |
| Jobs | `tasks` | `web/src/ui/Jobs.tsx`, `web/src/components/TaskActions.tsx`, `TaskComposer.tsx` |
| Evaluate (Đánh giá) | `compare` | `web/src/ui/Compare.tsx`, `web/src/ui/Eval.tsx`, `PriceEditor.tsx`, `ModelManager.tsx` |
| Resources & usage | `usage` | `web/src/ui/Resources.tsx`, `TokenTab.tsx`, `usage-report.ts` |
| Leader guide | `guide` | `web/src/ui/Guide.tsx` |
| Connected tools | `connections` | `web/src/ui/Connections.tsx` |

Không có trang "Settings" riêng: theme/ngôn ngữ/giao diện nằm trong `web/src/ui/AppearanceMenu.tsx`
(header), `web/src/theme.ts`, `web/src/ui/language.tsx`, `web/src/appearance.ts`.

### 1.2 Bản đồ endpoint HTTP (server thật)

Tất cả đăng ký trong `server/api.ts` (`buildServer`, dòng 110–428) và các module
`server/dashboard.ts` (`registerDashboardRoutes`), `server/eval-api.ts` (`registerEvalRoutes`),
`server/usage-report-api.ts` (`registerUsageReportRoutes`).

| Method | Path | Handler / nguồn |
| --- | --- | --- |
| GET | `/api/health` | `server/api.ts:234` — công khai, trả `{ ok, service:'agent-fleet', instanceId }` |
| GET | `/auth?token=` | `server/api.ts:346` — set `fleet_token` HttpOnly, redirect 302 `/` |
| GET | `/api/plans` | `server/api.ts:246` → `store.listPlans()` |
| POST | `/api/plans` | `server/api.ts:273` → `service.createPlan` |
| POST | `/api/repositories/validate` | `server/api.ts:260` → `validateRepository` |
| POST | `/api/tasks` | `server/api.ts:277` → `service.run` |
| GET | `/api/tasks` | `server/api.ts:281` → `store.listTasks({ planId, status })` |
| GET | `/api/tasks/file-counts` | `server/api.ts:285` → `FileCounts.collect()` (`server/file-counts.ts`) |
| GET | `/api/tasks/:id` | `server/api.ts:286` → `service.result` (**có** git/worktree) |
| GET | `/api/tasks/:id/summary` | `server/api.ts:288` → `{ task }` (đọc nhẹ, không git) |
| GET | `/api/tasks/:id/runs` | `server/api.ts:290` → `store.listRuns({ taskId })` |
| GET | `/api/tasks/:id/diff` | `server/api.ts:300` → `fileCounts.diff` hoặc `filesSnapshot` |
| GET | `/api/tasks/:id/model-usage` | `server/api.ts:247` → `store.listModelUsage({ taskId })` |
| POST | `/api/tasks/:id/retry` | `server/api.ts:308–312` → `service.retry` |
| POST | `/api/tasks/:id/continue` | cùng vòng lặp `for (const action of ['retry','continue'])` → **cùng handler `service.retry`** |
| POST | `/api/tasks/:id/stop` | `server/api.ts:314–321` → `service.stop`, trả 204 |
| POST | `/api/tasks/:id/takeover` | cùng loop → `service.takeOver`, 204 |
| POST | `/api/tasks/:id/done` | cùng loop → `service.markDone`, 204 |
| POST | `/api/tasks/:id/discard` | cùng loop → `service.discard`, 204 |
| POST | `/api/tasks/:id/merge` | `server/api.ts:322` → `service.merge({ force })` |
| POST | `/api/wait` | `server/api.ts:327` → `service.wait(ids, timeoutMs)` |
| GET | `/api/runs` | `server/api.ts:289` → `store.listRuns()` |
| GET | `/api/runs/:id/events` | `server/api.ts:294` → `store.readEvents(runId, { afterSeq, tail })` |
| GET | `/api/model-usage?taskIds=a,b` | `server/api.ts:252` → `summarizeTaskUsage` |
| GET | `/api/agents` | `server/api.ts:331` → `getAdapter(id).detect(cfg)` + `maxParallel` |
| GET | `/api/stats?repo&sinceDays` | `server/api.ts:339` → `computeStats` (`server/stats.ts`) |
| GET | `/api/observability?planId` | `server/api.ts:263` → `Observability.snapshot` |
| GET | `/api/leader-guide` | `server/api.ts:238` → `leaderGuide(port, instanceId)` |
| GET | `/api/connections` | `server/api.ts:237` → `ConnectionRegistry.list()` |
| POST | `/api/shutdown` | `server/api.ts:242` → `shutdown()` sau khi trả 202 |
| GET | `/api/agents/:id/models?refresh=0|1` | `server/api.ts:207` → `listAgentModels` + `readModelPrefs` |
| GET | `/api/agents/:id/reasoning?model=` | `server/api.ts:210` → `reasoningOptions` |
| PATCH | `/api/agents/:id/models/:model` | `server/api.ts:218` → `updateModelPref` |
| GET | `/api/dashboard` | `server/dashboard.ts:604` → `DashboardSnapshot` |
| POST | `/api/dashboard/check` | `server/dashboard.ts:610` → `performCheck` (probe CLI thật) |
| POST | `/api/terminal-sessions` | `server/dashboard.ts:625` → `DashboardTerminals.create` |
| DELETE | `/api/terminal-sessions/:id` | `server/dashboard.ts:643` → `terminals.close`, 204 |
| GET | `/api/tasks/:id/reviews` | `server/eval-api.ts:117` |
| POST | `/api/tasks/:id/review` | `server/eval-api.ts:89` → `upsertTaskReview` |
| GET | `/api/reviews?model=` | `server/eval-api.ts:122` |
| DELETE | `/api/reviews/:id` | `server/eval-api.ts:131` |
| GET | `/api/bench-scores?model=` | `server/eval-api.ts:138` |
| POST | `/api/bench-scores` | `server/eval-api.ts:136` |
| POST | `/api/bench-scores/import` | `server/eval-api.ts:147` (mảng ≤ 1000, all-or-nothing) |
| DELETE | `/api/bench-scores/:id` | `server/eval-api.ts:155` |
| GET | `/api/model-prices` | `server/eval-api.ts:160` → `loadPrices()` |
| PUT | `/api/model-prices` | `server/eval-api.ts:162` → `savePrices` (atomic rename) |
| GET | `/api/eval?days&category&all` | `server/eval-api.ts:167` → `computeEval` |
| GET | `/api/eval/model?agent&provider&model&days&category` | `server/eval-api.ts:172` → `computeEvalDetail` |
| GET | `/api/usage-report?days` | `server/usage-report-api.ts:8` → `computeUsageReport` |
| WS | `/ws` | `server/api.ts:350` — bus `BusMsg` JSON |
| WS | `/ws/pty?taskId&cols&rows` | `server/api.ts:360` — PTY theo task |
| WS | `/ws/terminal?sessionId&cols&rows` | `server/dashboard.ts:649` — PTY theo dashboard session |
| GET | `*` (static) | `server/api.ts:417–427` — `web/dist`, fallback `index.html` |

Web client HTTP: `web/src/api.ts` (`api.*`). Đáng chú ý:

- `api.taskFileCounts()` (`web/src/api.ts:149`) và `api.usageSummaries()` (`:146`) là endpoint gộp cho Jobs list.
- `web/src/cli-workspace.ts:138` gọi `/api/dashboard`; `:144` gọi `/api/dashboard/check`;
  `:249` gọi `POST /api/terminal-sessions`; `:261` gọi `DELETE /api/terminal-sessions/:id`.
- Terminal takeover trong Jobs dùng `/ws/pty?taskId=` — `web/src/components/TerminalPanel.tsx:106`
  (`socketPath ?? (taskId ? \`/ws/pty?taskId=…\` : null)`); dashboard terminal truyền `socketPath`
  riêng cho `/ws/terminal`.

### 1.3 Xác thực, Host/Origin và nội dung request

`server/api.ts:129–157`:

- Mọi `/api/**` và `/ws*` cần `x-fleet-token`, cookie `fleet_token`, hoặc `?token=` **chỉ** cho `/ws*`
  (dòng 144–148). Sai → 401 `{error:'unauthorized'}`.
- `/api/health` GET là ngoại lệ công khai (dòng 134).
- Host phải là `127.0.0.1:<port>` hoặc `localhost:<port>`; `Origin` nếu có phải cùng origin, nếu không → 403.
- Mutation bằng **cookie** phải có `content-type: application/json`, nếu không → 415 (dòng 152–155).
- Token dùng `timingSafeEqual`; phiên bản `instanceId` là `randomUUID()` mỗi lần `buildServer` (dòng 115).

Header client do CLI gửi (`cli/client.ts:273–280`): `x-fleet-token`, `x-fleet-client-tool`,
`x-fleet-client-name`, `x-fleet-client-pid`, `x-fleet-client-cwd`, `x-fleet-client-cmd`.
`detectClientTool` (`cli/client.ts:206`) phân loại theo biến môi trường `FLEET_CLIENT_TOOL` rồi
`ANTIGRAVITY_*`/`CODEX_*`/`QODER_*`/`OPENCODE*`/`CLAUDECODE*`, mặc định `powershell`.
`x-fleet-client-tool` quyết định `reviewer` của review (`server/eval-api.ts:113`, `reviewerOf`).

### 1.4 Bảng lỗi

`FleetError` (`server/service.ts:28`) map mã → HTTP tại `server/api.ts:161`:
`not_found` 404, `bad_request` 400, `agent_unavailable` 409, `conflict` 409, `invalid_state` 409.
AJV 400 → `{error:'bad_request'}`. Lỗi CSDL → 503 `{error:'db_corrupt'}` kèm hướng dẫn
`node server/main.js --repair-db` (`server/api.ts:168–170`). Còn lại 500 `internal_error`.

### 1.5 Bus event (WS `/ws`)

`shared/types.ts:32–37` — `BusMsg`:
`{type:'event', taskId, stored}` | `{type:'modelUsage', taskId, row}` | `{type:'task', task}` |
`{type:'run', run}` | `{type:'plan', plan}`.
`StoredEvent = { runId, seq, ts, event: FleetEvent }` (`shared/types.ts:20`).
`FleetEvent` union: `message | command | file_edit | tool | usage | model | session | error | raw | status | check`
(`shared/types.ts:8–19`).
Client validate từng frame trước khi nhận (`web/src/ws.ts:10–34`) và reconnect backoff
`min(5000, 500*2^attempt)` (`web/src/ws.ts:87–89`).
`web/src/store.ts:622–623` đọc bù bằng `afterSeq` (catch-up) hoặc `tail=4000`.

---

## 2. CLI `fleet` bắt buộc và hành vi

Entry point thật: `package.json` `"bin": { "fleet": "cli/fleet-bin.cjs" }`; shim spawn `tsx cli/fleet.ts`
(`cli/fleet-bin.cjs`), `process.exit(result.status ?? 1)`.

`cli/fleet.ts` (+ `cli/eval.ts`) đăng ký:

| Lệnh | Endpoint | Ghi chú |
| --- | --- | --- |
| `fleet plan create <name> --repo <path> [--base]` | `POST /api/plans` | in `plan.id` |
| `fleet plan list` | `GET /api/plans` | |
| `fleet run --plan --agent --title (--brief FILE \| --brief-text TEXT) [--check] [--model] [--thinking] [--command-policy] [--allow-command]` | `POST /api/tasks` | `--brief` và `--brief-text` loại trừ nhau; `--thinking default` → `reasoningEffort: null` |
| `fleet wait <ids...> [--timeout 30m]` | `POST /api/wait` | `duration()` nhận `30m/90s/2h`; exit 1 nếu `!successfulResult` |
| `fleet result <id>` | `GET /api/tasks/:id` | in `taskLine`, `finalMessage`, `runDiagnostic`, files |
| `fleet log <id> [--tail 50] [--follow]` | `GET /api/tasks/:id/runs` + `GET /api/runs/:id/events` | follow poll 200 ms, đọc status trước rồi drain event |
| `fleet diff <id> [--stat]` | `GET /api/tasks/:id/diff` | |
| `fleet retry <id> --note (--agent --model --thinking --command-policy --allow-command --no-session)` | `POST /api/tasks/:id/retry` | |
| `fleet continue <id> …` | `POST /api/tasks/:id/continue` | **cùng code path với retry** (khác mô tả) |
| `fleet stop <id>` / `fleet discard <id>` | `POST /api/tasks/:id/stop` \| `/discard` | in `<id>  interrupted` / `discarded` |
| `fleet merge <id> [--force]` | `POST /api/tasks/:id/merge` | exit 1 khi `result.ok === false` |
| `fleet list [--plan] [--status]` | `GET /api/tasks` (+ `…/runs` cho human) | |
| `fleet doctor` | `GET /api/agents` | |
| `fleet connection` | `GET /api/plans` (để xác thực) | in `url`, `instanceId`, `pinned`, `tokenSource` |
| `fleet db check\|backup\|repair --yes` | offline, `server/db-maintenance.ts` | `repair` từ chối khi server còn sống |
| `fleet ui` | `/auth?token=` qua `cmd /c start` | |
| `fleet server` / `fleet server stop` | import `server/main.js` / `stopServer()` | |
| `fleet review <taskId> --verdict … [--score 0-10] [--defects] [--category] [--note] [--run]` | `POST /api/tasks/:id/review` | `cli/eval.ts:34` |
| `fleet reviews [--model]` | `GET /api/reviews` | |
| `fleet bench add/import/list` | `POST /api/bench-scores` \| `/import` \| `GET` | `cli/eval.ts:51–72` |

- Cờ toàn cục `--json` (`cli/fleet.ts:15`) — in JSON thô thay vì bản human.
- Exit code: `0` thành công; `1` cho `ApiError`/lỗi khác (`cli/fleet.ts:296–302`), `wait` có run không
  thành công (`:119`), `merge` bị từ chối (`:197`), `db check`/`db repair` hỏng (`:240`, `:273`), và
  `db repair` thiếu `--yes` (`:259`).
- Không có lệnh CLI cho `takeover` và `done`: hai route này chỉ có trên HTTP/UI.

Kết nối và ghim instance — `cli/client.ts`:
`pinnedServer()` chỉ nhận `http://127.0.0.1:<port>/` (`FLEET_SERVER_URL`); `configuredServerUrl()`
fallback `http://127.0.0.1:${loadConfig().port}`. `probeHealth` chỉ coi là "server của mình" khi
`{ok:true, service:'agent-fleet'}`. `assertInstance` so `FLEET_SERVER_INSTANCE` với `instanceId`,
lệch → `instanceMismatchMessage`. `ensureServer()` tự spawn `server/main.js` (hoặc tsx) detached nếu
chưa có. `TokenMismatchError` chẩn đoán AppData bị MSIX ảo hoá (`detectTokenMismatch`).
`tokenFilePath()` = `FLEET_TOKEN_FILE` hoặc `<dataDir>/token`.

---

## 3. Dữ liệu: SQLite, JSONL, config/preferences, giá, review

### 3.1 Vị trí dữ liệu

`server/paths.ts`:

- `dataDir()` = `process.env.FLEET_DATA_DIR` hoặc `%LOCALAPPDATA%\agent-fleet` (dòng 9–15).
- DB: `<dataDir>\fleet.db` (`files.db`).
- Log JSONL: `<dataDir>\logs\<runId>.jsonl` (`files.log`).
- Brief: `<dataDir>\briefs\<runId>.md` (`files.brief`).
- Worktree: `<dataDir>\worktrees\<repoName>\<taskId>` (`files.worktree`, `repoName = basename(plan.repoPath)`).
- Token: `<dataDir>\token` (`files.token`). **Không đọc/in nội dung.**
- Config: `<dataDir>\fleet.config.json` (`files.config`).
- Thư mục desktop mặc định: `%LOCALAPPDATA%\AgentFleetDesktop` (`desktop/Program.cs:17`,
  override `--data-dir` hoặc `FLEET_DESKTOP_DATA_DIR`).

Các file khác trong `dataDir` (theo source đọc/ghi):

| File | Module | Nội dung |
| --- | --- | --- |
| `model-prices.json` | `server/model-prices.ts:21` (`pricesPath`) | giá model + credit + `rankWeights` |
| `model-catalog.json` | `server/model-catalog.ts:10` (`MODEL_CATALOG_FILE`) | `pinned`, `hidden`, `rates` per agent + catalog |
| `dashboard-checks.json` | `server/dashboard.ts:545` | cache `DashboardCheck` (`version:1`) |
| `observability.json` | `server/observability.ts:384` | `{version:1, history, runs[]}` |
| `resources.json` | desktop ghi, server đọc `server/observability.ts:322` | telemetry cây tiến trình desktop |
| `server.pid` | `server/main.ts:121`, `cli/client.ts:130` | pid server |
| `startup-error.json` | `server/startup-report.ts` | lỗi khởi động đã redact |
| `backups\` | `server/db-maintenance.ts` | backup DB |
| `status-workspaces\<agent>\` | `server/reasoning.ts:78` | cwd cho probe AGY `/effort` |
| `terminal-workspaces\<agent>\` | `server/dashboard.ts:460` | cwd terminal source `workspace` |
| `briefs\npm-cache` | `server/adapters/codex.ts:86` | cache npm riêng cho Codex |

Desktop: `%LOCALAPPDATA%\AgentFleetDesktop\desktop-settings.json` (`desktop/DesktopPreferences.cs:16,74`).

### 3.2 Schema SQLite thật

`server/store.ts:104–220` — `new Store(dbPath)` chạy `CREATE TABLE IF NOT EXISTS`. PRAGMA:
`journal_mode = WAL`, `busy_timeout = 5000` (dòng 102–103).

Bảng và cột (đúng theo DDL):

1. `plans` — `id` PK, `name`, `slug`, `repoPath`, `baseBranch`, `createdAt`.
2. `tasks` — `id` PK, `planId`, `title`, `agent`, `status`, `branch`, `worktreePath`, `checkCmd`
   (nullable), `createdAt`, `finishedAt`, `filesSnapshot` (TEXT, JSON), `filesSnapshotAt`.
3. `runs` — `id` PK, `taskId`, `attempt`, `agent`, `brief`, `note`, `status`, `pid`, `exitCode`,
   `startedAt`, `endedAt`, `durationMs`, `checkPassed` (INTEGER 0/1), `inputTokens`, `outputTokens`,
   `costUsd` (REAL), `finalMessage`, `errorCategory`, `sessionId`, `commandPolicy`, `allowedCommands`;
   `model` và `reasoningEffort` được thêm bằng migration cộng dồn ở mục 3.3.
4. `run_model_usage` — PK `(runId, model)`; `taskId`, `agent`, `model`, `provider`, `day` (chuỗi `YYYY-MM-DD`
   giờ máy — `usageDay`, `server/usage-recorder.ts:15`), `inputTokens`, `cachedInputTokens`,
   `outputTokens`, `reasoningTokens`, `tokenSource` (`reported|measured`), `credits` (REAL), `billable`,
   `creditSource` (`reported|converted`), `updatedAt`.
5. `quota_samples` — `id` PK (uuid), `runId`, `agent`, `model`, `"group"`, `"window"`, `beforeUsedPct`,
   `afterUsedPct`, `deltaPct`, `tokens`, `beforeAt`, `afterAt`, `resetAt`, `excluded`, `reason`.
6. `task_reviews` — `id` PK (`rv-<uuid>`), `taskId`, `runId`, `agent`, `model`, `provider`, `score` (REAL 0–10),
   `defects` (INTEGER DEFAULT 0), `verdict` (`pass|partial|fail`), `category`, `note`, `reviewer`, `createdAt`.
7. `bench_scores` — `id` PK (`bs-<uuid>`), `model`, `agent`, `provider`, `benchmark`, `score` (REAL),
   `scale`, `source` (`local|web`), `url`, `evaluator`, `taskId`, `note`, `measuredAt`.

Index: `idx_tasks_planId`, `idx_tasks_status`, `idx_runs_taskId(taskId,attempt)`, `idx_runs_status`,
`idx_task_reviews_run_reviewer` **UNIQUE (runId, reviewer)**, `idx_task_reviews_taskId`,
`idx_bench_scores_model` (dòng 213–219).

### 3.3 Migration và `user_version`

`server/store.ts:221–242`:

- Migration cộng dồn theo `PRAGMA table_info`, có điều kiện cột:
  `runs.commandPolicy` (`TEXT NOT NULL DEFAULT 'ask'`), `runs.allowedCommands` (`TEXT NOT NULL DEFAULT '[]'`),
  `runs.model`, `runs.reasoningEffort`, `tasks.filesSnapshot`, `tasks.filesSnapshotAt`.
- `PRAGMA user_version`:
  - `version < 1` → `backfillModelUsage(this)` rồi `PRAGMA user_version = 1` (`server/usage-backfill.ts`).
  - `version < 2` → trong `BEGIN IMMEDIATE` … `COMMIT` (rollback khi lỗi) chạy
    `repairLegacyInputTokens(this)` rồi `PRAGMA user_version = 2` (`server/usage-input-repair.ts`).
- Vậy **user_version hiện tại = 2**. Không có bảng `schema_migrations`.

Hệ quả cho Rust: đọc/ghi phải chấp nhận DB `user_version` 0/1/2 và các cột thiếu ở bản cũ
(`runs.model`, `runs.reasoningEffort`, `tasks.filesSnapshot*`), vì migration là cộng dồn chứ không tạo lại bảng.

### 3.4 JSONL event log

`server/store.ts:599–664`:

- `appendEvent(runId, event)` ghi 1 dòng `JSON.stringify({runId, seq, ts, event}) + "\n"` bằng
  `appendFileSync`, cấp `seq` từ `nextSeqByRun` (seed bằng `lastSeqInFile`).
- Đọc: `readEvents(runId, {afterSeq, tail})`; `tail > 0` dùng `readTailEvents` đọc ngược theo block 64 KiB.
- Dòng bị cắt (torn) bị **bỏ qua** chứ không throw; không có fsync/rotation.
- `Observability` seed model/usage thiếu từ các dòng `raw` **mỗi run một lần** (`server/observability.ts:261`).

### 3.5 Config, preferences

`fleet.config.json` (`server/config.ts`):

| Key | Mặc định | Nguồn |
| --- | --- | --- |
| `port` | `4500` | `DEFAULT_PORT` (:29) |
| `agents.<id>.bin` | detect | `where.exe <id>` → `knownPaths` (:108–165) |
| `agents.<id>.maxParallel` | `2` | `DEFAULT_MAX_PARALLEL` |
| `agents.<id>.extraArgs` | `[]` | `asStringArray` |
| `maxParallelTotal` | `4` | `DEFAULT_MAX_PARALLEL_TOTAL` |
| `timeouts.totalMin` | `60` | `DEFAULT_TOTAL_MIN` |
| `timeouts.idleMin` | `10` | `DEFAULT_IDLE_MIN` |
| `timeouts.networkMin` | `5` (0 = tắt watchdog) | `DEFAULT_NETWORK_MIN` (:34) |
| `dashboard.opencode.keyPoolConfig` | `%USERPROFILE%\.config\opencode\key-pool.json` | :82 |

`loadConfig()` tạo file nếu chưa có và điền default cho key thiếu. `detectBin` cho `fake` = `process.execPath`.

Preferences UI — **không** nằm trong `fleet.config.json`:

| Key localStorage | File | Nội dung |
| --- | --- | --- |
| `fleet.appearance` | `web/src/appearance.ts:22` | `{style:'plain'\|'warm', font:'system'\|'inter'\|'bricolage', size:'standard'\|'large', motion:'system'\|'reduced'\|'off'}` |
| `fleet.view-style` (legacy) | `web/src/appearance.ts:23` | migrate sang `fleet.appearance` |
| `fleet.theme` | `web/src/theme.ts:8` | `light\|dark\|system` (mặc định `light`) |
| `fleet.language` | `web/src/ui/language.tsx:5` | `vi` nếu đúng, ngược lại `en` |
| `fleet.layout` | `web/src/layout.ts:15,25` | layout, sync `fleet:set-layout` |
| `fleet.terminal.fontSize` | `web/src/components/TerminalPanel.tsx:9` | cỡ chữ terminal |
| `fleet.terminal.sideWidth`, `fleet.terminal.sideCollapsed` | `web/src/ui/Terminal.tsx:17–18` | panel phụ terminal |
| (composer prefs) | `web/src/components/TaskComposer.tsx:52,68` | tuỳ chọn composer |
| (Jobs grouping) | `web/src/ui/Jobs.tsx:48,52,57` | nhóm theo đợt, nhóm đang gấp |
| (VND rate) | `web/src/ui/usage-report.ts:68,78` | tỷ giá hiển thị |

Native persistence (desktop) — `desktop/DesktopPreferences.cs` ghi `desktop-settings.json`
`{theme, layout, appearance}` atomic qua `.tmp` + `File.Move(overwrite:true)`; web gửi
`fleet:set-theme` / `fleet:set-layout` / `fleet:set-appearance`, nhận `fleet:native-result`
(`desktop/DesktopWindow.cs:142–170`; `web/src/appearance.ts:141`).
Layout hợp lệ bị kẹp biên (`DesktopLayout(190, 520, 380)` — `desktop/tests/Program.cs:62`).

### 3.6 Giá model

`server/model-prices.ts` + `shared/eval.ts:22–35`:

- Shape: `{ currency:'USD', models: { [name]: { input, cachedInput, output, billing?, equivalentOf?, aliases?, userScore?, source?, updatedAt?, note? } }, credits: { [agent]: { usdPerCredit, source?, updatedAt?, note? } }, rankWeights: { review, success, speed, cost } }`.
- `input` **bao gồm** cache; `estimateCost` trừ `cached` trước (`shared/eval.ts:102–113`).
- `DEFAULT_RANK_WEIGHTS = { review:.5, success:.25, speed:.15, cost:.1 }` (`shared/eval.ts:35`).
- `loadPrices()`: file cục bộ thắng default `shared/model-prices.json`; file JSON hỏng thì **throw**
  (không tự ghi đè). `savePrices()` validate rồi ghi `.tmp` + `renameSync`.
- Validate: alias trùng → lỗi; `equivalentOf` phải tồn tại và không cycle; `billing ∈ api|free|included`;
  `rankWeights` phải có ít nhất một trọng số dương.

### 3.7 Review và bench

- Review: `POST /api/tasks/:id/review` upsert theo `(runId, reviewer)` (`ON CONFLICT` giữ `id`),
  nên chấm lại **không** tăng mẫu. `model = run.model ?? (usage.length===1 ? usage[0].model : null)`;
  `reviewer = reviewerOf(x-fleet-client-tool)` (`server/eval-api.ts:102–114`).
- Bench: `source:'web'` **bắt buộc** có `url` http(s) và `measuredAt`; `source:'local'` mặc định
  `measuredAt = Date.now()`; `taskId` phải tồn tại; import giới hạn 1000 item và transaction
  (`server/store.ts:563–583`).
- `canonicalModel` (`shared/eval.ts:74`) có thể scope `agent:model`, alias, và `equivalentOf`.
  `evalIdentity` = `JSON.stringify([agent, provider, model])` — không gộp hai runner khác nhau.

---

## 4. Chuyển trạng thái, retry/continue, usage null vs 0, snapshot merge

### 4.1 Trạng thái

`shared/types.ts`: `RunStatus = queued|running|done|failed|timeout|interrupted|taken_over`;
`TaskStatus = RunStatus | review|merged|discarded`.
`ErrorCategory = quota|auth|permission|check|agent|system`.

Luồng chính:

1. `service.run` (`server/service.ts:100`): `verifyModel` → `verifyReasoning` → `available`
   → `createWorktree` → `store.createTask` (status `queued`) → `createRun` → `schedule()`.
   Lỗi git thì **không** để lại task trong store (tạo worktree trước khi tạo task).
2. `onSpawn(pid)` (`server/service.ts:326`): `updateRun({pid, startedAt, status:'running'})` và
   `updateTask({status:'running', finishedAt:null})`.
3. `finish(run, patch)` (`server/service.ts:438`): set `endedAt`, `durationMs = startedAt === null ? null : endedAt - startedAt`;
   nếu run là mới nhất và task chưa `merged/discarded`:
   `run.status done|failed|timeout → task.status = 'review'`, ngược lại `task.status = run.status`.
   Luôn ghi `{kind:'status', status}` vào log.
4. `retryable = {done, failed, timeout, interrupted, merged, review}` (`server/service.ts:42`).
   `retry` set task về `queued` và `finishedAt: null`.
5. `merge` chấp nhận `review` **và** `done` (tương thích server cũ) → task `merged`.
6. `discard`: từ chối `merged|discarded`; nếu `pending` thì `stopAttempt` trước → task `discarded`.
7. `takeOver`: chỉ từ `running`; `stopAttempt` rồi `finish(run, {status:'taken_over'})` → task `taken_over`.
8. `markDone`: chỉ từ `taken_over` → `finish(run, {status:'done'})`.
9. `stopAttempt` (`server/service.ts:424`): `requireState(queued|running)`; nếu có attempt đang active thì
   `controller.abort()` và chờ `done`, nếu không thì `killTree(pid)` khi còn sống rồi `finish(interrupted)`.
10. `recover()` (`server/service.ts:247`, gọi ở `server/main.ts:123`): mọi run `running` không thuộc
    tiến trình hiện tại → kill nếu `ownsPid(run)` (so tên image với basename bin; riêng `dsh` chấp nhận
    `process.execPath`) rồi `finish(interrupted)`. **Không tự chạy lại prompt.**
11. `execute` (`server/service.ts:339`): `signal.aborted` → ép `status:'interrupted'`.

Hàng đợi (`schedule`, `server/service.ts:266`): thứ tự chèn trong store là FIFO bền vững, kể cả sau restart;
giới hạn `config.maxParallelTotal` (mặc định 4) và `agents.<id>.maxParallel` (mặc định 2); chỉ chạy run
`queued` khi nó là run mới nhất của task và task đang `queued`.

`taskActions(status)` trong UI (`web/src/store-status.ts:82`):
`running→stop`; `taken_over→markDone`; `review|done→merge,discard`; `failed|timeout|interrupted→discard`;
`queued|merged|discarded→[]`.

Nhãn trạng thái UI: `STATUS_META` (`web/src/store-status.ts:11–22`) — `review` = "chờ duyệt",
`queued` = "đang chờ", `done` = "xong".

### 4.2 Retry và continue: kế thừa model/thinking

Quan trọng: `/continue` và `/retry` **dùng chung một handler** `service.retry`
(`server/api.ts:308–312`). Khác biệt duy nhất hiện có là mô tả lệnh CLI. Không có nhánh code riêng
cho "continue" trong `server/service.ts`.

`service.retry` (`server/service.ts:128–163`):

- `agent = body.agent ?? task.agent`.
- `model = body.model ?? (previous.agent === agent ? previous.model : null)` — **đổi agent không kèm
  model thì rơi về default của config**, không mang model cũ sang CLI khác.
- `verifyModel(agent, model, inherited = (body.model === undefined))`: nếu catalog `verified` mà model
  không có trong danh sách, `inherited` bỏ qua lỗi (giữ model hợp lệ cũ) còn chọn mới thì 400.
- `reasoningEffort`: nếu body có thì dùng; ngược lại chỉ kế thừa khi `previous.agent === agent && model === previous.model`, còn lại `null`.
- `verifyReasoning(..., inherited = body.reasoningEffort === undefined && agent & model không đổi)`:
  `inherited && !options.levels.length` thì bỏ qua (không chặn task vì metadata đọc không được).
- `sessionId = body.resumeSession !== false && previous.agent === agent ? previous.sessionId : null`
  (CLI `--no-session` → `resumeSession:false`).
- `commandPolicy`/`allowedCommands` kế thừa khi cùng agent, ngược lại `'ask'`/`[]`.
- Brief lần thử mới = `${original.brief}\n\n## Ghi chú lần thử ${attempt}\n${note}`, trong đó
  `original` là run **đầu tiên** của task (`store.listRuns({taskId})[0]`), `attempt = latest.attempt + 1`.
- Nếu worktree không còn (`!existsSync`) thì tạo lại từ `baseBranch` với đúng `task.branch`.
- `note` được gửi làm prompt khi resume session: `server/service.ts:319`
  `prompt: withBudget(run.sessionId && run.note && run.agent !== 'fake' ? run.note : run.brief)`.
- Thao tác task dùng khóa tuần tự theo task (`withTask`, `server/service.ts:558`).

### 4.3 Ánh xạ thinking → cờ CLI

`server/reasoning.ts`:
`REASONING_LEVELS = off|none|minimal|low|medium|high|xhigh|max|ultra` (`shared/reasoning.ts:1`).

- Nguồn metadata theo agent (`reasoningOptions`):
  Codex ← `~/.codex/models_cache.json` (`supported_reasoning_levels`, `default_reasoning_level`);
  OpenCode ← `opencode.json` `variants` (object hoặc array);
  Qoder ← bảng hard-code `/effort` 1.1.86 (13 tên model) + tên cũ trong docs;
  OpenCode/DSH ← `listAgentModels` (`reasoningLevels`, `reasoningDefault`);
  AGY ← `agy --model M -p /effort --output-format json --print-timeout 5s` (đọc, cache 24 h, timeout 20 s).
  Không đọc được → `levels: []`, `source: 'Chưa có metadata thinking…'`.
- `applyReasoningArg(agent, args, effort, model)` (`server/reasoning.ts:101`):
  `effort == null` → giữ nguyên args (dùng mặc định CLI);
  Codex → `-c model_reasoning_effort="<effort>"`;
  AGY/DSH → `--effort <effort>`;
  Qoder → `off|none` → `--thinking disabled`, mức dương → `--reasoning-effort <level>`
  (**không** thêm `--thinking enabled`, vì Qoder coi đó là mode budget cần `--thinking-budget` — xem `docs/releases/2.7.39.md`);
  OpenCode → `applyModelArg(result, "<model>#<effort>")`;
  còn lại → throw `Thinking override is not supported by this agent`.
- Hàm này được dùng chung cho headless (`server/service.ts:304`), terminal takeover
  (`server/api.ts:92`) và dashboard `interactive()` (`server/dashboard.ts:373` — chỉ truyền `bin/cwd/sessionId`
  nên **không** áp thinking).
- Override cũ bị loại khỏi argv: `--effort`, `--reasoning-effort`, `--thinking`, `--thinking-budget`,
  `-c model_reasoning_effort=...` (`server/reasoning.ts:105–113`).

### 4.4 Model: chọn và áp vào argv

- `applyModelArg(args, model)` (`server/adapters/metadata.ts:138`): xoá mọi `-m/--model/--model=` và
  `-c model=...` rồi **nối** `--model <model>` vào cuối. Model phải qua `isValidModelId`
  (`^[A-Za-z0-9][A-Za-z0-9._:/#@+-]{0,199}$`, không khoảng trắng).
- `configuredModel(args)` (`:119`) đọc model từ `extraArgs` — dùng cho `source:'configured'`.
- `withMetadata(parser, agent)` (`:16`) chỉ gắn model/provider khi CLI **báo**; usage event thừa hưởng
  model hiện tại; Qoder `result` giữ `usageScope:'cumulative'` và **không** gắn model (tránh đếm trùng).
- Route cho DSH/OpenCode so khớp cả `model` và `model.split('#')[0]` (`server/service.ts:500`).

### 4.5 Usage: `null` khác `0`, không nhân đôi

`server/runner.ts`:

- `emit()` cộng dồn `inputTokens`, `outputTokens`, `costUsd` **chỉ khi** giá trị `Number.isFinite(value) && value >= 0`
  (dòng 134–139). `usageScope:'cumulative'` **thay thế** thay vì cộng.
- Khử trùng theo `usageId` với key `` `${provider}/${model}/${usageScope}/${usageId}` `` (dòng 129–133).
- `event.attributionOnly` → bỏ qua hoàn toàn (dòng 128).
- `event.kind === 'model'` cập nhật `currentModel/currentProvider`; usage không có model và không cumulative
  thì được gán model hiện tại (dòng 119–121).

`server/usage-recorder.ts`:

- `valid(v) = v !== undefined && Number.isFinite(v) && v >= 0` — **0 là giá trị hợp lệ**, `null` là thiếu.
- Chỉ ghi row khi có ít nhất một field token hợp lệ hoặc có `credits` (dòng 54); `hasTokens` cho phép 0.
- Tách `reported` và `measured`; `tokenSource = state.hasReport || !state.hasMeasured ? 'reported' : 'measured'`
  (dòng 61). `store.replaceModelUsageTokens` thay thế token của row (nguồn uy tín thắng số đo).
- `store.addModelUsage` upsert `ON CONFLICT(runId, model)`: chỉ cộng khi field `IS NOT NULL`
  (`server/store.ts:450–463`) → `null` không bao giờ bị biến thành 0.
- Qoder: credits chia theo tỉ lệ token khi chỉ có tổng `result` (dòng 104–120); nếu chưa có credits,
  quy đổi từ `credits` rate (`creditSource:'converted'`, dòng 121–127).

`shared/model-data.ts`:

- `summarizeTaskUsage` — `known` chỉ khi ít nhất một row có `inputTokens !== null || outputTokens !== null`;
  `totalTokens = known ? total : null`; `measured` true nếu có row `tokenSource === 'measured'`.
  Comment tại dòng 22–25 nói rõ: **"Zero is a real measurement, so a task with no token-bearing row yields `null`, never 0."**
- `QuotaSample.window ∈ 5h | week` (`shared/model-data.ts:55`); `QuotaWindow.window ∈ 5h|day|week|month|plan`
  (`shared/dashboard.ts:18`).
- `DashboardBalance.remaining: number | null` và `ModelOffer.multiplier: number | null`
  ("null nghĩa là chưa biết, **không** phải miễn phí" — `shared/dashboard.ts:10–11`).
- `sumKnown()` (`server/observability.ts:133`) giữ `null` khi mọi giá trị đều null; `coverage`
  (`tokenRuns`, `costRuns`, `creditRuns`, `totalRuns`) cho biết mức phủ.

Quota sampling (`server/service.ts:338–350, 380–422`): chỉ cho `codex` và `agy`, chạy **sau** khi run
kết thúc; `buildQuotaSamples` trừ token chồng lấn giữa các run cùng agent; không dựng thay đổi quota từ
một lần quan sát duy nhất.

### 4.6 Diff, snapshot file và merge

`server/worktree.ts`:

- `diffWorktree` dùng **index tạm** (`GIT_INDEX_FILE`, `withTemporaryIndex`) + `git add -A` +
  `git diff --cached --numstat -z <merge-base HEAD baseBranch>` → **không làm bẩn index thật của người dùng**.
  Rename (đường dẫn rỗng + NUL) được ghép lại; binary (`-` cho cả hai cột) → `{added:0, removed:0, binary:true}`.
- `mergeBranch`: repo gốc **dirty** → `{ok:false, reason:'dirty'}`; sai nhánh → `'wrong_branch'`;
  `git merge --no-ff --no-edit <branch>` lỗi → có file `U` thì `merge --abort` + `reason:'conflict'` kèm `files`,
  không có file thì `reason:'error'`.
- `removeWorktree`: `worktree remove --force`, fallback `worktree prune` + `rm -rf` + `prune`, rồi `branch -D`.
- `withWorktreeLock` khóa theo `git-common-dir` của **repo gốc** (worktree liên kết dùng chung `.git`).

`server/service.ts`:

- `merge` (`:186`): `requireState(review|done)`; **risky** = `run.checkPassed === false || run.errorCategory !== null || run.status !== 'done'`;
  risky mà không `force` → `FleetError('invalid_state', 'Task has a failed check or agent error; … pass --force …')`.
  `needsForceMerge(run)` trong UI khớp đúng biểu thức này (`web/src/store-status.ts:68`).
- `captureFiles(task)` (`:549`): gọi **trước** `commitAll` và trước khi xóa worktree; trên thành công ghi
  `{filesSnapshot: DiffFile[], filesSnapshotAt: Date.now()}`. Lỗi capture **không** chặn merge/discard (chỉ log).
- `merge` = `captureFiles` → `commitAll(worktree, "fleet: <title>")` → `mergeBranch` → nếu ok thì
  `task.status='merged'` rồi cố xoá worktree (lỗi xoá chỉ log).
- `discard` (`:213`): `captureFiles` → `remove` → `status:'discarded'` (giữ `finishedAt` cũ nếu có).
- `result` (`:239`) và `GET /api/tasks/:id/diff` (`server/api.ts:302`): task `merged|discarded` trả
  `files = filesSnapshot ?? []` và `patch = ''`; file-counts dùng `summarizeFiles(snapshot, 'snapshot', filesSnapshotAt ?? finishedAt ?? 0)`
  (`server/file-counts.ts:46`). Vì vậy **snapshot chỉ chứa danh sách file + added/removed + binary**, không chứa patch.
- `FileCounts` giới hạn 2 diff đồng thời, dedupe in-flight theo task, TTL 10 s khi queued/running và
  5 phút khi đã settle; lỗi diff được cache là `count: null` (`server/file-counts.ts:8–17, 57–64`).
- `service.result` cũng gọi `diffWorktree` khi chưa merged/discarded → endpoint này **có** chạy git.

---

## 5. DSH bridge: khởi chạy, JSONL, lỗi/exit, phụ thuộc runtime đã cài

### 5.1 Khởi chạy

`server/dsh-chat.ts`:

```ts
export function dshChatEntry(moduleUrl = import.meta.url): string   // tìm plugins/dsh-chat/bin/dsh-chat.mjs (2 vị trí)
export function dshChatLaunch(bin: string): { cmd: string; args: string[] }
  // => { cmd: process.execPath, args: [dshChatEntry(), '--install', path.win32.dirname(bin)] }
```

`bin` là **đường dẫn cài DSH native** (`%LOCALAPPDATA%\Programs\DeepSeek Harness\DeepSeek Harness.exe`
theo `knownPaths('dsh')`, `server/config.ts:163`). Không bao giờ thực thi shim `.cmd`.

`server/adapters/dsh.ts`:

- `headless(i)` → `cmd = launch.cmd` (Node do Fleet đóng gói, tức `process.execPath`),
  `args = [launch.args[0], 'run', ...launch.args.slice(1), ...i.extraArgs, '--json',
  '--permission','workspace-write','--cwd', i.cwd, ...(sessionId ? ['--session', sessionId] : []), '-']`,
  `env = { DSH_CHAT_FLEET: '1' }`, `stdin = i.brief`.
  Adapter **không** truyền `--timeout` và **không** truyền `--effort`; model/effort đi qua `extraArgs`
  sau `applyModelArg`/`applyReasoningArg` (`server/service.ts:304`).
- `interactive(i)` → `[...launch.args, '--cwd', cwd, ...(sessionId ? ['--session', …] : []), ...(model ? ['--model', …] : [])]`
  (dùng cho terminal takeover và dashboard session).
- `detect(cfg)` → `detectCli(cfg.bin, [...dshCliArgs(cfg.bin), '-V'], { ELECTRON_RUN_AS_NODE: '1' })`,
  với `dshCliArgs` trỏ `resources/app.asar/dsh/node_modules/@deepseek-ai/dsh-desktop-host/lib/cli.js`
  và cờ `--expose-internals` (`server/adapters/dsh.ts:46–52`).

### 5.2 Bridge `plugins/dsh-chat/bin/dsh-chat.mjs`

- `resolveLaunch({install})` từ `src/core.mjs`; chạy `spawnSync(bin, [...args, '-V'], { env:{ELECTRON_RUN_AS_NODE:'1'}, timeout:20000 })`
  để đọc version runtime. Nếu `error || status !== 0` → throw `Cannot read DSH runtime version…` (dòng 68–69).
- **Chặn version**: `if (!['0.2.2-rc.1','0.2.2-rc.2'].includes(version)) throw … not verified with this frontend` (dòng 72).
- Overlay patch tạm: `makeOverlay(plugin.mjs)` ghi `terminal.patch.yml` trong `mkdtempSync('dsh-chat-')`
  (mode 0600, xoá khi exit) — không sửa profile người dùng (dòng 81–84).
- Spawn runtime: `spawn(launch.bin, [...launch.args, '--profile', profile, ...patches, '--patch', overlay],
  { cwd, env: {...env, DSH_CHAT_OPTIONS: JSON.stringify(runtimeOptions)}, stdio: ['pipe','pipe','pipe','ipc'], shell:false })`
  (dòng 86–89) — giao tiếp chính qua **IPC**, không phải stdout.
- Timeout phía bridge: `startupTimer` 45 s (dòng 97); `jobTimer` khi `run` dùng `options.timeoutMs ?? 3600000`
  (dòng 130); `shutdownTimer` 12 s (dòng 95).

### 5.3 Event JSONL (stdout, chỉ khi `--json`)

`printEvent` (dòng 99–103) ghi mỗi dòng `JSON.stringify(value)`:

| Dòng | Nguồn |
| --- | --- |
| `{type:'session', sessionId}` | `message.type==='state'` khi `lastState.sessionId` đổi (dòng 118–120) |
| `{type:'model', model:'provider/model', effort?}` | khi `lastState.selection` đổi (dòng 121–125) |
| `{type:'text', text}` | `message.type==='event'` với `event.type==='text'` |
| `{type:'final', sessionId, finishReason, error?, text?}` | `message.type==='final'` (dòng 146) |
| `{type:'final', sessionId, finishReason:'error', error:'Runtime ended before returning a complete result.'}` | runtime thoát mà chưa có final (dòng 160–163) |
| sự kiện khác (`interaction_required`, …) | nguyên văn từ runtime |

stderr: `DSH: …` thông báo (`interaction_required`, startup timeout, shutdown timeout, lỗi runtime đã
redact `sk-…`/`eyJ…` khi exit khác 0 — dòng 102, 152, 164).

### 5.4 Exit code

`child.once('exit', code => { … process.exitCode = code === 0 && (interactive || options.doctor || finalSeen || listed) ? 0 : code || 1 })`
(dòng 166). Nghĩa là: `run` **không** nhận được final (và không phải listing) → exit khác 0 kèm một
`final{finishReason:'error'}` tự sinh. `child.once('error')` → exitCode 1 (dòng 157). Lỗi bắt trong
`catch` ngoài cùng → stderr `DSH: <message>` + exitCode 1 (dòng 168–170).

### 5.5 Parser Fleet cho DSH

`server/adapters/dsh.ts` `createDshParser(model = readHeadlessModel())`:

| Input | Event |
| --- | --- |
| `record.sessionId` mới | `{kind:'session', id}` (dedupe) |
| `type:'tool_call'` + `input.file_path`/`filePath` với `tool ∈ {write, edit}` | `{kind:'file_edit', path}` |
| `tool_call` khác | `{kind:'tool', name, detail?}` (`input.command` \|\| `input.description` \|\| path) |
| `type:'text'` | `{kind:'message', text}` (nhớ `lastText`) |
| `type:'status'` + `phase:'step_end'` + `usage` | usage delta `usageId = step-<turn>-<step>`; helper nhận option `inputExcludesCache:true`, wire event dùng `inputIncludesCache:false` |
| `type:'step_end'` + `usage` + `stepId` (dedupe theo `stepId`) | usage delta, `model = record.model ?? profile model` |
| `type:'interaction_required'` | `{kind:'error', category:'agent', text:'DSH requires an interactive …'}` |
| `type:'final'` với `finishReason !== 'completed'` | `{kind:'error', text, category: errorCategory(...)}` |
| `type:'final'` với `reason.kind === 'error'` | `{kind:'error', text: reason.error.message}` |
| `type:'final'` khác | `{kind:'message', text}` nếu khác `lastText` |
| khác (session/thinking/tool_result/…) | không có event riêng, dòng đó thành `raw` nếu không khớp gì |

`errorCategory(code, text)` (`:55`) trả `'system'` cho `code === 'SERVER'`, `/\b(?:503|429)\b/`, hoặc
`network|socket hang up|ECONNRESET|ETIMEDOUT|fetch failed`; còn lại `'agent'`.

Model mặc định đọc từ profile headless: `readHeadlessModel()` đọc
`<DSH_HOME|~/.dsh>/profiles/headless/cordis.patch.yml`, tìm entry `id: agent-default-model` và ghép
`provider/model`; không đọc được → hằng `DSH_UNKNOWN_MODEL = 'dsh-profile'` (`:16, :23–40`).

Usage không bị đánh dấu `attributionOnly` (comment tại `:120–121` nói rõ đây là số token thật, phải cộng
vào tổng run) — khớp mô tả "Từ 2.7.12" trong `docs/agent-cli-guide.md`.

### 5.6 Ranh giới ownership và phụ thuộc runtime

- `bin` cấu hình là điểm neo duy nhất tới runtime đã cài; `--install path.win32.dirname(bin)` truyền cho bridge.
- Bridge nạp runtime DSH gốc bằng `ELECTRON_RUN_AS_NODE=1` và dùng Electron exe như Node; version runtime
  phải là `0.2.2-rc.1`/`0.2.2-rc.2` (bridge tự chặn, `:72`).
- Bridge vẫn là **JavaScript**; `dshChatEntry()` tìm `plugins/dsh-chat/bin/dsh-chat.mjs` trong repo/gói
  (source checkout và portable dùng cùng layout — comment `server/dsh-chat.ts:5`).
- Server dọn tiến trình con: `cleanupProcessTree(pid, startedAt)` chỉ kill **hậu duệ sinh trong lượt đó**
  (không scan theo tên exe) — `server/process.ts:60`; runner gọi cho `opencode` sau mỗi attempt
  (`server/runner.ts:246–251`), dashboard probe cũng gọi khi `agent === 'opencode'`
  (`server/dashboard.ts:203–206`).
- Desktop sở hữu vòng đời server: chọn cổng loopback ngẫu nhiên, ghi token mới, đặt
  `FLEET_DATA_DIR`, `FLEET_DESKTOP=1`, `NODE_ENV=production`, kiểm tra listener thuộc đúng pid con
  (`desktop/FleetRuntime.cs:50–121`). CLI không được phép khởi động server thứ hai khi đã ghim
  (`cli/client.ts:104`).
- Desktop sampler ghi `resources.json` (atomic `.tmp` + Move) mỗi ~4 s (`desktop/ResourceSampler.cs:25`),
  `scope: 'desktop-process-tree'`; server từ chối mẫu cũ/torn
  (`parseNativeSample` yêu cầu `sampledAt` trong `[-15000, +5000]` ms — `server/observability.ts:33–37`).
- Tách **App RAM / Agent RAM** trong desktop: `appProcesses` = process desktop +
  `msedgewebview2`/`conhost` + **node con trực tiếp của desktop**; `appMemoryBytes = Σ PrivateBytes(app)`,
  `agentMemoryBytes = privateMemoryBytes − appMemoryBytes` (`desktop/ResourceSampler.cs:87–96`).
  UI hiển thị `App … · Agent …` (`web/src/ui/MemoryReadout.tsx:14`).
  Đọc/ghi theo run: `MetricsServer` (server) và `Observability.measureRuns` dùng `attributeProcesses`
  theo cây cha–con tới `run.pid` (`server/observability.ts:75–95, 348`), mẫu 5 s, history 120 mẫu,
  lưu `observability.json` mỗi 30 s.

---

## 6. Biến môi trường, cổng, phụ thuộc ngoài

Đọc từ source (không đọc nội dung giá trị):

| Biến | Nơi dùng |
| --- | --- |
| `FLEET_DATA_DIR` | `server/paths.ts:11` — thư mục dữ liệu (đọc mỗi lần gọi, không cache) |
| `FLEET_DESKTOP_DATA_DIR` | `desktop/Program.cs:16` |
| `FLEET_DESKTOP` | `desktop/FleetRuntime.cs:56,93` |
| `FLEET_SERVER_URL`, `FLEET_SERVER_INSTANCE` | `cli/client.ts:18,31` — ghim server/instance |
| `FLEET_TOKEN_FILE`, `FLEET_CLIENT_TOOL` | `cli/client.ts:67,210` |
| `CODEX_HOME` | `server/model-list.ts:22,39`, `server/reasoning.ts:18` |
| `DSH_HOME` | `server/adapters/dsh.ts:35` |
| `OPENCODE_CONFIG`, `OPENCODE_CONFIG_CONTENT` | `server/adapters/opencode.ts:20–21`, `server/reasoning.ts:29` |
| `LOCALAPPDATA`, `USERPROFILE` | `server/paths.ts:19`, `server/config.ts:140–142` |
| `ELECTRON_RUN_AS_NODE` | `server/adapters/dsh.ts:13`, bridge `dsh-chat.mjs:67` |
| `DSH_CHAT_FLEET`, `DSH_CHAT_OPTIONS` | `server/adapters/dsh.ts:190`, bridge `:85–87` |
| `NPM_CONFIG_CACHE` | `server/adapters/codex.ts:104`, `server/runner.ts:273` |

Cổng mặc định `4500` (`server/config.ts:29`) nhưng desktop ghi đè bằng cổng ngẫu nhiên
(`desktop/FleetRuntime.cs:79–82`) và server chỉ listen `127.0.0.1` (`server/main.ts:122`).

Phụ thuộc ngoài (theo `docs/agent-cli-guide.md` §1, đọc lại từ source đường dẫn detect):
Codex `%LOCALAPPDATA%\Programs\OpenAI\Codex\bin\codex.exe`; Qoder
`%USERPROFILE%\.qoder\bin\qodercli\qodercli.exe`; AGY `%LOCALAPPDATA%\agy\bin\agy.exe`;
OpenCode `%LOCALAPPDATA%\Programs\ai.opencode.desktop\resources\opencode-cli.exe`;
DSH `%LOCALAPPDATA%\Programs\DeepSeek Harness\DeepSeek Harness.exe` (`server/config.ts:138–165`).
Version CLI trong guide là ghi nhận ngày 03/11/2026 và đã cập nhật đến 14/11/2026 — **cần đo lại**,
báo cáo này không chạy `--version`.

---

## 7. Ma trận parity tối thiểu (đúng theo code 2.7.39)

| Luồng | Hợp đồng cần giữ |
| --- | --- |
| Tạo plan | `POST /api/plans` cần `name`, `repoPath` (bắt buộc theo schema); `baseBranch` không bắt buộc → `currentBranch(repoPath)`; repo không hợp lệ → 400 `bad_request` |
| Tạo job | `POST /api/tasks` cần `planId, agent, title, brief`; tạo worktree **trước** khi tạo task; `commandPolicy`/`allowedCommands` chỉ cho `agy` |
| Theo dõi | `GET /api/tasks/:id/summary` cho poller; `GET /api/tasks/:id` khi cần git; WS `/ws` cho delta |
| Log | `GET /api/runs/:id/events?afterSeq=&tail=`; JSONL 1 dòng/event, `seq` tăng đơn điệu, dòng hỏng bị bỏ |
| Diff | `GET /api/tasks/:id/diff` — `merged/discarded` trả snapshot + `patch:''` |
| Retry/continue | `POST /api/tasks/:id/retry` (có `continue` cùng handler); kế thừa agent/model/thinking/session/policy theo §4.2 |
| Stop/takeover/done/discard/merge | 4 route 204 + merge trả `MergeResult`; `--force` khi `checkPassed === false \|\| errorCategory !== null \|\| run.status !== 'done'` |
| Usage | `GET /api/model-usage?taskIds=` cho Jobs; `GET /api/usage-report?days=1..365` cho trang Resources; `null` giữ nguyên `null` |
| Eval | `GET /api/eval?days&category&all`, `GET /api/eval/model?model=`; review upsert theo `(runId, reviewer)` |
| Giá | `GET/PUT /api/model-prices`; validate alias/equivalentOf/rankWeights |
| Model | `GET /api/agents/:id/models?refresh=1`; `PATCH …/models/:model` cho `pinned/hidden/rates`; `GET …/reasoning?model=` |
| Dashboard check | `POST /api/dashboard/check` chỉ chạy probe read-only (`PROBE_SPECS`, `server/dashboard.ts:91–98`); `install` sai → không probe |
| Terminal | `POST /api/terminal-sessions` → WS `/ws/terminal?sessionId=`; task takeover → WS `/ws/pty?taskId=`; max 8 phiên, TTL 60 s, grace reconnect 5 phút (`server/dashboard.ts:41–43, 534–543`) |

---

## 8. Fixture nhỏ đề xuất (chưa tạo — main agent quyết định)

Nguyên tắc: fixture phải **không** chứa token/API key/email; ưu tiên dạng đã có trong
`server/adapters/__fixtures__/**` và `test/fixtures/`.

Đã có sẵn, dùng lại được:

- `server/adapters/__fixtures__/dsh/basic.jsonl` — JSONL DSH (session/tool_call/text/step_end/final).
- `server/adapters/__fixtures__/codex/success.stdout.txt`, `codex/rollout-sample.jsonl`.
- `server/adapters/__fixtures__/qodercli/success.stdout.txt`, `result-only-1.1.85.jsonl`, `thinking-1.1.86.json`.
- `server/adapters/__fixtures__/agy/success.stdout.txt`, `print-usage-1.5.8.txt`, `print-credits-1.5.8.txt`.
- `server/adapters/__fixtures__/opencode/success.stdout.txt`.
- `test/fixtures/fake-agent.mjs` (deterministic, scenario qua tiền tố `[[name]]`).
- `test/fixtures/renew-agent.mjs` (đã có, chưa track) — phát ra `session`, `usage{0,0,0}`, `message`
  có dấu tiếng Việt, ghi `renew.txt` và `ảnh.bin` (binary); brief `[[fail]]` → exit 3.
  Fixture này đúng tinh thần P0: **không** khởi động agent thật, ép cả nhánh `usage = 0` và file binary.

Đề xuất bổ sung (nhỏ, một hành vi mỗi file):

1. `test/fixtures/renew-agent.mjs`: thêm nhánh `[[thinking]]` in ra dòng JSONL có
   `model`/`effort` để test kế thừa model/thinking mà không cần CLI thật.
2. Fixture “thiếu usage”: một run **không** phát `usage` → kỳ vọng `run_model_usage` rỗng,
   `summarizeTaskUsage.totalTokens === null` (khác hẳn run phát `usage{0,0,0}` → `0`).
3. Fixture “cumulative”: phát `usage{usageScope:'cumulative'}` hai lần với giá trị khác nhau →
   kỳ vọng tổng bằng **giá trị cuối**, không cộng.
4. Fixture “trùng usageId”: phát cùng `usageId` hai lần → chỉ tính một lần.
5. Fixture “DSH final lỗi”: JSONL có `{type:'final', finishReason:'limit'}` và
   `{type:'final', reason:{kind:'error', error:{code:'SERVER', message:'503 …'}}}` → kỳ vọng
   `errorCategory` lần lượt `agent` và `system`.
6. Repo thử có **dấu cách và tiếng Việt** trong tên thư mục (đã nêu ở
   `docs/superpowers/plans/2026-11-14-agent-fleet-renew-rust-slint.md` §10) + 1 file binary
   (dùng `ảnh.bin` của `renew-agent.mjs`) + 1 đường dẫn dài.

---

## 9. Kiểm tra nghiệm thu cụ thể cho các phase sau

Đọc-only/không tốn quota:

- `npx tsc --noEmit` → exit 0 (baseline ghi trong `docs/releases/2.7.39.md`).
- `npx vitest run --maxWorkers=1 --testTimeout=20000` → baseline công bố của 2.7.39 là
  **90 files / 1.278 tests pass** (nguồn: `docs/releases/2.7.39.md`). Đây là số của bản 2.7.39 khi
  main agent chạy, **không** phải kết quả do báo cáo này đo.
- `npx vitest run test/release.test.ts` → 4/4 (theo cùng release note).
- `powershell -ExecutionPolicy Bypass -File scripts/slint-preview.ps1 -Action test` cho crate Rust
  (`native-slint/Cargo.toml`, action hợp lệ: `build|test|run|check` — `scripts/slint-preview.ps1:2`).

Parity cụ thể (mỗi dòng một assert rẻ, chạy với fixture cục bộ):

1. `POST /api/tasks` với `agent:'fake'`, brief `[[fail]]` → run `status:'failed'`, `exitCode:3`,
   task `review` (vì `finish()` map `failed → review`), `GET /api/tasks/:id` trả `files` từ worktree.
2. Run phát `usage{inputTokens:0, outputTokens:0}` → `GET /api/model-usage?taskIds=` trả
   `totalTokens === 0`; run không phát usage → `totalTokens === null`.
3. `GET /api/runs/:id/events?tail=250` phải trả nguyên thứ tự `seq`; chèn một dòng JSON hỏng vào JSONL
   và xác nhận các dòng còn lại vẫn đọc được (hành vi `readEvents`).
4. `POST /api/tasks/:id/retry` không truyền `model` trên cùng agent → run mới giữ `model`,
   `reasoningEffort`, `sessionId`, `commandPolicy` của run trước; truyền `agent` khác → `model = null`
   và `sessionId = null`.
5. `POST /api/tasks/:id/continue` phải cho **cùng** kết quả như `retry` với cùng body (chứng minh
   hợp đồng hiện tại là alias) — nếu phase sau muốn tách hành vi, phải cố ý thay đổi và ghi release note.
6. Merge gate: run `checkPassed:false` → `POST …/merge` **không** `force` trả 409 `invalid_state`;
   có `force:true` → `{ok:true}`, task `merged`, `filesSnapshot` đã được ghi **trước** khi worktree bị xoá.
7. Sau merge/discard, `GET /api/tasks/:id/diff` trả `patch === ''` và `files === filesSnapshot`.
8. `GET /api/tasks/file-counts` không được chạy git cho task `merged/discarded`
   (nguồn `'snapshot'`), và tối đa 2 diff song song (`MAX_CONCURRENT_DIFFS`).
9. Auth: `/api/plans` không token → 401; `GET /api/health` → 200; mutation bằng cookie với
   `content-type: text/plain` → 415; `Host: evil.test` → 403 (khớp `test/server/api.test.ts:239–268`).
10. WS `/ws` với cookie hoặc `x-fleet-token` phải nhận `BusMsg`; `?token=` chỉ hợp lệ cho `/ws*`,
    `GET /api/plans?token=` → 401.
11. DSH: `dshChatEntry()` phải tìm được `plugins/dsh-chat/bin/dsh-chat.mjs` trong cả layout source và
    portable; bridge từ chối runtime version khác `0.2.2-rc.1|rc.2` (assert trên stub `-V`, không cài gì).
12. `parseNativeSample` phải từ chối mẫu có `sampledAt` lệch > 15 s và mẫu thiếu
    `appMemoryBytes/agentMemoryBytes`.
13. `listAgentModels` với CLI giả trả `warning` phải cho `verified:false` (DSH) — không dùng danh sách
    thiếu để từ chối route còn lại (`server/model-list.ts:104–107`).

Đo baseline (main agent chạy, không thuộc báo cáo này):

- Khởi động cold/warm, RAM nhàn rỗi, CPU nhàn rỗi, kích thước portable — dùng đúng bảng mục 7 của
  plan renew; số công bố của 2.7.39 là **portable 152,451 MiB**, **ZIP 86.897.257 bytes**
  (ghi trong `docs/releases/2.7.39.md`), và bản đó tự ghi **chưa đạt** mục tiêu `<115 MB`.
- Slint preview: EXE ~15,52 MiB, ZIP ~7,91 MiB (`native-slint/README.md`) — **không so sánh trực tiếp**
  với bản desktop vì chưa gồm backend.

---

## 10. Ranh giới ownership

| Vùng | Chủ sở hữu hiện tại | Bằng chứng |
| --- | --- | --- |
| Tiến trình server | desktop spawn `runtime\node.exe` với `FLEET_DATA_DIR/FLEET_DESKTOP/NODE_ENV`, giữ `Mutex Local\AgentFleet-<hash(dataDir)>` một instance/thư mục dữ liệu | `desktop/FleetRuntime.cs:55–56`, `desktop/Program.cs:20–34` |
| Tiến trình agent | server (`TaskService.active` + `AbortController` + `killTree(pid)`), chỉ kill cây của lượt đó | `server/service.ts:424–436`, `server/process.ts:60–71` |
| Cổng/token | desktop chọn cổng ngẫu nhiên và ghi token mới mỗi lần chạy | `desktop/FleetRuntime.cs:79–87` |
| Terminal PTY | `PtyManager` (một PTY/task, buffer 200 KiB) và `DashboardTerminals` (max 8, TTL 60 s, grace 5 phút) | `server/pty.ts:119–142`, `server/dashboard.ts:340–493` |
| Ghi SQLite | Duy nhất tiến trình server (`Store` mở `DatabaseSync`, WAL, `busy_timeout 5000`) | `server/store.ts:97–103` |
| Worktree/branch | server; khóa theo `git-common-dir` của repo gốc | `server/worktree.ts:28–32` |
| Runtime DSH | Bridge (JS) gọi runtime DSH **đã cài**; Fleet không viết lại engine/provider | `server/dsh-chat.ts`, `server/adapters/dsh.ts:178–193` |
| Preferences UI | Trình duyệt (`localStorage`) + desktop (`desktop-settings.json`) qua `fleet:set-*` | `web/src/appearance.ts`, `desktop/DesktopPreferences.cs` |

`PtyManager.openTarget(taskId, undefined, …)` trả lại session đang sống (reconnect không mất shell);
khi core/server restart, session mất. Đây là baseline Node cần giữ khi port, **chưa phải**
bằng chứng Gate G1 của Rust đã đạt.

---

## 11. Điểm chưa xác định (không suy đoán)

Những điều dưới đây báo cáo **không** kết luận; cần main agent xác minh bằng cách chạy đo:

1. **Số test / thời gian chạy thực tế** của working tree 2.7.39: báo cáo chỉ trích dẫn số công bố trong
   `docs/releases/2.7.39.md` cho bản 2.7.39, chưa tự chạy `vitest`.
2. **Version CLI thật đang cài** (Codex/Qoder/AGY/OpenCode/DSH) trên máy này: guide ghi nhận ngày
   03/11 và 13/11/2026; không có `--version` nào được chạy trong lượt này.
3. **Hành vi runtime DSH ngoài suy luận từ code**: chỉ suy ra từ `dsh-chat.mjs`, `server/adapters/dsh.ts`
   và fixture `server/adapters/__fixtures__/dsh/basic.jsonl`. Chưa xác minh IPC `state/ready/event/final/list`
   bằng một lần chạy thật (và lượt này **không** được phép chạy).
4. **Field `effort` của dòng `{type:'model'}` DSH**: bridge in `effort` (`dsh-chat.mjs:124`), nhưng
   `createDshParser` chỉ đọc `model` → effort bị bỏ. Chưa rõ đây là chủ ý hay thiếu sót.
5. **`/api/dashboard` cho preview Slint**: `native-slint` hiện dùng `GET /api/tasks` + `/api/tasks/:id/runs`
   + `/api/runs/:id/events?tail=250` và `/ws/terminal` (`native-slint/src/backend.rs:64–91`); chưa có
   hỗ trợ `/api/dashboard/check`, model list, eval, usage-report. Đây là khoảng trống đã biết, không phải
   "đã có".
6. **Định nghĩa "expected/hợp lệ" của `networkMin` watchdog**: regex `NETWORK_COMMAND` trong
   `server/runner.ts:25` là heuristic; chưa đo tỉ lệ false positive/negative.
7. **Backup/rollback dữ liệu sang profile native** (`%LOCALAPPDATA%\AgentFleetNative\`): plan renew
   mục 8 nói là **đề xuất**, chưa có code; báo cáo này không tạo profile nào.
8. **`renew-agent.mjs` chưa được track** (`git status` = `??`): fixture do main agent tạo trong
   cùng đợt; sau khi DeepSeek kiểm kê, đã được dùng bởi `scripts/renew-contract.mts` và
   `test/renew/contract.test.ts`, đồng thời output dùng trong Rust protocol tests.
9. **Mục "startup-error.json"**: chỉ suy ra từ `server/startup-report.ts` được import và dùng
   (`clearStartupReport`, `writeStartupReport`, `redact` — `server/main.ts:11,81,126`) cùng
   `cli/client.ts:90`; chưa đọc nội dung file thật.
10. **`dashboard.opencode.keyPoolConfig`** và `server/key-pools.ts` (12 KB): chưa đọc chi tiết trong lượt
    này, nên chưa khẳng định nội dung pool key/limit. Không đọc file key.
11. **Số đo hiệu năng** (startup/RAM/CPU/kích thước/UI p95): chưa đo. Các con số trong bảng mục 7 của
    plan renew là **mục tiêu đề xuất**, không phải kết quả.

---

## 12. Ghi chú vận hành khi đọc báo cáo này

- HEAD (`491fcda`, v2.7.35) **không** chứa phần lớn những gì mô tả ở đây; mọi đường dẫn/symbol ở trên
  thuộc **working tree 2.7.39**. Worktree mới tạo từ HEAD sẽ thiếu các thay đổi này.
- DeepSeek không commit, không tạo worktree, không gọi agent khác và không đọc file bí mật.
  Hai file thử ghi rỗng do DeepSeek tạo đã được main agent chuyển vào `.tmp` để giữ bằng chứng,
  không đưa vào source phát hành.
- Main agent đã chạy bridge thật `DSH Chat 0.3.0 / runtime 0.2.2-rc.2` để giao chính việc
  kiểm kê này qua route `tokenharbor/deepseek-v4.1-flash:free`, effort high; session hoàn thành.
  Các mục "chưa chạy" bên trên là phạm vi kiểm kê của DeepSeek, không phủ nhận kết quả
  kiểm chứng riêng của main agent ghi trong `docs/releases/2.7.40.md`.
