# Kế hoạch 2.7.15 — Timeout 60 phút, trang Đánh giá (thay Compare), token/s, chấm điểm của leader, ước tính chi phí

Ngày: 2026-11-11 · **Trạng thái: ĐÃ TRIỂN KHAI PHẦN CỐT LÕI trong 2.7.15**. Bench tốc độ chuẩn và tab review trong Jobs là phần tùy chọn để sau.

### Quyết định triển khai sau review (ưu tiên hơn bản thiết kế bên dưới)
- Người dùng đã yêu cầu triển khai qua Fleet: OpenCode model free, Qoder `Qwen4-Max-Preview`. Astra là `gpt-6-astra`; dùng adapter Codex hiện có nếu model list cho phép, không thêm CLI giả. Giá lấy từ nguồn chính hãng, kèm URL/ngày. Giữ thang 0–10 và view id `compare` theo mặc định của plan.
- Hợp đồng thực thi: `shared/eval.ts`. Một dòng theo `(agent, provider, canonicalModel)`, model chỉ có bench dùng `agent: null`. Không tự map `dsh`, `auto`, `qmodel_latest` sang model cụ thể. Model chưa xác minh không được xếp hạng chính thức.
- Tổng hợp usage theo từng run/model trước khi ghép review/bench, không JOIN làm nhân token. Không cộng `run` totals lần nữa khi đã có `run_model_usage`. Thiếu token giữ `null`; token total = input + output, cache/reasoning không cộng thêm.
- Tốc độ chỉ lấy run `done`, `checkPassed !== false`, không lỗi, >=5s; run nhiều model giữ tổng token/chi phí nhưng không lấy làm mẫu tốc độ từng model. Dùng trung vị; `review` không phải RunStatus.
- Chi phí token = `((input-cached)*inputPrice + cached*cachedPrice + output*outputPrice)/1e6`. Thiếu breakdown cache với hai giá input khác nhau trả unknown. Tách phí phát sinh, phí thuộc gói và API tương đương. Không sửa `run.costUsd`; kèm coverage để không coi tổng một phần là tổng đầy đủ.
- Review upsert theo `(runId, reviewer)`; tổng hợp chỉ dùng review mới nhất của mỗi run, tránh nhiều người chấm làm tăng số mẫu/lỗi. Kiểm tra run thuộc task, score 0–10, defects là số nguyên không âm. Import bench phải atomic, kiểm tra URL web/ngày/scale.
- `GET /api/reviews?model=` phục vụ CLI; `GET /api/eval/model?agent=&provider=&model=&days=&category=` trả `EvalDetail` (review, daily). Ngày daily là ngày ghi nhận usage của run, không quảng cáo là phân bổ billing chính xác qua nửa đêm.
- Rank: review/10; successRate; outTps/maxOutTps; chi phí hiệu dụng/1M token (chi phí/totalTokens*1e6), chuẩn hóa `1-cost/maxCost` (mọi cost=0 thì 1). Loại cost thiếu coverage. Chia lại trọng số thiếu. Dưới 3 run hoặc chưa có score hoặc model chưa xác minh: provisional, `rank: null`; tie dùng identity để ổn định. Không trộn thang điểm bench khác nhau vào rank.
- Bench tốc độ chuẩn và tab review trong Jobs là tùy chọn, theo sau bản lõi; không chặn 2.7.15. Không tự gọi Astra/tạo ảnh chỉ để thử, tránh tiêu quota ngoài task.

### Kết quả triển khai
- Fleet `p-gylgpk`: Qoder Qwen4-Max-Preview làm backend, OpenCode free làm UI; leader làm timeout/CLI/giá, review và sửa các lỗi tích hợp.
- Unit/integration: 1061/1061 pass; sau chỉnh API equivalent, 23 test liên quan pass. Typecheck pass.
- E2E: 246 pass, 2 lỗi Dashboard đã có từ 2.7.11; 12/12 test trang Đánh giá pass, có ảnh 3 độ rộng × 2 theme.
- Đóng gói `dist/AgentFleet-2.7.15/AgentFleet.exe` và ZIP thành công; chi tiết/giới hạn ở `docs/releases/2.7.15.md`.
- Chưa thử chấm ảnh thật bằng Astra; chưa smoke native EXE.

