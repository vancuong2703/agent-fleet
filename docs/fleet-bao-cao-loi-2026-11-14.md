# Agent Fleet: lỗi gặp khi chạy thật và đề xuất cải thiện

Ngày: 2026-11-14. Phiên bản: Agent Fleet 2.7.35 → 2.7.36 → 2.7.38 (Windows 11, Node 24.20).
Bối cảnh: một leader (Claude) điều phối khoảng 60 task qua `fleet run` cho 5 agent (Codex `gpt-6.1-sol`, Qoder `Qwen4-Max-Preview`, OpenCode `tokenharbor/deepseek-v4.1-flash-1017`, agy `gemini-4-hydrogen-xhigh`, dsh mặc định) trên một repo npm workspaces (TypeScript, Vitest). Mỗi task một worktree Fleet, sau đó leader review và merge bằng git.

Đường dẫn trong tài liệu dùng `%LOCALAPPDATA%`, không ghi tên người dùng.

> Trạng thái: Đã xử lý trong **Agent Fleet Desktop 2.7.41** (xem [ghi chú phát hành](releases/2.7.41.md)); mục #4 đã xử lý từ 2.7.39.

---

## Tóm tắt mức độ

| # | Lỗi | Agent | Mức | Số lần gặp |
|---|---|---|---|---|
| 1 | Sandbox không ghi được git của worktree | Codex, dsh | Cao | mọi task Codex/dsh (~20) |
| 2 | Vitest không khởi động trong sandbox | Codex | Cao | mọi task Codex có test (~15) |
| 3 | Worktree không có `node_modules` | tất cả | Cao | mọi task |
| 4 | `--thinking` làm Qoder CLI thoát lỗi | Qoder | Cao | mọi task Qoder có `--thinking` (2.7.38) |
| 5 | Hết giờ (~20 phút) cắt ngang, không báo trước | agy | Trung bình | 1 |
| 6 | Thợ commit trên nhánh tự đặt, kết quả không hiện | Qoder, OpenCode | Trung bình | 4 |
| 7 | Trạng thái task `review` cả khi lần chạy hỏng | tất cả | Trung bình | ~6 |
| 8 | Hết hạn mức không được phân loại riêng | Codex | Trung bình | 3 |
| 9 | Cổng và instance đổi mỗi lần mở app | CLI | Trung bình | 3 lần mở lại |
| 10 | `fleet merge` từ chối khi checkout chính có file chưa commit | merge | Thấp | luôn |
| 11 | Nhãn model khác model thật | Qoder | Thấp | luôn |
| 12 | agy headless không đọc được file ngoài worktree | agy | Thấp | 2 |
| 13 | Thông điệp commit có BOM | OpenCode | Thấp | 2 |
| 14 | dsh: danh sách model rỗng, `reasoning` bắt buộc `model` | dsh | Thấp | luôn |

---

## Chi tiết

### 1. Sandbox không ghi được git của worktree (Codex, dsh)

Tái hiện: `fleet run --agent codex ...` trên repo có `.git` thật; thợ chạy `git switch -c <nhánh>` hoặc `git add`.

Đầu ra:
```
fatal: cannot lock ref 'refs/heads/n0i/t3-event-log-reader': unable to create directory for <repo>/.git/refs/heads/n0i/t3-event-log-reader
fatal: Unable to create '<repo>/.git/worktrees/t-xxxxxx/index.lock': Permission denied
```
Worktree Fleet có gitdir nằm trong `.git` của repo chính (`.git/worktrees/<id>`), mà sandbox chỉ cho ghi thư mục worktree. Thợ làm xong nhưng không commit được, leader phải commit hộ cho mọi task.

Mong đợi: thợ commit được trên nhánh `fleet/<plan>/<task>` của chính nó.

Đề xuất: cho sandbox ghi `.git/worktrees/<id>/` và `.git/refs/heads/fleet/<plan>/` (cùng `objects/` để thêm object). Nếu không được, Fleet tự commit sau khi lần chạy kết thúc, với thông điệp lấy từ báo cáo cuối của thợ hoặc từ một tệp quy ước (ví dụ `.fleet/commit-message.txt`).

### 2. Vitest không khởi động trong sandbox (Codex)

