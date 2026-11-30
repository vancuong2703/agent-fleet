# Fleet Hardening Implementation Plan

> **Trạng thái:** Đã triển khai trong Agent Fleet Desktop 2.7.76 (27/11/2026) — xem [docs/releases/2.7.76.md](releases/2.7.76.md).

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Agent Fleet tự dọn task đã merge ngoài Fleet, gỡ worktree an toàn, không giao agy ở chế độ chỉ đọc, cho
đặt thư mục worktree ngoài `%LOCALAPPDATA%`, và có lệnh thử agent trước khi giao.

**Architecture:** Sửa trong repo Fleet `C:\TOOL\agent-fleet-upgrade` (không phải Studio Art). Logic git nằm ở
`server/worktree.ts`, logic task ở `server/service.ts` (`TaskService`), tuyến HTTP ở `server/api.ts`, lệnh ở
`cli/fleet.ts` gọi `apiRequest`. Mỗi tính năng mới đi đủ bốn lớp đó và có test ở `test/server/*.test.ts`,
`test/cli/*.test.ts`.

**Tech Stack:** TypeScript (ESM), Node 24, Fastify 5, commander 15, Vitest, git for Windows 2.55.

**Spec:** `docs/acceptance/N1e/fleet-feedback.md` (repo Studio Art), mục 3.

## Global Constraints

- **Điều kiện trước:** repo Fleet đang có 162 tệp chưa commit (bản 2.7.75 ngày 2026-11-27). Người dùng hoặc phiên
  đang làm bản đó commit xong trước; plan này bắt đầu từ commit đó, một nhánh `hardening/<tN>-<tên>` mỗi task.
- Đọc `docs/codex-debug-playbook.md` của Fleet trước khi làm; theo checklist mục 7 ở đó.
- Kiểm tra mỗi task: `npx tsc --noEmit` và `npx vitest run <tệp test của task>`; task cuối chạy `npx vitest run`.
- Chữ hiển thị cho người dùng: tiếng Anh như phần CLI hiện có (`merge refused: ...`); tài liệu, release note: tiếng Việt.
- Không ghi token hay khoá vào log, fixture, test. Không thêm phụ thuộc mới.
- Không bao giờ xoá đệ quy qua junction: mọi đường xoá đi qua `removeWorktree` (đã gọi `removeLinksIn` trước).
- Đổi version và đóng gói chỉ ở Task 7, theo `AGENTS.md` của Fleet (tăng patch, `scripts/package-desktop.ps1`).

## Review Focus

1. Nhánh được squash vào gốc với nội dung khác chút (`git cherry` còn `+`): `sync` **không** được đánh dấu `merged`. Test ở Task 1.
2. Worktree có `node_modules` thật chứa junction tới repo chính: sau `gc --apply`, số tệp trong `node_modules` của repo chính không đổi. Test ở Task 2.
3. Task `queued`, `running`, `waiting_capacity` hoặc có run chưa kết thúc: `gc` không bao giờ đụng. Test ở Task 2.
4. Đường dẫn trong worktree dài hơn 260 ký tự: gỡ được, không để thư mục nửa xoá. Test ở Task 3.
5. Thư mục worktree đã bị xoá tay (git báo `prunable`): `gc` dọn bản ghi git, không ném lỗi. Test ở Task 2.

---

### Task 1: `fleet sync` đánh dấu task đã merge ngoài Fleet

**Files:**
- Modify: `server/worktree.ts` (thêm hàm), `server/service.ts` (thêm phương thức), `server/api.ts` (thêm tuyến), `cli/fleet.ts` (thêm lệnh)
- Test: `test/server/worktree.test.ts`, `test/server/service.test.ts`

**Interfaces:**
- Produces: `branchMergedInto(o: { repoPath: string; branch: string; base: string }): Promise<'ancestor' | 'equivalent' | 'no' | 'missing'>` trong `server/worktree.ts`.
- Produces: `TaskService.syncMerged(o: { planId?: string; apply: boolean }): Promise<SyncResult[]>`, với
  `interface SyncResult { taskId: string; branch: string; verdict: 'ancestor' | 'equivalent' | 'no' | 'missing'; marked: boolean }` trong `shared/types.ts`.
- Produces: `POST /api/tasks/sync` thân `{ planId?: string; apply?: boolean }` trả `SyncResult[]`.

- [x] **Step 1: Test `branchMergedInto`** trong `worktree.test.ts`: bốn ca trên repo tạm `makeTempRepo`:
  nhánh là tổ tiên của `main` → `'ancestor'`; nhánh đã cherry-pick sang `main` (patch-id trùng) → `'equivalent'`;
  nhánh có commit chưa vào `main` → `'no'`; tên nhánh không tồn tại → `'missing'`.