Nền: nhánh `codex/remove-claude-credit` @ `1c32122` (release 2.7.14). Đọc trước:
- `AGENTS.md`;
- `docs/agent-cli-guide.md`: cách gọi Qoder, OpenCode, DSH qua Fleet, pool key, junction `node_modules`;
- `docs/reviews/2026-11-11-feedback-2.7.11-slime-run.md`: backlog còn mở.

## 0. Yêu cầu gốc của người dùng (11/11/2026)
1. Timeout mặc định 60 phút.
2. Trang Compare: bỏ phần usage (đã có trang Tài nguyên & Usage). Trang cần phục vụ **đánh giá**:
   - ví dụ Codex tạo ảnh rồi chấm điểm ảnh;
   - điểm bench chấm trên mạng;
   - xếp hạng model;
   - thêm "astra" nếu gọi được để chấm.
   
   Chỉ hiện chính các model **đã dùng**. Trang vừa khung màn hình, muốn xem thêm thì mở rộng ra rồi mới cuộn.
3. Tính **token/s** để biết model nào nhanh, phục vụ các việc như search, đọc file…
4. **Điểm / lỗi**: đánh giá do **leader** cập nhật. Thêm **tổng token theo model**.
5. **Ước tính tiền** cho từng model.

## 1. Hiện trạng (đã đọc mã)
| Mục | Ở đâu | Ghi chú |
|---|---|---|
| Timeout | `server/config.ts:32-34` `DEFAULT_TOTAL_MIN = 30`, `DEFAULT_IDLE_MIN = 10`, `DEFAULT_NETWORK_MIN = 5`; dùng ở `server/service.ts:307` | File `%LOCALAPPDATA%\AgentFleetDesktop\fleet.config.json` của máy này **không** có `timeouts`, nên đổi mặc định là đủ. Không có UI chỉnh timeout. |
| Compare | `web/src/ui/Compare.tsx` | Mỗi agent một card gồm `ComparisonGauges` (thanh hạn mức) và `CreditText`, kèm bảng "Side-by-side summary" (plan, model, thời gian TB, thành công, số lần chạy) và xuất CSV. Phần lớn là usage/hạn mức, trùng với `Resources.tsx` và Dashboard. |
| Số liệu run | `shared/types.ts` `Run` | Có `durationMs`, `inputTokens`, `outputTokens`, `costUsd` (thường null), `model`, `status`, `errorCategory`. |
| Token theo model | bảng `run_model_usage` (`server/store.ts`) | Theo (runId, model): input/cached/output/reasoning, `credits` (Qoder), `day`. Kiểu dữ liệu ở `shared/model-data.ts`. |
| Hệ số credit | `server/calibration.ts`, `ModelRates` (`credit`/`pct5h`/`pctWeek` per 1M), `manualRates` trong model catalog (`server/model-catalog.ts`, UI `ModelManager.tsx`) | Đã có "chi phí / 1M token" theo credit/% quota, nhưng **chưa có giá USD**. |
| Thống kê agent | `server/stats.ts` `AgentStats` (`successRate`, `avgDurationMs`…) và hook `useStats` | Gom theo agent, chưa theo model. |
| Chấm điểm | — | Chưa có. Kết quả một task chỉ có status, check pass/fail và `finalMessage`. |
| "astra" | — | Không có trong repo. **Câu hỏi mở Q1.** |

## 2. Thiết kế

### A. Timeout mặc định 60 phút (nhỏ)
- `DEFAULT_TOTAL_MIN = 60`. Giữ `idleMin` 10 và `networkMin` 5.
- Sửa test cấu hình: `test/server/config.test.ts`, cùng mọi test đang kỳ vọng 30.
- Docs: `docs/agent-cli-guide.md` và `leader-guide.md` (nếu có nhắc 30 phút).
- Liên quan backlog mục 4: thêm dòng "Bạn có tối đa N phút" vào đầu brief khi runner gửi đi.
  - Lấy N từ `config.timeouts.totalMin`, chèn ở `service.ts`/runner trước khi gọi `adapter.headless`.
  - Có test xác nhận brief nhận được dòng này.
  - Đây là tuỳ chọn nhưng rẻ và nên làm.

