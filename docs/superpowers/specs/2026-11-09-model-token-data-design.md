# Phần 1 — Dữ liệu model & token (thiết kế)

Ngày: 2026-11-09 · Trạng thái: đã triển khai phần 1 trong [2.7.7](../../releases/2.7.7.md) (09/11/2026); phần 2–5 chờ làm · Thuộc chuỗi nâng cấp 5 phần (xem cuối file).

## 1. Mục tiêu

Người dùng giao việc cho nhiều CLI (Codex, Qoder, OpenCode, AGY) và cần:

- Chọn model khi tạo job, theo từng công cụ.
- Biết mỗi task chạy bằng công cụ nào, model nào.
- Thống kê token theo model, đủ các loại: input, cached, output, reasoning.
- Ước tính chi phí trên 1M token cho từng model:
  - Qoder: tính bằng credit.
  - Codex và AGY: tính bằng % hạn mức.
- Số liệu phục vụ cả theo dõi trực tiếp lúc chạy lẫn so sánh chi phí giữa các model.

Quy tắc cũ "không suy token, không quy đổi credit" ở
`docs/superpowers/plans/2026-11-06-calm-ui-ux-motion.md` **bị thay** bởi quy tắc sau. Mọi số liệu đều mang
nguồn: `reported` là số CLI báo, `measured` là số Fleet tự đo, `converted` là số quy đổi từ tỉ lệ. Dữ liệu
thiếu thì để null, không bao giờ ghi 0 thay vào.

Ngoài phạm vi phần này:
- Bố cục mới của trang Jobs (phần 2).
- Bấm vào một ngày để xem chi tiết thống kê (phần 3).
- Quản lý key harbor (phần 4).
- Hỗ trợ viết prompt (phần 5).

## 2. Hiện trạng (2026-11-09)

- Task và run chưa có trường model. Model chỉ được ghi thành sự kiện `model` (`runner.ts:241`), lấy từ
  `--model` trong `extraArgs` của config, và chung cho mọi task của công cụ đó.
- `usageFrom` (`server/adapters/util.ts:83`) chỉ lấy input, output và cost. Codex, OpenCode và AGY có báo
  cached/reasoning nhưng các trường này đang bị bỏ.
- Qoder báo `credits`, `original_credits` và `billable` cho từng tin nhắn assistant, kèm `model`. Token thì
  bằng 0 trên tài khoản hiện tại. Một lần chạy có thể dùng nhiều model (`qfmodel` và `Qwen3.8-Flash`).
- Fleet đã đọc được % hạn mức còn lại qua PTY `/status`:
  - Codex: khung 5h và khung tuần.
  - AGY: theo nhóm model, mỗi nhóm có khung 5h và khung tuần.
- Cả 4 CLI đều nhận cờ `-m/--model <id>`.

## 3. Chọn model và chạy

### 3.1 Danh mục model

- Danh sách model lấy từ CLI và cache 24 giờ. Có thao tác "Làm mới" để lấy lại ngay.
  - `opencode-cli models`
  - `qodercli --list-models`
  - `agy models`
  - Codex: model trong `~/.codex/config.toml` cộng một danh sách tĩnh trong code.
- Mở rộng `model-catalog.json`, mỗi công cụ có thêm:
  - `pinned: string[]`
  - `hidden: string[]`
  - `rates: { [model]: { credit?: number, pct5h?: number, pctWeek?: number } }` — tỉ lệ nhập tay trên 1M
    token. Qoder dùng `credit`; Codex và AGY dùng `pct5h` và `pctWeek`.
- API:
  - `GET /api/agents/:id/models` trả về `{ id, label, pinned, hidden, manualRates, calibrated[], verified }`.
  - `PATCH /api/agents/:id/models/:model` nhận `{ pinned?, hidden?, rate? }`.
- Ẩn model chỉ có tác dụng trên giao diện. API và CLI vẫn chạy được model đã ẩn.

### 3.2 Tạo job

- Các lệnh sau nhận thêm `model?: string`, bỏ trống nghĩa là chạy theo config như cũ:
  - `POST /api/tasks`
  - `fleet run`, `fleet retry` và `fleet continue`, qua cờ `--model`.
- Bảng `runs` thêm cột `model TEXT NULL` (migration).
- Retry và Continue mặc định dùng lại model của lần chạy trước.
- Kiểm tra model khi tạo job:
  - Model không có trong danh sách CLI đã xác minh → trả 400.
  - Chưa lấy được danh sách (CLI lỗi hoặc hết thời gian chờ) → vẫn chấp nhận, gắn `verified: false`.

### 3.3 Lúc chạy

