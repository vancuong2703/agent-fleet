# Tốc độ, nhập giá, nhóm Jobs và RAM nhàn rỗi — Implementation Plan

> **Trạng thái:** **đã triển khai** trong 2.7.16 (12/11/2026), xem `docs/releases/2.7.16.md`. Chưa đo RAM nhàn rỗi trước/sau trên bản desktop thật.
>
> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Sửa 4 phản hồi sau bản 2.7.15: cột tok/s khó đọc, giá phải sửa bằng JSON thô, danh sách Jobs không thấy đợt/nhóm, và thẻ RAM báo 1.2 GB khi không có job nào chạy.

**Architecture:** Giữ nguyên dữ liệu `ModelPrices` (`shared/model-prices.json`, `PUT /api/model-prices`) và `estimateCost`; chỉ thay UI nhập giá bằng form và thêm nút "Đặt giá" ngay trên dòng Đánh giá. Jobs nhóm theo `Task.planId` (một plan = một đợt giao việc), hoàn toàn phía web. RAM: chặn rò tiến trình nền ở `server/model-list.ts`, và desktop tách số "App" với "Tiến trình agent".

**Tech Stack:** TypeScript, React (web/), Fastify (server/), C# .NET (desktop/), vitest, Playwright.

**Spec:** phản hồi của người dùng ngày 2026-11-12 (4 ảnh: bảng Đánh giá, Jobs, thẻ Hardware) + chẩn đoán ở mục "Chẩn đoán RAM" dưới đây.

## Chẩn đoán RAM (đã đo trên máy, 2026-11-12 9:2x)

`desktop/ResourceSampler.cs` cộng `WorkingSet64` của mọi tiến trình con của AgentFleet **và** mọi PID trong Windows Job Object (`FleetRuntime.OwnedProcessIds`). File `%LOCALAPPDATA%\AgentFleetDesktop\resources.json` lúc không có job:

| Tiến trình | WS MB | Ghi chú |
|---|---|---|
| opencode-cli `serve --service` | 250 | sinh 9:23 (app mở 9:12), cha 18900 đã chết, vẫn nằm trong Job Object |
| python / uv / uvx / mcp-for-blender | ~110 | con của opencode-cli: MCP Blender từ `opencode.json` |
| msedgewebview2 ×6 | ~516 | WebView2 — bình thường |
| AgentFleet.exe | 172 | vỏ desktop |
| node (server) | 156 | server Fleet |

Kết luận: **không phải lỗi hiển thị**. ~845 MB là app thật (WebView2 chiếm nhiều nhất), ~360 MB là tiến trình OpenCode bị rò: rất có thể do `server/model-list.ts` chạy `opencode models` (không dùng `opencodeNoMcpEnv`), opencode bật service nền + MCP rồi thoát, con mồ côi kế thừa Job Object nên bị tính vào Fleet. Khi Fleet đóng, `KILL_ON_JOB_CLOSE` còn giết luôn service này. Task 4 bước 1 phải xác nhận lại nguồn sinh trước khi sửa.

## Global Constraints

- Mỗi lần sửa code/UI: tăng version +0.0.1 (bản này 2.7.16), đóng gói `scripts/package-desktop.ps1`, ghi `docs/releases/2.7.16.md`, cập nhật dòng trạng thái plan này và `docs/README.md` — main agent tự làm, không giao subagent.
- Đơn vị giá: USD / 1 triệu token, `input` gồm cả cache (giữ đúng nghĩa trong `shared/eval.ts` `ModelPrice`).
- Không ghi API key/token vào log, fixture, test; form giá chỉ lưu số và metadata.
- Chuỗi UI song ngữ vi/en theo mẫu `language === 'vi' ? … : …` hiện có.
- Kiểm tra: `npx tsc --noEmit`, `npx vitest run`, task UI thêm `npm run test:e2e`.

## Review Focus