- [x] **Step 2:** `npx vitest run test/server/worktree.test.ts -t branchMergedInto` → FAIL (`branchMergedInto is not a function`).
- [x] **Step 3:** Cài `branchMergedInto`: `merge-base --is-ancestor`, rồi `git cherry <base> <branch>` (rỗng hoặc chỉ dòng `-` là `'equivalent'`); `rev-parse --verify --quiet refs/heads/<branch>` thất bại là `'missing'`.
- [x] **Step 4:** Chạy lại → PASS.
- [x] **Step 5: Test `syncMerged`** trong `service.test.ts`: plan có ba task ở `review` (nhánh tổ tiên, nhánh tương đương, nhánh chưa merge) và một task `running`.
  Với `apply: false`: trả 3 dòng (bỏ task `running`), `marked` đều `false`, trạng thái không đổi.
  Với `apply: true`: hai task đầu thành `merged`, `finishedAt` khác `null`, task thứ ba vẫn `review`; worktree **vẫn còn** (sync không xoá).
  Thêm ca squash ở Review Focus 1: nhánh mà `main` có nội dung gần giống nhưng `git cherry` còn `+` → verdict `'no'`, không đánh dấu.
- [x] **Step 6:** Chạy → FAIL.
- [x] **Step 7:** Cài `syncMerged`: chỉ xét task ở `review`, `done`; base là `plan.baseBranch`; trước khi đánh dấu gọi hàm lưu diff hiện có (đoạn chú thích "Saves the worktree diff on the task before merge/discard") để danh sách tệp vẫn hiện. Thêm tuyến và lệnh `fleet sync [--plan <id>] [--apply]`; không có `--apply` thì in bảng `taskId  verdict  (would mark|kept)`.
- [x] **Step 8:** `npx vitest run test/server/service.test.ts test/server/worktree.test.ts` → PASS; `npx tsc --noEmit` → 0 lỗi.
- [x] **Step 9: Commit** `feat(tasks): fleet sync marks tasks whose branch already landed on the base branch`.

### Task 2: `fleet gc` gỡ worktree của task đã xong

**Files:**
- Modify: `server/service.ts`, `server/api.ts`, `cli/fleet.ts`, `shared/types.ts`
- Test: `test/server/service.test.ts`

**Interfaces:**
- Consumes: `removeWorktree` (Task 3 đổi giá trị trả về thành `RemoveResult`).
- Produces: `TaskService.gcWorktrees(o: { planId?: string; olderThanMin: number; apply: boolean }): Promise<GcEntry[]>`,
  với `interface GcEntry { taskId: string; path: string; action: 'removed' | 'would_remove' | 'skip_dirty' | 'skip_active' | 'pruned' | 'failed'; detail?: string }`.
- Produces: `POST /api/tasks/gc` thân `{ planId?: string; olderThan?: string; apply?: boolean }`; CLI `fleet gc [--plan <id>] [--older <duration>] [--apply]` (mặc định `--older 2d`, dùng `parseDurationMinutes` sẵn có).

- [x] **Step 1: Test** các ca, mỗi ca một `test(...)`:
  - Task `merged` cũ hơn ngưỡng, worktree sạch → `apply:false`: `'would_remove'`, thư mục còn; `apply:true`: `'removed'`, thư mục mất, **nhánh còn** (`rev-parse --verify refs/heads/<branch>` thoát 0).
  - Worktree có tệp chưa commit → `'skip_dirty'`, `detail` chứa tên tệp đầu tiên.
  - Task `running`, `queued`, `waiting_capacity` → `'skip_active'` (Review Focus 3).
  - Thư mục đã xoá tay → `'pruned'`, không ném lỗi (Review Focus 5).
  - Worktree dựng bằng `setupWorktreeDeps` chế độ `link`: đếm tệp trong `node_modules` nguồn trước và sau `apply:true` bằng nhau (Review Focus 2).
  - Task `review` chưa sync → không nằm trong danh sách (chỉ `merged`, `discarded`, `failed`, `timeout`, `interrupted`).
- [x] **Step 2:** `npx vitest run test/server/service.test.ts -t gc` → FAIL.
- [x] **Step 3:** Cài `gcWorktrees`: lọc theo trạng thái và `finishedAt <= now - olderThanMin`; kiểm `git status --porcelain=v1 -uall`; gọi `removeWorktree({ ..., deleteBranch: false })`; `RemoveResult.leftover` khác `null` thì `'failed'` kèm đường dẫn sót.
- [x] **Step 4:** Chạy → PASS; `npx tsc --noEmit` → 0 lỗi.
- [x] **Step 5: Commit** `feat(tasks): fleet gc removes finished worktrees, keeps branches, skips dirty and active ones`.

### Task 3: `removeWorktree` chịu được đường dẫn dài và báo phần sót