- Run có `model` thì Fleet làm hai việc:
  - Bỏ mọi `-m X`, `--model X` và `--model=X` có sẵn trong `extraArgs`.
  - Chèn `--model <id>` vào.
- Với AGY, việc chèn nằm trước khi gọi `agyCommandArgs`.
- Phát sự kiện `model` với `source: 'selected'`.

## 4. Đo và lưu token, credit

### 4.1 Bảng `run_model_usage`

Mỗi dòng ứng với một cặp (run, model). Khóa chính là `(runId, model)`.

| Cột | Ghi chú |
|---|---|
| `runId`, `taskId`, `agent`, `model`, `provider` | `model` = `'unknown'` nếu không xác định |
| `day` | ngày theo giờ máy (YYYY-MM-DD), lấy thời điểm của sự kiện usage đầu tiên |
| `inputTokens`, `cachedInputTokens`, `outputTokens`, `reasoningTokens` | null nếu thiếu |
| `tokenSource` | `reported` \| `measured` |
| `credits`, `billable` | chỉ Qoder |
| `creditSource` | `reported` \| `converted` \| null |
| `updatedAt` | |

Mỗi sự kiện usage được cộng dồn (upsert) vào dòng tương ứng, nên giao diện xem trực tiếp được. Các cột tổng
trong `runs` vẫn giữ nguyên.

### 4.2 Lấy đủ token mà CLI đã báo

Mở rộng `usageFrom` và các adapter:

| Công cụ | Trường thêm |
|---|---|
| Codex | `usage.cached_input_tokens`, `usage.reasoning_output_tokens` |
| OpenCode | `part.tokens.cache.read`, `part.tokens.reasoning` |
| AGY | `cache_read_tokens`, `thinking_tokens`; đọc thêm `step_update.usage`, tránh cộng hai lần với `result.usage` |
| Qoder | `usage.*_tokens` > 0 thì ghi là `reported`; bằng 0 thì dùng §4.3 |

### 4.3 Đo token cho Qoder (`server/token-meter.ts`, thư viện `gpt-tokenizer`)

- Output gồm: text assistant, tham số các lệnh gọi tool, và thinking nếu có trong stream.
- Input gồm: brief và kết quả tool trả về cho model.
- Token được gán cho model của tin nhắn tương ứng, ghi `tokenSource = measured`.
- Số đo được **chỉ tính nội dung mới xuất hiện trong stream**. Context gửi lại ở mỗi lượt và system prompt
  không được tính, nên số này luôn thấp hơn số Qoder thực tính. Tỉ lệ hiệu chỉnh ở §4.4 bù phần thiếu này.
- Tokenizer lỗi → để null và ghi cảnh báo vào log. Run vẫn tiếp tục.

### 4.4 Chi phí / 1M token

Bảng mới `quota_samples` có các cột: `runId`, `agent`, `group`, `window` (`5h` | `week`), `beforePct`,
`afterPct`, `beforeAt`, `afterAt`, `resetAt`, `excluded` và `reason`.

**Qoder (credit):**
- Có credit thật → lưu `creditSource = reported`.
- Thiếu credit → credit = token × tỉ lệ / 1M, lưu `creditSource = converted`.
- Tỉ lệ tự hiệu chỉnh = Σ credit thật ÷ Σ token đo được × 1M, tính theo từng model trong 30 ngày.

**Codex và AGY (% hạn mức):**
- Chụp % lúc bắt đầu và lúc kết thúc mỗi run. Ảnh chụp mới hơn 60 giây thì dùng lại.
- Δ% chia cho token thật của run, tính riêng từng khung (5h, tuần). AGY tính theo nhóm model mà run dùng.
- Nhiều run cùng công cụ chạy chồng thời gian → Δ% chia theo tỉ lệ token của từng run.
- Loại mẫu (`excluded = true`) khi:
  - có reset nằm giữa lúc bắt đầu và kết thúc;
  - Δ% < 0;
  - Δ%/token lớn hơn 3 lần trung vị của model đó (nghi có dùng ngoài Fleet).

**Áp dụng chung:**
- Mỗi tỉ lệ đi kèm số mẫu.
- Ngưỡng "chưa đủ mẫu": Qoder < 3 run; Codex và AGY < 5 run có Δ% > 0.
- Tỉ lệ nhập tay được ưu tiên hơn tỉ lệ tự hiệu chỉnh. Giao diện hiện cả hai kèm chênh lệch %.
- Tỉ lệ là **một số gộp** cho mỗi model, không tách riêng input và output.
- OpenCode không có hạn mức nên chỉ thống kê token.