1. Model chưa có giá (`input/output = null`, ví dụ `tokenharbor/deepseek-v4.1-flash-1017`) → nút "Đặt giá" phải tạo đúng khóa model canonical, không tạo bản trùng với alias.
2. Ô giá để trống → lưu `null` (không phải `0`); `0` chỉ khi người dùng gõ 0 hoặc chọn "Miễn phí".
3. tok/s với 1 mẫu hoặc job < 5 s → không được trông "chắc chắn" như dòng có nhiều mẫu.
4. Job không còn plan (plan bị xoá, `planById` không có) → vẫn hiển thị trong nhóm "Không rõ đợt", không biến mất.
5. Bộ lọc trạng thái/tìm kiếm + nhóm: nhóm rỗng sau khi lọc phải ẩn; phím ↑/↓ chọn job vẫn đi theo thứ tự hiển thị.

---

### Task 1: Cột tok/s dễ đọc

Vấn đề trên ảnh: `63.0 · 1` — số mẫu dính sau dấu chấm như số thập phân; 1 mẫu trông ngang hàng 3 mẫu; dòng có token nhưng không có tok/s (gemini-4-argon-high, 0% thành công) chỉ là `—` không giải thích.

**Files:**
- Modify: `web/src/ui/Eval.tsx` (cột tok/s ~dòng 179, biểu đồ tốc độ ~231–240, hàm `tps`)
- Modify: `web/src/styles.css` (hoặc file CSS đang chứa `.eval-*`)
- Test: `test/web/eval-speed.test.ts` (mới), `test/e2e/eval.spec.ts` (nếu đã có, thêm case)

**Interfaces:**
- Produces: `formatTps(value: number | null): string` và `speedConfidence(samples: number): 'low' | 'ok'` export từ `web/src/ui/Eval.tsx` (hoặc `web/src/ui/eval-format.ts` nếu tách cho test).

- [ ] **Step 1: Test** — `formatTps(63.04) === '63'`, `formatTps(6.14) === '6.1'`, `formatTps(null) === '—'`; `speedConfidence(1) === 'low'`, `speedConfidence(2) === 'low'`, `speedConfidence(3) === 'ok'`.
- [ ] **Step 2:** `npx vitest run test/web/eval-speed.test.ts` → FAIL.
- [ ] **Step 3: Implement.** Quy tắc: ≥10 làm tròn số nguyên, <10 một chữ số thập phân. Ô hiển thị `63 tok/s` trên dòng 1, dòng 2 nhỏ `n=1` (không dùng `·`). Khi `low`: số màu mờ + tooltip "Chỉ N lần chạy đo được — chưa đáng tin". Khi `outTps` null nhưng có token: hiện `—` với tooltip lý do (`job < 5 s` hoặc `không có thời gian chạy/output token`). Tooltip giữ câu "tốc độ hiệu dụng gồm thời gian tool…". Biểu đồ tốc độ bên phải: thanh của dòng `low` dùng nét gạch/độ mờ.
- [ ] **Step 4:** vitest PASS; e2e: dòng 1 mẫu có class `is-low` và text `n=1`.
- [ ] **Step 5: Commit** `feat(eval): readable tok/s with sample confidence`.

### Task 2: Form nhập giá theo từng model/key (thay JSON thô)

Người dùng nhập giá Input, Cache, Output (USD/1M) cho từng model route (khóa trong `prices.models`, ví dụ `tokenharbor/deepseek-v4.1-flash-1017` — mỗi key/provider là một khóa riêng), hệ thống tự tính bằng `estimateCost` đã có.

**Files:**
- Create: `web/src/ui/PriceEditor.tsx` (form + logic chuyển đổi)
- Modify: `web/src/ui/Eval.tsx` (`PricesDialog` dùng `PriceEditor`; thêm nút "Đặt giá" ở ô Chi phí khi `row.cost.basis === 'none'`)
- Modify: `server/eval.ts` chỉ nếu cần trả `priceKey` cho dòng (xem Interfaces)
- Modify: `shared/eval.ts` — thêm `priceKey: string | null` vào `EvalRow`
- Test: `test/web/price-editor.test.ts` (mới), `test/shared/eval.test.ts`, `test/e2e/eval.spec.ts`