Tái hiện: trong worktree có junction `node_modules` → `node_modules` của repo chính, chạy `node node_modules/vitest/vitest.mjs run --root packages/daemon`.

Đầu ra lần 1:
```
Error: EPERM: operation not permitted, open '<worktree>/node_modules/.vite-temp/vite.config.ts.timestamp-<id>.mjs'
```
Lần 2 (`--configLoader runner --cache false --fsModuleCache false`):
```
Error: Failed to create Vitest API token at %LOCALAPPDATA%/vitest/.vitest-secret-token or <worktree>/node_modules/.vitest/.vitest-secret-token
```
Hệ quả: thợ không tự kiểm được test, nên dừng và ghi blocker. Leader phải chạy test ngoài sandbox cho mọi task Codex.

Đề xuất: Fleet đặt sẵn biến môi trường cho lần chạy để mọi cache và tệp tạm nằm trong worktree, ví dụ `<worktree>/.fleet-tmp/`: `TMP`, `TEMP`, `npm_config_cache`, `LOCALAPPDATA` (hoặc biến riêng của Vitest cho thư mục token), `VITE_CACHE_DIR`. Thêm `.fleet-tmp/` vào exclude của worktree. Lỗi cùng loại từng gặp với npm: `EPERM` ở cache của npm.

### 3. Worktree không có `node_modules` (tất cả)

Worktree mới chỉ có mã. Mọi thợ phải tự tạo `mklink /J node_modules <repo>/node_modules` (và `web/node_modules`, …) rồi nhớ xoá trước khi commit; junction trỏ ra ngoài vùng sandbox được ghi, nên dẫn tới lỗi số 2.

Đề xuất: tuỳ chọn plan/run `--deps link|copy|none`. `link`: Fleet tạo junction cho mọi `node_modules` có trong repo chính (đọc `workspaces` của `package.json`) và thêm chúng vào exclude của worktree; kết hợp với đề xuất số 2 để cache không ghi vào junction. Tuỳ chọn `install`: chạy `npm ci --prefer-offline` một lần cho worktree.

### 4. `--thinking` làm Qoder CLI thoát lỗi (2.7.38)

Tái hiện: `fleet run --agent qodercli --model Qwen4-Max-Preview --thinking xhigh ...`. `GET /api/agents/qodercli/reasoning?model=Qwen4-Max-Preview` trả `["off","low","high","xhigh"]`.

Đầu ra:
```
An unexpected critical error occurred:Error: --thinking enabled requires --thinking-budget <tokens>.
```
Đề xuất: ánh xạ mức sang `--thinking-budget <tokens>` cho Qoder (ví dụ low 4k, high 16k, xhigh 32k, theo tài liệu của Qoder), hoặc ẩn các mức này cho tới khi ánh xạ xong. Thêm một bài kiểm tự động: với mỗi agent và mỗi mức thinking mà `reasoning` trả về, CLI của agent phải nhận cờ đó.

### 5. Hết giờ cắt ngang, không báo trước (agy)

Một task agy chạy ~20 phút thì bị dừng (`run.status = timeout`) đúng lúc đã sửa xong 5 mục, chưa chạy kiểm cuối và chưa commit. Thay đổi còn trong worktree nhưng thợ không kịp hoàn tất. `fleet.config.json` không có khoá `timeouts`, nên đây là giá trị mặc định.

Đề xuất:
- `fleet run --timeout <phút>` theo từng task.
- Gửi thợ một thông điệp ở 80% thời gian ("còn N phút, chạy kiểm và commit ngay").
- Khi hết giờ: tự commit tạm (`wip: timeout`) trên nhánh của task để không mất việc, và ghi rõ trong kết quả.

### 6. Thợ commit trên nhánh tự đặt (Qoder, OpenCode)

Thợ chạy `git switch -c n0b/t3-app-shell` (theo quy ước của repo) rồi commit ở đó. Nhánh `fleet/<plan>/<task>` vẫn trỏ về commit gốc. `git merge fleet/<plan>/<task>` không mang gì; leader suýt bỏ sót 2 lần.

Đề xuất: cuối lần chạy, Fleet ghi `HEAD` và nhánh hiện tại của worktree vào kết quả; liệt kê mọi commit mới so với nhánh gốc ở bất kỳ nhánh nào; nếu `HEAD` không còn ở nhánh Fleet thì cảnh báo, hoặc tự đưa nhánh Fleet tới `HEAD`.