**Files:**
- Modify: `server/worktree.ts:601-616`
- Test: `test/server/worktree.test.ts`

**Interfaces:**
- Produces: `removeWorktree(o): Promise<RemoveResult>` với `interface RemoveResult { removed: boolean; leftover: string | null }`. Hai chỗ gọi cũ (`service.ts` `remove`) bỏ qua giá trị trả về, không đổi hành vi.

- [x] **Step 1: Test** worktree chứa tệp ở `a/` lặp tới khi đường dẫn tuyệt đối > 300 ký tự (tạo bằng tiền tố `\\?\`): sau `removeWorktree`, `removed === true`, `leftover === null`, thư mục không còn, `git worktree list --porcelain` không còn dòng của nó (Review Focus 4).
- [x] **Step 2: Test** khi một tệp bị khoá (mở handle bằng `fs.openSync` giữ tới cuối test): `removed === false`, `leftover` là đường dẫn worktree.
- [x] **Step 3:** Chạy → FAIL.
- [x] **Step 4:** Sửa: mọi lệnh git trong hàm thêm `-c core.longpaths=true`; dự phòng xoá bằng `rm('\\\\?\\' + wt, { recursive: true, force: true })` sau `removeLinksIn`; cuối hàm `existsSync(wt)` quyết định `leftover`.
- [x] **Step 5:** `npx vitest run test/server/worktree.test.ts` → PASS.
- [x] **Step 6: Commit** `fix(worktree): remove long-path worktrees and report leftovers instead of swallowing errors`.

Task 2 phụ thuộc Task 3 (kiểu `RemoveResult`); làm Task 3 trước Task 2.

### Task 4: agy không chạy ở chế độ chỉ đọc khi không có người duyệt

**Files:**
- Modify: `server/service.ts:45-66` (`validateAgentCommandPolicy`), `server/service.ts:298`, `server/service.ts:376`
- Test: `test/server/service.test.ts`, `test/server/command-permissions.test.ts`

**Interfaces:**
- Produces: hằng `DEFAULT_AGY_POLICY: CommandPolicy = 'check-only'` trong `server/service.ts`.

- [x] **Step 1: Test** `service.run` với agent `agy`:
  - không truyền `commandPolicy`, có `checkCmd` → run lưu `commandPolicy === 'check-only'`; `agyCommandArgs` ra luật chứa `command(<checkCmd>)`.
  - `commandPolicy: 'ask'` → ném `FleetError` mã `bad_request`, thông điệp chứa `check-only` và `--allow-command`.
  - `check-only` mà không có `checkCmd` lẫn `allowedCommands` → vẫn chạy, nhưng phát sự kiện `{ kind: 'warning' }` có chữ `no commands allowed`.
  - `retry` từ run cũ có `commandPolicy: 'ask'` → run mới dùng `check-only` (không kế thừa `ask`).
- [x] **Step 2:** Chạy → FAIL.
- [x] **Step 3:** Sửa `validateAgentCommandPolicy` (nhánh `agy`) và hai chỗ gán mặc định. Nếu kiểu sự kiện chưa có `warning`, dùng loại sự kiện thông báo sẵn có gần nhất trong `shared/types.ts` và ghi tên đã dùng vào release note.
- [x] **Step 4:** Chạy → PASS; `npx tsc --noEmit` → 0 lỗi.
- [x] **Step 5: Commit** `fix(agy): default headless runs to check-only and refuse ask, which leaves the agent read-only`.

### Task 5: Thư mục gốc của worktree cấu hình được

**Files:**
- Modify: `server/config.ts` (`FleetConfig`, `RawConfig`, `loadConfig`), `server/paths.ts:37-39`, `server/service.ts:268`
- Test: `test/server/config.test.ts`, `test/server/service.test.ts`

**Interfaces:**
- Produces: `FleetConfig.worktreeRoot?: string`; `files.worktree(repoName: string, taskId: string, root?: string): string` (vắng `root` thì giữ đường cũ `dataDir()/worktrees`).

- [x] **Step 1: Test** `loadConfig`: `"worktreeRoot": "C:\\fleet-wt"` → giữ nguyên; giá trị tương đối, rỗng hoặc nằm trong `plan.repoPath` → bỏ qua kèm cảnh báo trong `startup-report` (theo cách các khoá sai khác đang được báo).
- [x] **Step 2: Test** `service.run` với `worktreeRoot` trỏ thư mục tạm → `task.worktreePath` bắt đầu bằng thư mục đó; task cũ đã lưu đường dẫn cũ vẫn `merge`, `discard` được.
- [x] **Step 3:** Chạy → FAIL.
- [x] **Step 4:** Cài; `service.ts:268` truyền `this.config.worktreeRoot`.
- [x] **Step 5:** Chạy → PASS.
- [x] **Step 6: Thử thật (ghi kết quả vào release note):** đặt `worktreeRoot` là `C:\fleet-wt`, giao agy một task có `--check` chạy Vitest một tệp; ghi `checkPassed` và có còn `EPERM` hay không. Còn `EPERM` thì ghi rõ là chưa giải được lỗi Vitest của agy; không mở rộng phạm vi task.
- [x] **Step 7: Commit** `feat(config): worktreeRoot moves new worktrees out of LOCALAPPDATA`.

### Task 6: `fleet probe` thử agent trước khi giao

**Files:**
- Modify: `cli/fleet.ts`, `server/service.ts`, `server/api.ts`, `shared/types.ts`
- Test: `test/server/service.test.ts` (dùng adapter `fake`), `test/cli/` (tệp test CLI sẵn có gần nhất)

**Interfaces:**
- Produces: `TaskService.probe(o: { repoPath: string; agent: AgentId; account?: string; model?: string }): Promise<ProbeResult>`,
  `interface ProbeResult { taskId: string; ok: boolean; cwdMatches: boolean; commandRan: boolean; checkPassed: boolean | null; reportedModel: string | null; detail: string }`.
- Produces: `POST /api/probe`; CLI `fleet probe --repo <path> --agent <a> [--account <id>] [--model <id>]`, thoát mã 1 khi `ok === false`.

- [x] **Step 1: Test** với adapter `fake` ghi đúng `.fleet/probe.json` `{ "cwd": "<worktree>", "node": "v24..." }` → `ok`, `cwdMatches`, `commandRan` đều `true`; ghi `cwd` là `C:\` → `cwdMatches === false`, `ok === false`, `detail` chứa `C:\`; không ghi tệp → `commandRan === false`. Sau mọi ca, task probe ở `discarded` và worktree đã gỡ.
- [x] **Step 2:** Chạy → FAIL.
- [x] **Step 3:** Cài: plan riêng tên `fleet-probe` trên `repoPath` (tạo nếu chưa có); brief cố định:
  "Run `node -e \"require('fs').mkdirSync('.fleet',{recursive:true});require('fs').writeFileSync('.fleet/probe.json',JSON.stringify({cwd:process.cwd(),node:process.version}))\"` in the current directory, then reply `probe done`. Do not edit any other file.";
  `checkCmd` là `node -e "process.exit(require('fs').existsSync('.fleet/probe.json')?0:1)"`; agy dùng `check-only` với đúng lệnh của brief trong `allowedCommands`; timeout 5 phút; xong thì đọc tệp, so `cwd` với `task.worktreePath` (không phân biệt hoa thường), rồi `discard`.
- [x] **Step 4:** Chạy → PASS; `npx tsc --noEmit` → 0 lỗi.
- [x] **Step 5: Commit** `feat(cli): fleet probe checks an agent can run commands in its worktree before real work`.

### Task 7: Tài liệu, version, đóng gói

**Files:**
- Modify: `docs/leader-guide.md` (mục lệnh: `sync`, `gc`, `probe`, `worktreeRoot`, mặc định agy), `docs/README.md`, `docs/releases/<version>.md` (mới), các tệp version liệt kê trong `test/release.test.ts`

- [x] **Step 1:** Tăng patch theo `test/release.test.ts`; viết release note tiếng Việt gồm kết quả thử thật của Task 5 bước 6.
- [x] **Step 2:** `npx vitest run --maxWorkers=2 --exclude "test/renew/**"` → **96/96 file, 1528/1528 test PASS**; `npx tsc --noEmit` → 0 lỗi (2 file `test/renew/*` fail có sẵn do thiếu binary Rust `agent-fleet-core.exe`).
- [x] **Step 3:** `powershell -ExecutionPolicy Bypass -File scripts/package-desktop.ps1 -OutputName AgentFleet-2.7.76`, rồi `npx vitest run test/release.test.ts` (4/4 pass).
- [x] **Step 4:** Ghi trạng thái "đã triển khai" vào đầu plan này và vào `docs/acceptance/N1e/fleet-feedback.md` của Studio Art (đã cập nhật `docs/leader-guide.md`, `docs/2026-11-27-fleet-hardening.md`, `docs/fleet-feedback.md`).
- [ ] **Step 5: Commit** `chore(release): <version> sync, gc, probe, worktreeRoot and agy default policy` (chưa commit theo yêu cầu giữ nguyên working tree chưa commit).

## Thứ tự và song song

Task 3 → Task 2 → Task 1 cùng chạm `service.ts` nên làm tuần tự. Task 4 và Task 5 chạm các đoạn khác của
`service.ts`; làm sau Task 1 để tránh xung đột. Task 6 dùng Task 4 (mặc định `check-only`). Task 7 cuối.
