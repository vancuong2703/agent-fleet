# Phần 1 — Dữ liệu model & token: kế hoạch triển khai

> **Dành cho agent thực thi:** làm từng task theo checklist `- [ ]`, đúng thứ tự các bước TDD. Mỗi task được
> giao qua Agent Fleet, chạy trong một worktree riêng. Chỉ sửa các file liệt kê trong task của mình.

**Trạng thái (11/11/2026): ĐÃ TRIỂN KHAI — phần 1 ship trong [2.7.7](../../releases/2.7.7.md) (09/11/2026).**
Các ô `- [ ]` bên dưới **chưa được đánh dấu**: plan này được dùng làm bản đặc tả và công cụ giao việc, không phải
bảng theo dõi tiến độ. Nguồn sự thật về kết quả là release note, không phải các ô này.
Bằng chứng còn trong mã: `server/store.ts` (`run_model_usage`, `quota_samples`), `server/model-usage.ts`,
`server/model-catalog.ts`, `server/model-list.ts`, `server/usage-recorder.ts`, `server/token-meter.ts`,
`server/calibration.ts`, `web/src/components/ModelPicker.tsx`, `web/src/ui/ModelManager.tsx`,
`web/src/ui/TokenTab.tsx`, `test/e2e/model-select.spec.ts`.
Kiểm chứng lại 11/11/2026: `npx tsc --noEmit` PASS, `npx vitest run` 954/954 PASS.
Phần 2–5 của chuỗi (xem [§7 trong spec](../specs/2026-11-09-model-token-data-design.md)) **chưa làm**.

**Mục tiêu:** chọn được model khi tạo job; lưu token và chi phí theo từng cặp (run, model); ước tính chi phí
trên 1M token cho Qoder (credit), Codex và AGY (% hạn mức).

**Kiến trúc:**
- Bảng mới `run_model_usage` nhận dữ liệu từ một recorder gắn vào luồng sự kiện của runner.
- Qoder được đo token bằng `gpt-tokenizer`.
- % hạn mức: Codex lấy từ file rollout; AGY lấy qua PTY. Mẫu được lưu vào `quota_samples`.
- Tỉ lệ hiệu chỉnh được tính lúc đọc.
- Model chọn tay ghi đè `--model` trong `extraArgs`.

**Công nghệ:** TypeScript, Node `node:sqlite`, Fastify, React, vitest, Playwright, `gpt-tokenizer`.

**Spec:** `docs/superpowers/specs/2026-11-09-model-token-data-design.md`. Đọc spec trước task của mình.

## Ràng buộc chung

- Dữ liệu thiếu thì để `null`, **không bao giờ ghi 0** thay vào.
- Nguồn token chỉ có hai giá trị, `reported` và `measured`. Nguồn credit chỉ có hai giá trị, `reported` và
  `converted`.
- Ngưỡng "đủ mẫu": Qoder ≥ 3 run có credit thật; Codex và AGY ≥ 5 mẫu có Δ% > 0.
- Cửa sổ hiệu chỉnh: 30 ngày.
- Mẫu nhiễu: Δ%/token lớn hơn 3 × trung vị của cùng (agent, model, window).
- Cache danh sách model: 24 giờ. Ảnh chụp PTY của AGY được dùng lại nếu mới hơn 60 giây.
- Không đưa token hay API key vào log, fixture hoặc test.
- Chữ trên giao diện viết bằng tiếng Việt.
- Lệnh kiểm tra của mọi task: `npx tsc --noEmit` và `npx vitest run`. Task giao diện chạy thêm
  `npm run test:e2e`.
- Không bump version, không đóng gói. Main agent làm việc đó sau cùng.

## Trọng tâm review

1. Model id độc hại, ví dụ `-rf`, `--x`, có dấu cách hoặc dấu `;`, phải bị từ chối (400) trước khi tới
   spawn. Test nằm ở Task 4.
2. Retry khi model của lần chạy trước không còn trong danh sách CLI: vẫn chạy được, gắn `verified: false`.
   Không được lỗi. Test nằm ở Task 4.