### B. Dữ liệu đánh giá mới (server)

#### B1. Chấm điểm của leader — bảng `task_reviews`
```sql
CREATE TABLE IF NOT EXISTS task_reviews (
  id TEXT PRIMARY KEY,            -- rv-xxxx
  taskId TEXT NOT NULL,
  runId TEXT,                     -- run được chấm (mặc định run mới nhất)
  agent TEXT NOT NULL,
  model TEXT,                     -- copy từ run.model/usage tại thời điểm chấm
  score REAL,                     -- 0–10, null nếu chỉ ghi lỗi
  defects INTEGER NOT NULL DEFAULT 0, -- số lỗi leader phải sửa / thiếu sót
  verdict TEXT NOT NULL,          -- 'pass' | 'partial' | 'fail'
  category TEXT,                  -- 'code' | 'ui' | 'search' | 'read' | 'image' | 'docs' | 'bench' ...
  note TEXT,
  reviewer TEXT NOT NULL,         -- tool id của leader (detectClientTool) hoặc 'user'
  createdAt INTEGER NOT NULL
);
```
- **API:**
  - `POST /api/tasks/:id/review` với body `{ score?, defects?, verdict, category?, note?, runId? }`;
  - `GET /api/tasks/:id/reviews`;
  - `DELETE /api/reviews/:id`.
- **CLI:** `fleet review <taskId> --score 8 --defects 2 --verdict pass --category ui --note "…" [--run <runId>] [--json]`, và `fleet reviews [--model X] [--json]`. Leader gọi lệnh này sau khi review một task.
- Cập nhật `docs/leader-guide.md` và `Guide.tsx`: thêm bước "chấm điểm sau review". Trong bản hướng dẫn leader mà Fleet cho sao chép, thêm lệnh `fleet review`.

#### B2. Điểm bench — bảng `bench_scores`
```sql
CREATE TABLE IF NOT EXISTS bench_scores (
  id TEXT PRIMARY KEY,
  model TEXT NOT NULL,            -- id model chuẩn hoá (xem B4)
  benchmark TEXT NOT NULL,        -- 'image-gen-slime', 'SWE-bench Verified', 'LMArena', ...
  score REAL NOT NULL,
  scale TEXT,                     -- '0-10', '%', 'elo'
  source TEXT NOT NULL,           -- 'local' (leader chấm) | 'web' (điểm công bố trên mạng)
  url TEXT,                       -- nguồn web
  evaluator TEXT,                 -- 'codex', 'claude', 'astra'?, 'leader'
  taskId TEXT,                    -- nếu là bench chạy qua Fleet
  note TEXT,
  measuredAt INTEGER NOT NULL
);
```
- **API:**
  - `POST /api/bench-scores`, `GET /api/bench-scores?model=`, `DELETE /api/bench-scores/:id`;
  - `POST /api/bench-scores/import` nhận mảng JSON để nhập hàng loạt điểm web.
- **CLI:** `fleet bench add --model X --benchmark "SWE-bench Verified" --score 62.4 --scale % --source web --url … --at 2026-11-01` và `fleet bench import <file.json>`.
- **Luồng "Codex tạo ảnh → chấm ảnh"** (ví dụ slime-bench): một plan Fleet gồm task tạo ảnh cho từng agent/model, và một task chấm giao cho agent đánh giá (Codex, hoặc "astra" nếu Q1 xác nhận). Agent chấm trả về JSON điểm. Leader nhập điểm bằng `fleet bench add` hoặc `fleet review --category image`. Phase này **không** tự động hoá việc gọi model chấm. Cả luồng chỉ cần chạy được bằng CLI là đủ.
- **Điểm web:** không tự cào mạng, vì nguồn và định dạng thay đổi liên tục. Leader tìm điểm rồi nhập (`bench import`), luôn kèm `url` và ngày. UI hiện nguồn và ngày đo.

#### B3. Tốc độ token/s
- Mỗi run tính:
  - `outTps = outputTokens / (durationMs / 1000)`;
  - `totalTps = (inputTokens + outputTokens) / (durationMs / 1000)`.