### 7. Trạng thái task `review` cả khi lần chạy hỏng

`fleet result` cho `task.status = "review"` trong khi `run.status` là `failed`, `timeout` hoặc lần chạy dừng vì hết hạn mức. Ai chỉ nhìn trạng thái task (giao diện, script chờ) sẽ tưởng task đã xong.

Đề xuất: trạng thái task phản ánh kết quả lần chạy (`review` chỉ khi lần chạy `done`; còn lại `failed` / `timeout` / `quota`). `fleet wait <id>` trả mã thoát khác 0 khi lần chạy không thành công. Thêm `fleet wait --any <id...>` để chờ task đầu tiên xong trong một nhóm.

### 8. Hết hạn mức không được phân loại riêng (Codex)

Log có:
```
{"type":"error","message":"You’ve hit your usage limit. ... try again at 1:13 PM."}
```
nhưng kết quả chỉ là `failed` chung (hoặc task `review` với worktree trống).

Đề xuất: `errorCategory: "quota"` kèm thời điểm mở lại đọc từ thông báo; tuỳ chọn tự xếp hàng chạy lại sau thời điểm đó.

### 9. Cổng và instance đổi mỗi lần mở app

Sau mỗi lần mở lại app, lệnh CLI cũ báo:
```
Pinned Fleet app is unavailable at http://127.0.0.1:53437. Copy the current connection from the app; no second server was started.
```
Người dùng phải dán lại khối kết nối.

Đề xuất: ghi `{url, instanceId, pid}` hiện hành vào `%LOCALAPPDATA%\AgentFleetDesktop\server.json`; CLI tự đọc khi không có `FLEET_SERVER_URL`, hoặc có lệnh `fleet connect --auto`.

### 10. `fleet merge` từ chối khi checkout chính có file chưa commit

Checkout chính luôn có vài file của người dùng chưa commit (không liên quan task). `fleet merge` từ chối, leader phải tự `git merge --no-ff`.

Đề xuất: chỉ từ chối khi file chưa commit trùng với file mà nhánh sẽ thay đổi; hoặc tuỳ chọn `--allow-dirty-unrelated`.

### 11. Nhãn model khác model thật (Qoder)

Chạy `--model Qwen4-Max-Preview`; giao diện Fleet ghi "auto"; báo cáo của thợ ghi `Qoder CLI (dfmodel)`. Không rõ model nào thật sự đã chạy.

Đề xuất: đọc model thật từ đầu ra hoặc usage của từng CLI và hiện cạnh nhãn yêu cầu; cảnh báo khi hai giá trị khác nhau.

### 12. agy headless không đọc được file ngoài worktree

`read_file` với đường dẫn tuyệt đối ngoài worktree bị từ chối. Brief phải viết lại chỉ dùng đường dẫn tương đối.

Đề xuất: ghi rõ giới hạn này trong tài liệu agent, hoặc tuỳ chọn danh sách thư mục chỉ-đọc được phép.

### 13. Thông điệp commit có BOM (OpenCode trên Windows)

Hai commit có ba byte `EF BB BF` ở đầu thông điệp.

Đề xuất: Fleet hoặc adapter OpenCode bỏ BOM khi ghi tệp thông điệp commit (đọc/ghi UTF-8 không BOM).

### 14. dsh: danh sách model rỗng, `reasoning` bắt buộc `model`

`GET /api/agents/dsh/models` rỗng; `GET /api/agents/dsh/reasoning` không có `model` trả `400 querystring/model must NOT have fewer than 1 characters`.

Đề xuất: liệt kê model mặc định của dsh; cho `reasoning` dùng model mặc định khi không truyền.

---

## Ưu tiên đề xuất

1. Môi trường worktree chạy được ngay (số 1, 2, 3): phần lớn công leader bỏ ra là commit hộ và chạy test hộ.
2. Kết quả trung thực (số 6, 7, 8): trạng thái đúng và đủ commit thì leader tự động hoá được việc chờ và merge.
3. Thinking của Qoder (số 4): đang chặn hẳn việc dùng mức thinking.
4. Hết giờ an toàn (số 5), kết nối tự động (số 9).
5. Các mục còn lại.