**Kết quả thăm dò (2026-11-09):** file rollout của Codex (`~/.codex/sessions/YYYY/MM/DD/rollout-*-<sessionId>.jsonl`)
ghi sự kiện `token_count` ở mỗi lượt. Mỗi sự kiện có
`rate_limits.primary|secondary.{used_percent, window_minutes, resets_at}`: `primary` là khung 300 phút (5h),
`secondary` là khung 10080 phút (tuần). `used_percent` là số nguyên viết dạng float.

Vì vậy với **Codex**, Fleet đọc file rollout của đúng session của run, sau khi run kết thúc:
- "trước" = `used_percent` ở sự kiện `token_count` đầu tiên;
- "sau" = ở sự kiện cuối;
- không cần mở PTY.

**AGY** vẫn chụp % qua PTY như mô tả ở trên. Nếu Codex không tìm thấy file rollout, dùng PTY làm phương án
dự phòng.

### 4.5 Dữ liệu cũ

Migration chạy một lần: đọc log JSONL hiện có, nạp vào `run_model_usage` các số liệu `reported` (token,
credit, model). Không đo lại các run Qoder cũ, token của chúng để null. Không có `quota_samples` cho các run
cũ.

## 5. Giao diện (tối thiểu cho phần 1)

**TaskComposer:** sau khi chọn công cụ thì hiện ô Model. Thứ tự trong ô:
1. "Mặc định (theo config: …)"
2. Model đã ghim, mỗi model kèm chi phí/1M và token đã dùng trong 7 ngày
3. Ô tìm kiếm trên toàn bộ danh sách
4. Mục "Đã ẩn (n)", thu gọn

Hộp Retry/Continue có cùng ô Model, chọn sẵn model của lần chạy trước.

**ToolDetail:** thay mục "Models & multipliers" bằng bảng quản lý model.
- Cột: ghim · tên · chi phí/1M nhập tay (sửa trực tiếp) · tỉ lệ tự hiệu chỉnh kèm số mẫu · chênh lệch % ·
  ẩn/hiện.
- Có nút "Làm mới danh sách" và bộ lọc Ẩn / Đang dùng / Tất cả.
- Đơn vị theo công cụ: credit cho Qoder, %5h và %tuần cho Codex và AGY.

**Chi tiết task:**
- Chip `công cụ · model`. Có biểu tượng ghim nếu người dùng đã chọn model.
- Tab mới "Token": bảng theo từng model gồm input · cached · output · reasoning · credit hoặc Δ% · nguồn.
  - `measured` hiện kèm dấu `≈`.
  - `converted` in nghiêng, có tooltip giải thích.
  - Bảng cập nhật trực tiếp khi run đang chạy.

**Danh sách Jobs:** thêm chip `công cụ · model · tổng token` trên mỗi dòng.

**Tiêu chí toàn màn hình:** ở 1920×1080, những màn hình sau hiển thị đủ mà không phải cuộn trang. Danh sách dài
cuộn bên trong ô của nó.
- TaskComposer, kể cả khi đang mở danh sách model.
- Bảng quản lý model với khoảng 15 dòng.

## 6. Kiểm thử

**Unit (vitest):**
- Ghi đè `--model` cho cả 4 công cụ, gồm dạng `--model=` và `-c model=`.
- Các adapter đọc đủ trường mới, dùng fixture sẵn có.
- Run Qoder dùng nhiều model.
- `token-meter`.
- Công thức hiệu chỉnh, gồm các trường hợp: đủ mẫu, thiếu mẫu, mẫu nhiễu, reset giữa chừng, run chạy chồng.
- Migration và backfill.
- API trả 400 với model không hợp lệ.

**E2E (Playwright):**
- Tạo job có chọn model.
- Ghim, ẩn, hiện lại model.
- Nhập tỉ lệ tay.
- Không có thanh cuộn trang ở 1920×1080.

**Chạy thật:** mỗi công cụ chạy 1 task nhỏ với model chọn tay. Kiểm tra cờ `--model` trong log và các dòng
trong `run_model_usage`.

**Phát hành:** do main agent tự làm theo `AGENTS.md`:
- Tăng version patch.
- Chạy `scripts/package-desktop.ps1`.
- Chạy `npx vitest run test/release.test.ts` và `npx tsc --noEmit`.

## 7. Chuỗi nâng cấp

1. **Dữ liệu model & token** (file này)
2. Giám sát Jobs: gom theo dự án/plan, mỗi task hiện công cụ, model và token, bố cục không phải cuộn.
   Cần phần 1.
3. Thống kê theo ngày: bấm vào ngày để xem theo model, rồi theo công cụ. Cần phần 1.
4. Quản lý key harbor-key. Độc lập.
5. Hỗ trợ viết prompt/brief cho agent. Độc lập.

Mục 2 và 3 làm song song sau phần 1.