- Theo model: lấy **trung vị** của các run `done`, không lỗi, check không fail, có token và `durationMs ≥ 5000`; chỉ run có một identity model/provider.
- **Lưu ý cần ghi ngay trên UI:** `durationMs` gồm cả thời gian chạy tool, thời gian chờ mạng và lần thử lại, nên đây là **tốc độ hiệu dụng**, không phải tốc độ sinh token thuần. Để so sánh các việc ngắn kiểu search hay đọc file, nên lọc theo `category` của review (B1) hoặc theo task có tiêu đề hoặc nhãn tương ứng. Cho phép lọc theo category.
- **Bench tốc độ tuỳ chọn** (nên có): `fleet bench speed --agent X [--model Y]` giao một task chuẩn ngắn (đọc 3 file và tóm tắt; tìm một hàm trong repo mẫu), rồi lưu kết quả tok/s vào `bench_scores` với `benchmark: 'fleet-speed-read'`. Nhờ vậy các model được so trên cùng một việc.

#### B4. Endpoint tổng hợp `GET /api/eval?days=30&category=`
Trả **một dòng cho mỗi agent/provider/model đã dùng** (có ít nhất 1 run trong khoảng). Model chưa dùng không có trong `rows`; client gọi thêm `?all=1` thì nhận cả model chỉ có bench web.
```ts
interface EvalRow {
  model: string; agent: AgentId; provider: string | null;
  runs: number; successRate: number | null; avgDurationMs: number | null;
  tokens: { input: number; cached: number; output: number; total: number };   // tổng token theo model (yêu cầu 4)
  speed: { outTps: number | null; totalTps: number | null; samples: number };
  review: { count: number; avgScore: number | null; defects: number; pass: number; partial: number; fail: number };
  bench: Array<{ benchmark: string; score: number; scale: string | null; source: 'local' | 'web'; url: string | null; measuredAt: number }>;
  cost: { usd: number | null; basis: 'price' | 'credit' | 'none'; perRunUsd: number | null };
  rank: number;   // xem B6
}
```
- Chuẩn hoá tên model, vì cùng một model có nhiều tên. Ví dụ:
  - `harbor-pool/deepseek-v4.1-flash:free` → `tokenharbor/deepseek-v4.1-flash:free`;
  - Giữ `dsh`, `auto`, `qmodel_latest` là placeholder chưa xác minh, không tự gán sang model cụ thể.
  
  Dùng bảng alias trong `model-prices.json` (B5), trường `aliases`. Run có `run.model` rỗng (OpenCode không truyền `--model`) thì lấy model từ `run_model_usage`.
- Dữ liệu nguồn: `runs` + `run_model_usage` + `task_reviews` + `bench_scores` + bảng giá.

#### B5. Ước tính chi phí — `<FLEET_DATA_DIR>/model-prices.json`
```json
{
  "currency": "USD",
  "models": {
    "tokenharbor/deepseek-v4.1-flash:free": { "input": 0, "cachedInput": 0, "output": 0, "equivalentOf": "deepseek-official/deepseek-v4.1-flash", "aliases": ["harbor-pool/deepseek-v4.1-flash:free"] },
    "deepseek-official/deepseek-v4.1-flash": { "input": null, "cachedInput": null, "output": null, "source": "https://api-docs.deepseek.com/quick_start/pricing", "updatedAt": null }
  },
  "credits": { "qodercli": { "usdPerCredit": null } }
}
```
- Đơn vị là **USD trên 1M token**. Leader điền giá thật và nguồn vào file này. KHÔNG hard-code giá trong mã, vì giá thay đổi. Ô nào `null` thì UI hiện "—" kèm gợi ý "chưa có giá".
- Công thức: `cost = (in-cached)·input + cached·cachedInput + out·output` (chia 1e6).
  - Qoder: `credits × usdPerCredit`.
  - Model free hoặc trong gói: hiện **0** kèm "≈ $X nếu trả theo API" khi có `equivalentOf`. Người dùng muốn biết "suy ra số tiền", nên giá tương đương quan trọng.