**Interfaces:**
- Produces: `EvalRow.priceKey?: string | null` (hợp đồng đã commit sẵn trong `shared/eval.ts`) = `canonicalModel(row.model, prices)` khi model có trong `prices.models`, ngược lại `row.model` (để tạo mới).
- Produces: `parsePriceField(text: string): number | null` (trống → null, số âm/NaN → throw `Error('Giá phải ≥ 0')`); `upsertModelPrice(prices: ModelPrices, key: string, patch: Pick<ModelPrice,'input'|'cachedInput'|'output'|'billing'|'note'>): ModelPrices` (giữ `aliases`, `equivalentOf`, `source`; đặt `updatedAt` = ngày hôm nay `YYYY-MM-DD`).

- [ ] **Step 1: Test** — `parsePriceField('') === null`, `parsePriceField('0.3') === 0.3`, `parsePriceField('-1')` throw; `upsertModelPrice` trên khóa có alias giữ nguyên `aliases`; khóa mới được thêm; với giá `{input:0.3,cachedInput:0.006,output:1.2}` và tokens `{input:1_000_000,cached:500_000,output:100_000}` thì `estimateCost` = 0.15+0.003+0.12 = 0.273.
- [ ] **Step 2:** FAIL.
- [ ] **Step 3: Implement.** Form dạng bảng: mỗi khóa một dòng — tên model, 3 ô số (Input / Cache đọc / Output), chọn "Tính phí API | Miễn phí | Gói trọn", ghi chú; ô tìm kiếm; nút "Thêm model". Giữ link nhỏ "Sửa JSON nâng cao" mở textarea cũ. Báo lỗi ngay dưới ô sai; lưu qua `api.saveModelPrices`. Nút "Đặt giá" trên dòng Đánh giá mở form đã cuộn tới/tạo sẵn `row.priceKey`. Sau khi lưu, gọi lại `useEval` để Chi phí cập nhật.
- [ ] **Step 4:** vitest + e2e PASS (e2e: mở dòng `basis none`, nhập 0.3/0.006/1.2, lưu, ô Chi phí đổi sang `$… · price`).
- [ ] **Step 5: Commit** `feat(eval): form-based model price editor`.

### Task 3: Nhóm Jobs theo đợt (plan)

**Files:**
- Create: `web/src/ui/job-groups.ts`
- Modify: `web/src/ui/Jobs.tsx` (~dòng 156–247: `visible`, `<tbody>`)
- Modify: CSS jobs
- Test: `test/web/job-groups.test.ts` (mới), `test/e2e/jobs.spec.ts`

**Interfaces:**
- Produces: `groupJobs(tasks: Task[], planById: Map<string, Plan>): JobGroup[]` với `interface JobGroup { planId: string; name: string; color: string; tasks: Task[]; latestAt: number; counts: Partial<Record<TaskStatus, number>> }`; nhóm sắp theo `latestAt` giảm dần, task trong nhóm giữ thứ tự đầu vào. `planColor(planId: string): string` — băm ổn định vào bảng 8 màu CSS var `--group-1..8`.

- [ ] **Step 1: Test** — 3 task thuộc 2 plan → 2 nhóm, nhóm có task mới nhất đứng đầu; task có `planId` không có trong map → nhóm `name: 'Không rõ đợt'`; `planColor('x') === planColor('x')`.
- [ ] **Step 2:** FAIL.
- [ ] **Step 3: Implement.** Hàng tiêu đề nhóm (`<tr className="job-group">`, colSpan 5): chấm màu, tên plan, số job, tóm tắt trạng thái (ví dụ "5 merged · 1 failed"), tổng thời gian; bấm để thu/mở (nhớ trong `localStorage`, bọc try/catch). Mỗi `JobRow` có viền trái màu nhóm. Công tắc "Nhóm theo đợt" cạnh bộ lọc, mặc định bật. Lọc/tìm áp trước rồi mới nhóm; nhóm rỗng ẩn; điều hướng ↑/↓ dùng danh sách phẳng từ các nhóm đang mở.
- [ ] **Step 4:** vitest + `npm run test:e2e` PASS.
- [ ] **Step 5: Commit** `feat(jobs): group jobs by plan batch`.