3. Run Qoder vừa có token báo thật (khác 0) vừa có token tự đo: không được cộng hai lần, số `reported` thắng.
   Test nằm ở Task 7.
4. Run bị ngắt (`interrupted`/`timeout`) hoặc server khởi động lại giữa chừng: các dòng usage đã ghi vẫn
   giữ; không tạo `quota_samples` cho run đó. Test nằm ở Task 7.
5. Run kéo dài qua nửa đêm: `day` lấy theo sự kiện usage đầu tiên của cặp (run, model). Test nằm ở Task 1.

---

## Thứ tự và phân công

| Đợt | Task | Agent | Cần xong trước |
|---|---|---|---|
| 1 | T1 Kiểu dữ liệu & store | Codex | — |
| 2 | T2 Adapter đọc đủ token | Qoder | T1 |
| 2 | T3 Bộ đo token Qoder | OpenCode | T1 |
| 2 | T4 Chọn model: danh sách, ẩn/ghim, API, ghi đè cờ | Codex | T1 |
| 2 | T5 Hiệu chỉnh & mẫu hạn mức (module thuần) | Qoder | T1 |
| 2 | T6 Nạp dữ liệu cũ | OpenCode | T1 |
| 3 | T7 Nối dây: recorder, meter, lấy mẫu, quy đổi, API usage | Codex | T2–T6 |
| 3 | T8 Giao diện | OpenCode | T4 (dùng hợp đồng API của T7) |
| 4 | Kiểm thử e2e, chạy thật, đóng gói | main agent | T7, T8 |

Merge mỗi đợt vào nhánh tích hợp trước khi bắt đầu đợt sau. Các task trong cùng một đợt không sửa trùng file.

---

### Task 1: Kiểu dữ liệu & store

**Files:**
- Modify: `shared/types.ts`
- Create: `shared/model-data.ts`
- Modify: `server/store.ts` (schema ở khoảng dòng 83–132; `createRun` ở dòng 247)
- Test: `test/server/store.test.ts`

**Interfaces — tạo ra:**
- Thay đổi trong `shared/types.ts`:
  - `Run.model: string | null`.
  - Sự kiện `usage` thêm `cachedInputTokens?: number; reasoningTokens?: number; tokenSource?: 'reported' | 'measured'`.
  - Sự kiện `model`: `source?: 'reported' | 'configured' | 'selected'`.
  - `BusMsg` thêm `{ type: 'modelUsage'; taskId: string; row: RunModelUsage }`.
- `shared/model-data.ts`:
```ts
export type TokenSource = 'reported' | 'measured';
export type CreditSource = 'reported' | 'converted';
export type RateUnit = 'credit' | 'pct5h' | 'pctWeek';
export interface RunModelUsage { runId: string; taskId: string; agent: AgentId; model: string; provider: string | null; day: string;
  inputTokens: number | null; cachedInputTokens: number | null; outputTokens: number | null; reasoningTokens: number | null;
  tokenSource: TokenSource; credits: number | null; billable: boolean | null; creditSource: CreditSource | null; updatedAt: number }
export type ModelUsageDelta = Omit<RunModelUsage, 'updatedAt'>;
export interface QuotaSample { id: string; runId: string; agent: AgentId; model: string; group: string; window: '5h' | 'week';
  beforeUsedPct: number; afterUsedPct: number; deltaPct: number; tokens: number; beforeAt: number; afterAt: number;
  resetAt: number | null; excluded: boolean; reason: string | null }
export type ModelRates = Partial<Record<RateUnit, number>>;
export interface CalibratedRate { unit: RateUnit; per1M: number | null; samples: number; enough: boolean }
export interface AgentModel { id: string; label: string; pinned: boolean; hidden: boolean; manualRates: ModelRates;
  calibrated: CalibratedRate[]; tokens7d: number | null }
export interface AgentModelList { agent: AgentId; defaultModel: string | null; verified: boolean; fetchedAt: number | null; models: AgentModel[] }
```
- Các method mới của `Store`:
  - `createRun(r & { model?: string | null })`
  - `addModelUsage(d: ModelUsageDelta): RunModelUsage`
  - `listModelUsage(f: { runId?: string; taskId?: string; agent?: AgentId; sinceDay?: string }): RunModelUsage[]`
  - `addQuotaSample(s: Omit<QuotaSample, 'id'>): QuotaSample`
  - `listQuotaSamples(f: { agent: AgentId; sinceMs: number }): QuotaSample[]`