- **API:** `GET/PUT /api/model-prices`, kiểm tra schema khi lưu. **UI:** sửa giá ngay trong trang Đánh giá (dialog nhỏ), hoặc trong `ModelManager` nếu hợp hơn.
- Không ghi đè `run.costUsd` (dữ liệu do CLI báo). Chi phí ước tính tính khi trả kết quả (`cost.basis`).

#### B6. Xếp hạng
- `rank` sắp theo điểm tổng hợp. **Mặc định:**
  - review `avgScore` (0–10) chiếm 50%;
  - `successRate` 25%;
  - tốc độ (`outTps` chuẩn hoá theo max) 15%;
  - chi phí (rẻ hơn thì cao hơn) 10%.
- Thiếu thành phần nào thì chia lại trọng số cho các thành phần còn lại.
- Trọng số nằm trong `model-prices.json` → `"rankWeights"` để leader chỉnh. UI ghi rõ công thức ở tooltip.

### C. Trang "Đánh giá" (thay Compare)
- Đổi nhãn nav: EN "Evaluate" / VI "Đánh giá". Giữ view id `compare` để không vỡ deep-link, palette và desktop smoke, hoặc đổi id thành `eval` và cập nhật mọi chỗ.
- **Bỏ khỏi trang:** `ComparisonGauges`, `CreditText`, thanh hạn mức. Đây là việc của trang Tài nguyên & Usage và Dashboard. Có thể giữ xuất CSV, đổi sang cột mới.
- **Bố cục vừa khung, không cuộn trang** ở 1440×900 và 1280×720. Ở 375/768 thì xếp chồng và cho phép cuộn.
  1. **Bảng xếp hạng** (panel chính, chiếm 2/3):
     - Mỗi dòng một model đã dùng: rank, logo agent, model, điểm leader (★ x.x, n lượt), lỗi, thành công, tok/s, tổng token, chi phí ước tính.
     - Sắp được theo từng cột. Lọc theo khoảng ngày (7/30/90) và category.
     - Mặc định hiện **8 dòng đầu**.
     - Nút **"Mở rộng"** đưa panel lên toàn màn hình (overlay, theo cơ chế focus card sẵn có). Ở chế độ mở rộng thì mới cuộn và hiện hết.
  2. **Điểm bench** (1/3 trên):
     - Gộp theo model: điểm local (leader/Codex chấm, kèm link task) và điểm web (kèm nguồn và ngày).
     - Chỉ hiện model đã dùng. Nút "Hiện cả model chưa dùng" (`?all=1`).
     - Nút "Thêm điểm" (form nhỏ, tương đương `fleet bench add`).
  3. **Tốc độ** (1/3 dưới): biểu đồ thanh ngang tok/s theo model, có chú thích "tốc độ hiệu dụng". Lọc category search/read nếu có dữ liệu.
  4. **Chi tiết model** (drawer khi bấm một dòng): các review gần nhất (điểm, lỗi, ghi chú, link task), token theo ngày, chi phí theo ngày, bench.
- Trống dữ liệu: hướng dẫn ngắn kèm lệnh `fleet review …` / `fleet bench add …` để sao chép.
- **Hiển thị review ở Jobs:** tab mới "Đánh giá" trong chi tiết job, cho xem và thêm review. Trên danh sách Jobs có thể thêm sao nhỏ nếu đã chấm. Phần này tuỳ chọn và làm sau C1–C3.

## 3. Chia việc (theo file, tránh 2 agent sửa cùng file)
Nên giao song song, có hợp đồng chung commit **trước** như đã làm với `shared/file-counts.ts`. Leader viết `shared/eval.ts` (EvalRow, TaskReview, BenchScore, ModelPrices, kèm hàm thuần `estimateCost`, `tokensPerSecond`, `rankScore`), commit, rồi mới giao.