### Task 4: RAM nhàn rỗi — chặn rò tiến trình và tách số liệu

**Files:**
- Modify: `server/model-list.ts` (~dòng 56–59)
- Modify: `desktop/ResourceSampler.cs`
- Modify: `web/src/ui/Resources.tsx` (thẻ Hardware) và kiểu dữ liệu resources nếu có ở `shared/`
- Test: `test/server/model-list.test.ts`, `test/server/observability.test.ts`

**Interfaces:**
- Produces: mẫu `resources.json` thêm `appMemoryBytes` (AgentFleet + node server + msedgewebview2 + conhost của chúng) và `agentMemoryBytes` (phần còn lại); `memoryBytes` giữ nguyên = tổng để tương thích.

- [ ] **Step 1: Xác nhận nguồn rò.** Khởi động lại app, ghi danh sách PID trong `resources.json`; mở chọn model OpenCode (gọi `/api/agents/opencode/models?refresh=1`); đọc lại. Nếu xuất hiện `opencode-cli serve --service` + chuỗi MCP thì nguồn là `model-list.ts`. Nếu không, tìm tiếp ở `server/terminal-status.ts:118` (PTY probe) — ghi kết quả vào release note.
- [ ] **Step 2: Test** — `model-list` khi agent là `opencode` truyền env từ `opencodeNoMcpEnv()` vào `execFile`; sau khi lệnh xong gọi dọn cây tiến trình (`killTree(pid)` từ `server/process.ts`) cho các con còn sống.
- [ ] **Step 3: Implement** theo test. Desktop: phân loại PID thuộc cây con trực tiếp của AgentFleet/WebView2/node là `app`, còn lại `agent`; dùng `PrivateMemorySize64` cho số hiển thị (tránh cộng trùng trang chia sẻ của WorkingSet).
- [ ] **Step 4:** Thẻ Hardware hiện `RAM 0.85 GB` + dòng nhỏ `App 0.85 · Agent 0.00`; tooltip liệt kê 3 tiến trình nặng nhất. Đo lại khi nhàn rỗi: không còn `opencode-cli` trong danh sách; ghi số đo trước/sau vào release note.
- [ ] **Step 5:** `dotnet publish` qua script đóng gói thành công; vitest PASS. **Commit** `fix(desktop): stop leaked opencode service and split RAM by app/agent`.

### Task 5: Phát hành 2.7.16 (main agent)

- [ ] Bump version (đủ file theo `test/release.test.ts`), `powershell -ExecutionPolicy Bypass -File scripts/package-desktop.ps1 -OutputName AgentFleet-2.7.16`, `npx vitest run test/release.test.ts`, `npx tsc --noEmit`.
- [ ] `docs/releases/2.7.16.md`, đổi dòng trạng thái plan này thành "đã triển khai 2.7.16", cập nhật `docs/README.md` và `AGENTS.md`.

## Phân công gợi ý

Task 1, 2, 3, 4 độc lập về file (1 và 2 cùng sửa `Eval.tsx` → giao **cùng một agent** hoặc làm tuần tự 1 rồi 2). Song song: {1+2} sonnet · {3} sonnet · {4} opus cho bước 1 chẩn đoán, sonnet cho phần còn lại. Task 2 thêm `EvalRow.priceKey` vào `shared/eval.ts` — leader commit thay đổi hợp đồng này trước khi giao.

## Ngoài phạm vi (ghi nhận)

- Dòng `unknown · Codex · chưa xác minh` 13.06M token: model Codex không được nhận diện — thuộc backlog `docs/reviews/2026-11-11-feedback-2.7.11-slime-run.md`.
- Giá cache-write, giá giờ thấp điểm DeepSeek (off-peak 50%).