- [ ] **Bước 1: Viết test lỗi** trong `test/server/store.test.ts`:
  - `createRun with model persists it; without model returns null`.
  - `addModelUsage upserts by (runId, model)`:
    - Lần 1 gửi `{inputTokens: 10, outputTokens: null}`, lần 2 gửi `{inputTokens: 5, outputTokens: 3}`.
    - Mong đợi: `inputTokens === 15`, `outputTokens === 3`, chỉ có 1 dòng.
  - `addModelUsage keeps null when every delta is null`: `cachedInputTokens` vẫn là `null`, không phải `0`.
  - `addModelUsage keeps first day`:
    - Lần 1 `day: '2026-11-09'`, lần 2 `day: '2026-11-10'`.
    - Mong đợi: `day === '2026-11-09'` (trọng tâm review #5).
  - `addModelUsage sums credits; billable last-write-wins`.
  - `opening an old database migrates`: tạo DB theo schema cũ (bảng `runs` không có cột `model`), mở bằng
    `Store`, rồi `listModelUsage({})` trả về `[]`.
  - `quota samples round-trip and filter by agent and sinceMs`.
- [ ] **Bước 2:** `npx vitest run test/server/store.test.ts`. Mong đợi: các test mới FAIL.
- [ ] **Bước 3:** Cài đặt schema và các method.
  - Upsert dùng `INSERT … ON CONFLICT(runId, model) DO UPDATE`.
  - Cộng dồn dạng `COALESCE(old, 0) + new` chỉ khi `new IS NOT NULL`, nếu không thì giữ `old`.
  - Cột `day` không bị ghi đè khi update.
  - Migration theo kiểu đang dùng ở `store.ts:131-132`.
- [ ] **Bước 4:** `npx vitest run test/server/store.test.ts` và `npx tsc --noEmit`. Mong đợi: PASS.
- [ ] **Bước 5:** Commit `feat(store): run_model_usage, quota_samples, runs.model`.

---

### Task 2: Adapter đọc đủ token

**Files:**
- Modify: `server/adapters/util.ts:83`, `server/adapters/codex.ts:51`, `server/adapters/opencode.ts:64`,
  `server/adapters/agy.ts:98`
- Test: `test/server/adapters.test.ts`

**Interfaces — dùng:** các trường mới của sự kiện `usage` (Task 1).
**Interfaces — tạo ra:**
`usageFrom(record, keys: { input?; output?; cost?; cached?: string; reasoning?: string })`. Các sự kiện usage
do adapter phát ra mang `tokenSource: 'reported'` khi có ít nhất một trường token.

- [ ] **Bước 1: Viết test lỗi**, dùng fixture sẵn có:
  - `codex maps cached and reasoning`: fixture `codex/success.stdout.txt` cho
    `cachedInputTokens === 26880`, `reasoningTokens === 56`, `inputTokens === 37828`, `outputTokens === 158`.
  - `opencode maps cache.read and reasoning`: fixture opencode cho `cachedInputTokens === 256`,
    `reasoningTokens === 0`.
  - `agy maps cache_read_tokens and thinking_tokens from step_update without double counting result`: tổng
    `inputTokens` của tất cả sự kiện delta + cumulative không vượt quá giá trị trong `result.usage`.
  - `qoder zero tokens are not reported`: fixture `qodercli/success.stdout.txt` không có sự kiện usage nào
    mang `tokenSource: 'reported'` với token bằng 0.
- [ ] **Bước 2:** `npx vitest run test/server/adapters.test.ts`. Mong đợi: FAIL.
- [ ] **Bước 3:** Cài đặt.
  - Với AGY: `step_update.usage` phát sự kiện `usageScope: 'delta'` có `usageId` theo step; `result.usage`
    phát `usageScope: 'cumulative'`.
  - Runner hiện đã xử lý cumulative bằng cách ghi đè (`runner.ts:127`).
- [ ] **Bước 4:** Chạy test và `tsc`. Mong đợi: PASS.
- [ ] **Bước 5:** Commit `feat(adapters): cached/reasoning tokens for codex, opencode, agy`.

---

### Task 3: Bộ đo token Qoder

**Files:**
- Create: `server/token-meter.ts`
- Modify: `package.json`, `package-lock.json` (thêm dependency `gpt-tokenizer`, phiên bản ổn định mới nhất đã phát hành ≥ 2 tuần)
- Test: `test/server/token-meter.test.ts`

**Interfaces — tạo ra:**
- `countTokens(text: string): number | null`:
  - Dùng encoding `o200k_base`.
  - Text dài hơn 2 000 000 ký tự hoặc tokenizer lỗi → trả `null`.
  - Chuỗi rỗng → `0`.
- `createQoderMeter(brief: string): (line: string) => Extract<FleetEvent, { kind: 'usage' }>[]`:
  - Mỗi sự kiện có `tokenSource: 'measured'`, `attributionOnly: true`, `usageScope: 'delta'`, `model` (nếu
    biết), `usageId: '<messageId>:measured'`.
  - Output = text + thinking + `JSON.stringify(input)` của các `tool_use` trong tin nhắn `assistant`, đếm một
    lần cho mỗi `message.id`.
  - Input = nội dung `tool_result` trong tin nhắn `user`, cộng với brief ở tin nhắn `assistant` đầu tiên.
  - Model lấy theo tin nhắn assistant gần nhất.

- [ ] **Bước 1: Viết test lỗi:**
  - `countTokens('') === 0`.
  - `countTokens('hello world') > 0`.
  - `countTokens('x'.repeat(2_000_001)) === null`.
  - `meter on qodercli fixture emits measured events per model, never with reported source`.
  - `repeated snapshot of same message id counts once`.
  - `brief counted once as input`: `inputTokens` của sự kiện đầu ≥ `countTokens(brief)`.
- [ ] **Bước 2:** `npx vitest run test/server/token-meter.test.ts`. Mong đợi: FAIL.
- [ ] **Bước 3:** Cài đặt.
- [ ] **Bước 4:** Chạy test và `tsc`. Mong đợi: PASS.
- [ ] **Bước 5:** Commit `feat: token meter for qoder stream-json`.

---

### Task 4: Chọn model — danh sách, ẩn/ghim, API, ghi đè cờ

**Files:**
- Modify: `server/adapters/metadata.ts:119` (thêm hàm cạnh `configuredModel`)
- Create: `server/model-list.ts`
- Modify: `server/model-catalog.ts` (thêm `agents.<id>.pinned|hidden|rates` vào `model-catalog.json`, đọc
  ghi không làm mất các trường cũ)
- Modify: `server/api.ts:182` (body của `POST /api/tasks`, các route retry/continue, các route model mới)
- Modify: `server/service.ts:82,102,262-283` (truyền `model` vào run và ghi đè args)
- Modify: `cli/fleet.ts:95-107` (cờ `--model` cho `run`, `retry`, `continue`)
- Test: `test/server/model-select.test.ts`, `test/server/api.test.ts` (nếu chưa có thì tạo)

**Interfaces — dùng:** `Run.model`, `createRun({ model })`, `AgentModel`, `AgentModelList` (Task 1).
**Interfaces — tạo ra:**
- `applyModelArg(args: string[], model: string | null): string[]`:
  - `model` là null → trả lại `args` nguyên vẹn.
  - Ngược lại: bỏ `-m X`, `--model X`, `--model=X`, `-c model=X` / `--config model=X`, rồi nối thêm
    `['--model', model]`.
- `isValidModelId(id: string): boolean`: khớp `/^[A-Za-z0-9][A-Za-z0-9._:/#@+-]{0,199}$/`.
- `listAgentModels(agent: DashboardAgent, bin: string, opts?: { refresh?: boolean; now?: number }): Promise<{ ids: { id: string; label: string }[]; verified: boolean; fetchedAt: number | null }>`:
  - Cache trong bộ nhớ 24 giờ.
  - Nguồn: `opencode-cli models` (mỗi dòng một `provider/model`), `qodercli --list-models`, `agy models`
    (`id<TAB>Tên`).
  - Codex: `model` trong `~/.codex/config.toml`, cộng các model đã gặp trong `run_model_usage` của codex.
  - CLI lỗi hoặc quá 20 giây → `verified: false`, `ids` lấy từ cache cũ hoặc rỗng.
- `readModelPrefs(agent)` trả `{ pinned: string[]; hidden: string[]; rates: Record<string, ModelRates> }`.
- `updateModelPref(agent, model, patch: { pinned?: boolean; hidden?: boolean; rates?: ModelRates | null })`.
- Route mới:
  - `GET /api/agents/:id/models?refresh=1` → `AgentModelList`. Ở task này `calibrated: []` và
    `tokens7d: null`; Task 7 sẽ điền.
  - `PATCH /api/agents/:id/models/:model` → `AgentModel`.
- Route sửa: `POST /api/tasks`, retry và continue nhận `model?: string`. Retry/continue không gửi `model`
  thì dùng `model` của run trước.

- [ ] **Bước 1: Viết test lỗi:**
  - `applyModelArg replaces all flag forms`: đầu vào
    `['--model','a','-m','b','--model=c','-c','model="d"','--x']` cùng `'z'` → `['--x','--model','z']`.
  - `applyModelArg null keeps args`.
  - `isValidModelId rejects '-rf', '--x', 'a b', 'a;b', '' and accepts 'tokenharbor/deepseek-v4.1-flash-1017', 'provider/model#high'`
    (trọng tâm review #1).
  - `POST /api/tasks with invalid model → 400`.
  - `POST /api/tasks with model not in verified list → 400`.
  - `POST /api/tasks with model while list unverified → 200`, run được tạo với `model` đã gửi.
  - `retry without model reuses previous run model even if no longer listed` (trọng tâm review #2).
  - `PATCH pins/hides/unhides and persists across readModelPrefs; unrelated catalog fields untouched`.
  - `execute passes --model from run.model to adapter args`: dùng adapter `fake`, kiểm tra args đã ghi.
- [ ] **Bước 2:** `npx vitest run test/server/model-select.test.ts test/server/api.test.ts`. Mong đợi: FAIL.
- [ ] **Bước 3:** Cài đặt.
  - Trong `execute()`, gọi `applyModelArg` **trước** `agyCommandArgs`.
  - Khi `run.model` có giá trị, phát sự kiện `{ kind: 'model', model, source: 'selected' }`.
- [ ] **Bước 4:** Chạy test và `tsc`. Mong đợi: PASS.
- [ ] **Bước 5:** Commit `feat: per-job model selection with pin/hide catalog`.

---

### Task 5: Hiệu chỉnh & mẫu hạn mức (module thuần)

**Files:**
- Create: `server/calibration.ts`, `server/quota-sampler.ts`
- Test: `test/server/calibration.test.ts`, `test/server/quota-sampler.test.ts`
- Fixture: `server/adapters/__fixtures__/codex/rollout-sample.jsonl`. File này **viết tay**, gồm 3 sự kiện
  `token_count` có `rate_limits`, không chứa token hay thông tin cá nhân.

**Interfaces — dùng:** `Store.listModelUsage`, `listQuotaSamples`, `QuotaSample`, `CalibratedRate`,
`ModelRates` (Task 1); `QuotaWindow` (`shared/dashboard.ts:17`).
**Interfaces — tạo ra:**
- `calibratedRates(store: Store, agent: AgentId, model: string, nowMs: number): CalibratedRate[]`:
  - Qoder:
    - Tỉ lệ = Σ `credits` (chỉ các dòng `creditSource = 'reported'`) ÷ Σ token đo được (`input + output`)
      × 1e6, trên các dòng trong 30 ngày.
    - `samples` = số run.
  - Codex và AGY: với mỗi window `5h` → `pct5h`, `week` → `pctWeek`:
    - Tỉ lệ = Σ `deltaPct` ÷ Σ `tokens` × 1e6, chỉ tính các mẫu có `excluded = false`.
    - `samples` = số mẫu có `deltaPct > 0`.
  - OpenCode → `[]`.
  - `enough` theo ngưỡng ở phần Ràng buộc chung. `per1M` là null khi mẫu số bằng 0.
- `effectiveRate(manual: ModelRates, calibrated: CalibratedRate[], unit: RateUnit): number | null`: số nhập
  tay được ưu tiên; tiếp theo là số hiệu chỉnh khi `enough`; còn lại trả null.
- `readCodexRollout(sessionId: string, sessionsDir = ~/.codex/sessions): { window: '5h' | 'week'; beforeUsedPct: number; afterUsedPct: number; beforeAt: number; afterAt: number; resetAt: number | null }[] | null`:
  - Tìm file `rollout-*-<sessionId>.jsonl`.
  - `primary` (300 phút) → `5h`; `secondary` (10080 phút) → `week`.
  - Không tìm thấy file → `null`.
- `agyQuotaSnapshot(bin: string, now: number): Promise<QuotaWindow[]>`:
  - Gọi `buildDashboardCheck('agy', true, [await terminalStatus('agy', bin, dataDir())], now).quotaWindows`.
  - Cache 60 giây.
- `buildQuotaSamples(input: { runId; agent; model; tokens: number; startedAt: number; endedAt: number; overlappingTokens: number; windows: { group; window; beforeUsedPct; afterUsedPct; beforeAt; afterAt; resetAt }[]; history: QuotaSample[] }): Omit<QuotaSample, 'id'>[]`:
  - `deltaPct = (after - before) × tokens / (tokens + overlappingTokens)`.
  - `excluded` kèm `reason` trong các trường hợp:
    - `'reset'`: `resetAt` nằm giữa `beforeAt` và `afterAt`.
    - `'negative'`: Δ < 0.
    - `'outlier'`: Δ/token lớn hơn 3 × trung vị của `history` không bị loại (chỉ xét khi `history` có ≥ 3 mẫu).

- [ ] **Bước 1: Viết test lỗi:**
  - `qoder rate = credits/tokens*1e6`: 2 run, credit 0.2 và 0.4, token 100 000 và 200 000 → `per1M ≈ 2`;
    `enough === false` (2 < 3).
  - `measured rows without reported credits are ignored for qoder`.
  - `codex pct5h from samples; excluded ignored`.
  - `effectiveRate prefers manual`.
  - `effectiveRate null when not enough`.
  - `readCodexRollout on fixture returns first/last used_percent per window`.
  - `missing rollout → null`.
  - `buildQuotaSamples marks reset/negative/outlier`.
  - `buildQuotaSamples splits delta by overlapping tokens`: Δ=4, tokens=100, overlapping=300 → `deltaPct === 1`.
- [ ] **Bước 2:** Chạy 2 file test. Mong đợi: FAIL.
- [ ] **Bước 3:** Cài đặt. Hàm `agyQuotaSnapshot` chỉ cần test với `terminalStatus` được thay bằng stub.
- [ ] **Bước 4:** Chạy test và `tsc`. Mong đợi: PASS.
- [ ] **Bước 5:** Commit `feat: calibration and quota sampling modules`.

---

### Task 6: Nạp dữ liệu cũ

**Files:**
- Create: `server/usage-backfill.ts`
- Modify: `server/store.ts`: **chỉ** thêm một dòng gọi `backfillModelUsage` sau migration, kèm cờ đã chạy
  trong bảng meta sẵn có (hoặc bảng `meta(key, value)` mới nếu chưa có). Không sửa phần khác trong file.
- Test: `test/server/usage-backfill.test.ts`

**Interfaces — dùng:** `Store.addModelUsage`, `listModelUsage` (Task 1); log sự kiện JSONL (`store.ts:329+`).
**Interfaces — tạo ra:** `backfillModelUsage(store: Store): { runs: number; rows: number }`.
- Gom các sự kiện `usage` dạng delta có `model`, cùng `credits`, theo từng (run, model).
- `tokenSource = 'reported'`, `day` lấy theo `ts` của sự kiện đầu tiên.
- Không đo lại run cũ; token thiếu thì để `null`.
- Chỉ chạy một lần.

- [ ] **Bước 1: Viết test lỗi:**
  - `backfill creates rows from logged usage events`.
  - `backfill is idempotent (second call adds 0 rows)`.
  - `qoder old run without tokens keeps null tokens but keeps credits`.
  - `cumulative/result events are not double counted`.
- [ ] **Bước 2:** Chạy test. Mong đợi: FAIL.
- [ ] **Bước 3:** Cài đặt.
- [ ] **Bước 4:** Chạy test và `tsc`. Mong đợi: PASS.
- [ ] **Bước 5:** Commit `feat: backfill run_model_usage from event logs`.

---

### Task 7: Nối dây — recorder, meter, lấy mẫu, quy đổi, API usage

**Files:**
- Create: `server/usage-recorder.ts`
- Modify: `server/runner.ts:111-133` (gọi recorder trong `emit`; với `qodercli`, đưa từng dòng stdout qua
  `createQoderMeter`)
- Modify: `server/service.ts` (khi run kết thúc: lấy mẫu hạn mức, quy đổi credit, phát `BusMsg` `modelUsage`)
- Modify: `server/api.ts` (`GET /api/tasks/:id/model-usage`; `GET /api/agents/:id/models` điền `calibrated`
  và `tokens7d`)
- Test: `test/server/usage-recorder.test.ts`, `test/server/model-usage-api.test.ts`

**Interfaces — dùng:** toàn bộ các module của Task 1–6.
**Interfaces — tạo ra:**
- `createUsageRecorder(store: Store, ctx: { runId: string; taskId: string; agent: AgentId }, onRow: (row: RunModelUsage) => void): { record(event: FleetEvent, ts: number): void; finalize(): void }`.
  - Chỉ ghi các sự kiện `usage` có `usageScope` khác `'cumulative'`. Không có `model` thì ghi vào model
    `'unknown'`.
  - Credit: `credits` → `creditSource: 'reported'`.
  - Với mỗi cặp (run, model): khi đã nhận token `reported` khác 0, bỏ qua mọi sự kiện `measured` của cặp đó.
    Nếu trước đó đã ghi số `measured` thì thay bằng số `reported` (trọng tâm review #3).
  - `finalize()` cho Qoder: các dòng có `credits === null` và có token → `credits = tokens × effectiveRate / 1e6`,
    `creditSource: 'converted'`. Rate là null thì giữ nguyên null.
- Khi run kết thúc với trạng thái `done` hoặc `failed`:
  - Codex → `readCodexRollout(run.sessionId)`; trả `null` thì chuyển sang PTY.
  - AGY → `agyQuotaSnapshot` lúc bắt đầu và lúc kết thúc.
  - Rồi `buildQuotaSamples` → `store.addQuotaSample`.
  - `overlappingTokens` = tổng token của các run cùng agent có khoảng `[startedAt, endedAt]` giao nhau.
  - Trạng thái `interrupted`, `timeout` hoặc `taken_over` → không lấy mẫu (trọng tâm review #4).
- `GET /api/tasks/:id/model-usage` → `RunModelUsage[]` của mọi run của task.

- [ ] **Bước 1: Viết test lỗi:**
  - `recorder sums delta events per model and ignores cumulative`.
  - `reported tokens replace measured for same run+model`.
  - `finalize converts qoder credits only when rate available`.
  - `interrupted run writes usage rows but no quota samples`.
  - `codex run end reads rollout and stores samples` (dùng fixture của Task 5).
  - `GET /api/tasks/:id/model-usage returns rows`.
  - `GET models fills calibrated and tokens7d`.
  - `modelUsage bus message emitted on row change`.
- [ ] **Bước 2:** Chạy test. Mong đợi: FAIL.
- [ ] **Bước 3:** Cài đặt.
- [ ] **Bước 4:** `npx vitest run` (toàn bộ) và `npx tsc --noEmit`. Mong đợi: PASS.
- [ ] **Bước 5:** Commit `feat: record per-model usage, quota samples, credit conversion`.

---

### Task 8: Giao diện

**Files:**
- Modify: `web/src/api.ts:118-126` (`createTask` nhận `model`; thêm `agentModels(agent, refresh?)`,
  `patchAgentModel(agent, model, patch)`, `taskModelUsage(taskId)`)
- Create: `web/src/components/ModelPicker.tsx`, `web/src/ui/ModelManager.tsx`, `web/src/ui/TokenTab.tsx`
- Modify: `web/src/components/TaskComposer.tsx:272,324` (thêm ModelPicker sau ô chọn agent; gửi `model`)
- Modify: `web/src/ui/ToolDetail.tsx:15` (thay `ModelRows` bằng `ModelManager`)
- Modify: `web/src/ui/Jobs.tsx:200` (tab "Token", chip `công cụ · model`, chip trên mỗi dòng danh sách) và
  hộp retry/continue
- Test: `test/web/composer.test.ts`, `test/web/model-manager.test.tsx`, `test/e2e/model-select.spec.ts`

**Interfaces — dùng:** hợp đồng `AgentModelList`, `AgentModel`, `RunModelUsage`, `BusMsg modelUsage`
(Task 1); các route của Task 4 và Task 7.

**Chữ trên giao diện (cố định):**
- `Mặc định (theo config: {model})`. Không có model trong config thì hiện `Mặc định (theo config)`.
- `Đã ẩn ({n})`
- `Làm mới danh sách`
- `Chưa đủ mẫu`
- Tooltip của số `measured`: `≈ Fleet tự đếm; không tính context gửi lại nên thấp hơn số nhà cung cấp tính.`
- Tooltip của số `converted`: `Quy đổi từ tỉ lệ / 1M token.`
- Đơn vị: `credit/1M`, `%5h/1M`, `%tuần/1M`.

- [ ] **Bước 1: Viết test lỗi:**
  - `composer sends model when picked and omits it for default`.
  - `picker lists pinned first, hides hidden until expanded, search covers all`.
  - `ModelManager pin/hide/unhide calls PATCH and updates row`.
  - `ModelManager shows manual vs calibrated and delta %`.
  - `TokenTab shows ≈ for measured, italic for converted, null as —`.
  - E2E `model-select.spec.ts`:
    - Tạo job có chọn model.
    - Ẩn rồi hiện lại một model.
    - Ở viewport 1920×1080: `document.scrollingElement.scrollHeight <= innerHeight` cho cả composer (đang
      mở picker) lẫn ToolDetail.
- [ ] **Bước 2:** `npx vitest run test/web` và `npm run test:e2e -- model-select`. Mong đợi: FAIL.
- [ ] **Bước 3:** Cài đặt.
  - Danh sách dài cuộn bên trong ô của nó, không đẩy trang dài ra.
  - Bảng TokenTab cập nhật trực tiếp qua `BusMsg modelUsage`.
- [ ] **Bước 4:** `npx vitest run`, `npx tsc --noEmit`, `npm run test:e2e`. Mong đợi: PASS.
- [ ] **Bước 5:** Commit `feat(web): model picker, model manager, token tab`.

---

### Hoàn tất (main agent)

- [ ] Merge T7 và T8 vào nhánh tích hợp. Chạy `npx vitest run`, `npx tsc --noEmit` và `npm run test:e2e`.
- [ ] Chạy thật: mỗi công cụ (Codex, Qoder, OpenCode, AGY) chạy 1 task "trả lời OK" với model chọn tay. Kiểm
  tra:
  - log có cờ `--model <id>`;
  - có dòng trong `run_model_usage` với đúng nguồn;
  - Codex có `quota_samples`.
- [ ] Bump version patch và đóng gói theo `AGENTS.md`. Chạy `npx vitest run test/release.test.ts` và
  `npx tsc --noEmit`.