| Gói | Agent gợi ý | File chính | Phụ thuộc |
|---|---|---|---|
| P1 Timeout 60 phút + chèn hạn giờ vào brief | DSH hoặc OpenCode (nhỏ) | `server/config.ts`, `server/service.ts` (chỗ dựng brief), test config/service, docs | — |
| P2 Store + API + CLI cho review/bench/prices | Qoder (Qwen4-Max) | `server/store.ts` (bảng + migration), `server/eval.ts` (mới), `server/api.ts` (route mới), `cli/fleet.ts`, `cli/client.ts`, test server/cli | `shared/eval.ts` |
| P3 Trang Đánh giá | OpenCode | `web/src/ui/Compare.tsx` (viết lại, hoặc `Evaluate.tsx` mới), `web/src/api.ts`, `web/src/store.ts` (hook `useEval`), CSS `reference-compare.css` (hoặc file mới), `Workspace.tsx` (nhãn nav), e2e mới | `shared/eval.ts`; dùng mock API trong e2e, nên không cần chờ P2 |
| P4 Docs leader + Guide | leader tự làm | `docs/leader-guide.md`, `web/src/ui/Guide.tsx` | P2 |

- **Xung đột cần tránh:**
  - P1 và P2 cùng có thể đụng `service.ts`. P1 chỉ sửa đoạn dựng brief; P2 không cần sửa `service.ts`.
  - P3 chỉ sửa `Workspace.tsx` ở dòng NAV.
- **Giới hạn 30 phút mỗi lượt:** sau P1, giá trị mặc định là 60 phút, nhưng chỉ có hiệu lực khi đã đóng gói và chạy server mới. Trong lúc làm 2.7.15, server 2.7.14 vẫn cắt ở 30 phút. Brief nên chia nhỏ (P2 có thể tách P2a store+API, P2b CLI).

## 4. Kiểm thử và tiêu chí hoàn thành
- **Unit:**
  - `estimateCost` (giá đủ/thiếu, credit, equivalentOf);
  - `tokensPerSecond` (bỏ run < 5s, trung vị);
  - `rankScore` (chia lại trọng số khi thiếu);
  - chuẩn hoá alias model;
  - migration bảng mới trên DB cũ.
- **API/CLI:** `fleet review`, `fleet reviews`, `fleet bench add/import`; `GET /api/eval` chỉ trả model đã dùng, `?all=1` trả thêm.
- **E2e:**
  - trang Đánh giá không cuộn ở 1440×900 và 1280×720, không cuộn ngang ở 375/768/1440;
  - "Mở rộng" thì cuộn được;
  - không còn thanh hạn mức;
  - model chưa dùng bị ẩn mặc định.
- **Lệnh:** `npx tsc --noEmit`, `npx vitest run`, `npm run test:e2e`. 2 test `dashboard rings and cards fit` fail sẵn từ 2.7.11 (không phải lỗi mới).
- **Sau merge:** bump 2.7.15 và đóng gói theo `AGENTS.md`; viết `docs/releases/2.7.15.md`; cập nhật trạng thái **ngay trong file plan này** và `docs/README.md`.

## 5. Các quyết định đã chốt
- **Q1:** Người dùng xác nhận GPT-6 Astra. Danh sách OpenCode hiện có `opencode/gpt-6-astra`; dùng đường gọi hiện có để giao task chấm riêng khi tài khoản cho phép. Chưa thử một lượt chấm thật bằng Astra.
- **Q2:** Người dùng yêu cầu giá chính hãng. Đã tra và lưu URL/ngày trong `shared/model-prices.json`: OpenAI Standard short context; DeepSeek peak; Claude Standard; Qoder quy đổi theo pack mua thêm. Giá token Qwen4 preview chưa xác minh được nên giữ null, vẫn quy đổi được credit Qoder.
- **Q3:** Giữ mặc định 0–10 của plan.
- **Q4:** Giữ view id `compare`; nhãn hiển thị Evaluate / Đánh giá.

## 6. Rủi ro
- `durationMs` gồm cả thời gian chạy tool, nên tok/s dễ bị hiểu sai. Phải ghi rõ trên UI, và nên có bench tốc độ chuẩn (B3).
- Tên model lẫn lộn (alias). Nếu không chuẩn hoá, bảng xếp hạng sẽ tách một model thành nhiều dòng.
- Điểm web nhập tay có thể lỗi thời. Luôn hiện ngày đo, và đánh dấu điểm cũ hơn 90 ngày.
- Review chỉ có giá trị khi leader thật sự chấm. Thêm bước chấm vào hướng dẫn leader và vào phần tóm tắt `fleet wait` (nhắc "chưa chấm").
