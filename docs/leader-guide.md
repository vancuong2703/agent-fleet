# Hướng dẫn cho leader dùng Agent Fleet

Có thể dán toàn bộ nội dung này vào CLAUDE.md hoặc AGENTS.md của leader.

## Khi nào dùng fleet

Dùng fleet để giao các phần việc có phạm vi rõ, tiêu chí kiểm tra cụ thể và có thể
làm độc lập cho coding agent. Leader chịu trách nhiệm chia task, chọn agent,
đọc kết quả, review diff và quyết định merge. Các agent: `codex`, `qodercli`,
`agy`, `opencode`, `dsh`. Mỗi task chạy trong một git worktree riêng.

Không giao đồng thời các task phụ thuộc vào thay đổi chưa merge của nhau.
Chạy `fleet doctor` để kiểm tra agent đã cài và sẵn sàng; dùng `fleet ui` để
theo dõi task, log, diff, terminal và so sánh agent.

## Khi không kết nối được

Nếu CLI báo `Fleet server did not become healthy`, kiểm tra theo thứ tự:

1. Giữ app đang mở và sao chép lại phần kết nối hiện tại từ app. Cổng có thể
   thay đổi sau khi mở lại; chạy lại cả dòng `FLEET_DATA_DIR` và hàm `fleet`
   trong đúng cửa sổ PowerShell đang dùng.
2. Kiểm tra HTTP bằng `Invoke-RestMethod http://127.0.0.1:<cổng-trong-app>/api/health`
   (thay phần `<cổng-trong-app>` bằng cổng vừa sao chép). Kết quả cần có `ok: true`.
3. Nếu báo lỗi quyền truy cập socket, kiểm tra quyền kết nối loopback của môi
   trường chạy agent, hoặc thử lệnh trong PowerShell thông thường. Đây chưa phải
   bằng chứng server bị lỗi. Không tắt bảo vệ hệ thống để thử kết nối.
4. Chạy lại `fleet plan list --json`, `fleet list --json` rồi `fleet doctor`.
   Nếu vẫn lỗi, báo lại URL, lệnh và thông báo lỗi; không sao chép token hay nội
   dung file cấu hình chứa thông tin xác thực.

Đoạn kết nối mới đặt `FLEET_SERVER_URL` để ghim đúng app đang mở. Trong chế độ
này CLI không tự khởi động server khác khi kết nối thất bại. Không xoá biến này
để thử né lỗi; sao chép lại kết nối từ đúng app.

Nếu chạy CLI từ ứng dụng Windows có chuyển hướng AppData, cấu hình và token đọc
được có thể thuộc bản sao khác với app desktop. `FLEET_TOKEN_FILE` cho phép chỉ
định file token của đúng hồ sơ, chỉ truyền đường dẫn, không truyền giá trị token.
Ví dụ trên máy có quyền truy cập administrative share cục bộ:

```powershell
$env:FLEET_TOKEN_FILE = '\\localhost\C$\Users\<user>\AppData\Local\AgentFleetDesktop\token'
```

Đường dẫn này chỉ dùng đọc xác thực cho CLI; không đặt `FLEET_DATA_DIR` của
server lên network share. Xác nhận `fleet plan list --json` thành công trên URL
đã ghim trước khi giao task. Khi đổi sang hồ sơ khác, cập nhật hoặc xoá biến
`FLEET_TOKEN_FILE` đang có để tránh dùng xác thực của phiên trước.

### Kiểm tra đúng phiên: `fleet connection`

Đoạn kết nối còn đặt `FLEET_SERVER_INSTANCE` (mã phiên của server đang mở). CLI
chỉ gửi token tới listener trả về `service: agent-fleet` đúng mã phiên đó. Nếu
thấy `expected instance X, got Y`, bạn đang nói chuyện với phiên Fleet khác:
sao chép lại khối kết nối từ app, không sửa biến bằng tay.

`fleet connection [--json]` in URL, `instanceId`, có ghim hay không, đường dẫn
file token (không bao giờ in giá trị token) và gọi thử một API cần xác thực.
Đây là bước đầu tiên trong khối kết nối, trước `fleet plan list`.

### Tự động nhận diện server đang mở: `fleet connect`

Khi desktop app khởi động lại hoặc đổi cổng, các biến môi trường cũ (`FLEET_SERVER_URL`, `FLEET_SERVER_INSTANCE`) có thể không còn khớp với phiên server mới. Lệnh `fleet connect --auto` đọc trực tiếp file `server.json` đang hoạt động trong `dataDir()`, bỏ qua các biến môi trường cũ trong shell, xác minh kết nối và in ra các lệnh gán biến môi trường cập nhật cho terminal hiện tại:

```powershell
fleet connect --auto
# Hoặc chỉ định shell: --shell powershell (mặc định), --shell bash, --shell cmd
# Hoặc xuất JSON: fleet connect --auto --json
```

Trong PowerShell, có thể chạy `fleet connect --auto | Out-String | Invoke-Expression` để nạp ngay các biến môi trường mới vào phiên làm việc mà không cần sao chép thủ công.

### Lỗi 401: token không khớp (AppData bị chuyển hướng)

Ứng dụng đóng gói (MSIX) có thể ảo hoá `%LOCALAPPDATA%` thành
`%LOCALAPPDATA%\Packages\<pfn>\LocalCache\Local`, nên CLI đọc nhầm bản sao
token. Khi gặp 401, CLI liệt kê các bản sao dạng
`Packages\*\LocalCache\Local\<đường dẫn hồ sơ>\token`, nêu tên file đã tìm thấy
(chỉ đường dẫn) và in sẵn dòng PowerShell cần chạy, ví dụ:

```powershell
$env:FLEET_TOKEN_FILE = '\\localhost\C$\Users\<user>\AppData\Local\agent-fleet\token'
```

### Cơ sở dữ liệu: `fleet db`

Các lệnh làm việc trực tiếp trên `fleet.db` (offline), bản sao lưu nằm trong
`<thư mục dữ liệu>\backups`:

- `fleet db check` chạy kiểm tra toàn vẹn; thoát mã 1 nếu hỏng.
- `fleet db backup` sao chép database vào `backups` và in đường dẫn.
- `fleet db repair --yes` sao lưu trước, thử lần lượt REINDEX, tạo lại chỉ mục, dựng lại từ bảng, kiểm tra lại rồi in số dòng
  của từng bảng. Thiếu `--yes` thì chỉ in các bước sẽ làm và thoát mã 1. Lệnh
  từ chối chạy khi có server đang trả lời healthy ở URL đã cấu hình hoặc đã
  ghim: đóng app (hoặc `fleet server stop`) trước.

Nếu server không khởi động được, `<thư mục dữ liệu>\startup-error.json` ghi
nguyên nhân và gợi ý (CLI cũng hiển thị khi quá thời gian chờ). Mã `db_corrupt`
nghĩa là database không qua integrity_check: dùng `fleet db repair --yes`, hoặc
chọn "Sao lưu rồi sửa database" trong app desktop.

## Quy trình giao việc (PowerShell)

Tạo plan trên repo cần sửa; `--base` là nhánh nhận thay đổi; có thể chọn chế độ dependency với `--deps <link|copy|install|none>` (mặc định `link`):

```powershell
$plan = fleet plan create "Sửa trình soạn thảo" --repo "C:\du-an\repo" --base main --deps link --json | ConvertFrom-Json
```

Chế độ dependency `--deps`:
- `link` (mặc định): tạo thư mục `node_modules` thật trong worktree chứa các junction tới từng package trong `node_modules` của repo chính. Bỏ qua các thư mục cache (`.vite`, `.vitest`, `.cache`). Nhờ vậy các công cụ build/test có thể ghi cache tương đối bên trong worktree mà vẫn tái sử dụng dependency và không làm bẩn repo gốc.
- `copy`: sao chép toàn bộ thư mục `node_modules` (tốn dung lượng đĩa và thời gian hơn).
- `install`: chạy `npm ci` hoặc `npm install` cô lập trong worktree với cache riêng.
- `none`: không liên kết hay cài `node_modules` (cho repo không dùng Node hoặc task độc lập).

Viết brief vào file UTF-8, ví dụ `C:\du-an\brief-editor.md`, theo mẫu:

```markdown
## Mục tiêu
Mô tả hành vi cần có và vấn đề cần giải quyết.
## File liên quan
Liệt kê file cần đọc, file được sửa và mã hiện có cần tái sử dụng.
## Tiêu chí hoàn thành
Nêu kết quả quan sát được, trường hợp biên và giới hạn phạm vi.
## Lệnh kiểm tra
npm test
## Ràng buộc
Không commit trực tiếp nếu sandbox bị hạn chế. Chỉ sửa trong phạm vi task, giữ thay đổi để leader review.
Báo cáo file đã sửa, kiểm tra đã chạy và hạn chế còn lại.
```

Nếu worker chạy trong sandbox Windows bị hạn chế quyền git (ví dụ Codex/Qoder không tự chạy được `git commit` do khoá index trong worktree liên kết), worker có thể ghi thông điệp commit dự kiến vào file UTF-8 `.fleet/commit-message.txt` trong worktree. Khi hoàn thành task, Fleet sẽ đọc file này, loại bỏ BOM (Byte Order Mark nếu có), tự động commit sạch sẽ và xoá file/thư mục `.fleet`.

Giao task; `run` trả về ngay, không đợi agent hoàn thành. Có thể đặt giới hạn thời gian bằng `--timeout <duration>` (ví dụ `45m`, `2h`), chế độ `--deps`, quyền đọc ngoài `--allow-read <dir>` (lặp lại được) và tự động thử lại khi hết hạn ngạch `--retry-on-quota`:

```powershell
$task = fleet run --plan $plan.id --agent codex --title "Sửa editor" --brief "C:\du-an\brief-editor.md" --check "npm test" --timeout 45m --deps link --json | ConvertFrom-Json
fleet wait $task.id --timeout 30m --json
fleet result $task.id --json
fleet diff $task.id --stat
fleet diff $task.id
```

Cơ chế timeout và bảo toàn công việc dở dang:
- `--timeout <duration>` (ví dụ `30m`, `45m`, `2h`, `90s`) trên `fleet run`, `fleet retry`, `fleet continue` đặt giới hạn thời gian chạy cho agent.
- Khi thời gian chạy đạt **80%** hạn mức timeout, Fleet tự động gửi sự kiện cảnh báo `timeout_approaching` (`kind: warning`) để nhắc agent nhanh chóng kiểm tra và commit.
- Nếu hết thời gian timeout mà thay đổi trong worktree vẫn chưa được commit, Fleet tự động commit bảo toàn công việc dở dang với thông điệp `wip: timeout - <fallbackMessage>` (`wipCommitted: true`).

Chờ và theo dõi task:
- Chọn agent: `--agent codex`, `--agent qodercli`, `--agent agy`, `--agent opencode`, hoặc `--agent dsh`.
- Chờ nhiều task: `fleet wait <id1> <id2> --timeout 30m --json`.
- Chờ task bất kỳ: thêm cờ `--any` (`fleet wait <id1> <id2> --any --json`) để lệnh trả về ngay khi **bất kỳ task nào trong danh sách hoàn thành**, thay vì phải chờ tất cả kết thúc.
- `wait` hết hạn có thể trả về task còn chạy; đọc `task.status` trước khi hành động.
- Mã thoát của `wait` là 0 khi mọi task kết thúc thành công (trạng thái `review` hoặc `done`), không có lỗi agent và check passed; 1 trong các trường hợp còn lại.

Các trạng thái kết thúc trung thực (honest terminal states) trong `fleet result` và `fleet list`:
- `'review'`: chỉ xuất hiện khi lượt chạy thành công hoàn toàn (check lệnh pass, không có lỗi kỹ thuật, quota hay timeout). Đây là trạng thái duy nhất sẵn sàng để leader review và merge bình thường.
- `'failed'`: khi check thất bại (`checkPassed: false`), agent báo lỗi kỹ thuật hoặc thoát bất thường.
- `'timeout'`: khi lượt chạy vượt quá hạn giờ đã đặt (thay đổi dở dang được bảo toàn qua WIP commit nếu có).
- `'quota'`: khi agent cạn kiệt hạn mức sử dụng (402, 429, usage limit). Kết quả hiển thị thời điểm mở lại: `quota reset: <thời điểm>` (từ `run.quotaResetText`). Nếu có cờ `--retry-on-quota`, task sẽ tự động được lên lịch chạy lại khi quota phục hồi.

Thông tin chẩn đoán nâng cao trong `fleet result`:
- `model`: hiển thị model thực tế đã chạy. Nếu model thực tế khác với model yêu cầu ban đầu (ví dụ CLI tự chọn hoặc fallback), Fleet hiển thị cảnh báo mismatch rõ ràng: `<model yêu cầu> (thật: <model thực tế>)`.
- `actualBranch` / `branchWarning`: ghi nhận nhánh git thực tế trong worktree. Nếu agent tạo hoặc chuyển sang nhánh khác, Fleet tự động đối soát (reconcile) về nhánh dự kiến nếu an toàn, hoặc phát cảnh báo `branchWarning` nếu nhánh đã rẽ hướng (diverged).

Nếu chưa đạt, gửi ghi chú cụ thể rồi đợi và review lại (hỗ trợ các cờ `--timeout`, `--deps`, `--allow-read`, `--retry-on-quota`):

```powershell
fleet retry $task.id --note "Bổ sung xử lý file rỗng và chạy lại npm test" --timeout 30m --json
fleet wait $task.id --timeout 30m --json
fleet result $task.id --json
fleet diff $task.id
```

Retry tạo lần chạy mới trong cùng worktree, giữ brief gốc và thêm ghi chú.
Có thể đổi agent: `fleet retry <id> --agent qodercli --note "Sửa lỗi còn lại" --json`.
Dùng `fleet continue <id> --note "..."` khi muốn tiếp tục phiên làm việc hiện tại của agent để giữ ngữ cảnh hội thoại.

## AGY và quyền chạy lệnh

Fleet mặc định gọi AGY bằng `--mode accept-edits`: agent có thể sửa file,
nhưng một số lệnh cần người dùng duyệt. Chế độ headless không hiện được hộp hỏi
nên AGY có thể từ chối lệnh rồi vẫn thoát 0. Fleet nhận diện trường hợp này là
`failed`, `errorCategory: permission`; log giữ nguyên thông báo bị từ chối.
Check độc lập của fleet có thể PASS trong khi agent vẫn bị lỗi quyền.

Từ Fleet 2.7.41, có thể dùng cờ `--allow-read <dir>` (có thể truyền lặp lại nhiều lần trên `fleet run`, `fleet retry`, `fleet continue`):
- Fleet tự động chuẩn hoá đường dẫn sang định dạng POSIX, khử trùng lặp và sinh rule `read_file(<dir>)` trong `--settings` cấp riêng cho phiên làm việc của AGY.
- Cho phép AGY quyền đọc an toàn (read-only) các tài liệu tham khảo, thư mục chia sẻ, thư viện ngoài worktree/repo mà không cần can thiệp file cấu hình toàn cục và không cấp quyền ghi.

Để duyệt tương tác, mở `fleet ui`, chọn task, bấm **Mở terminal** để tiếp tục
phiên cũ. Nếu task còn chạy, dừng agent qua luồng tiếp quản trước khi thao tác.
Sau khi xử lý quyền, retry để fleet chạy lại brief và check, ghi nhận kết quả mới.

Để chạy headless, người vận hành có thể cấp trước đúng lệnh qua cấu hình AGY.
Ví dụ cho `node check.cjs`, ghép phần này vào mục `agents.agy` trong
`%LOCALAPPDATA%\agent-fleet\fleet.config.json`, giữ nguyên `bin` và các trường khác:

```json
{
  "extraArgs": [
    "--settings",
    "{\"permissions\":{\"allow\":[\"command(node check.cjs)\"]}}"
  ]
}
```

Đây là ví dụ cấu hình, không tự được bật khi nâng cấp. Chỉ thêm lệnh đã được
phép; cấu hình `extraArgs` áp dụng cho mọi task AGY dùng server đó. Khởi động
lại fleet server để nạp cấu hình. Không cần bật bỏ qua toàn bộ kiểm tra quyền.

## Chấm điểm sau khi review (từ 2.7.15)

Timeout mặc định mỗi lượt là **60 phút**, idle 10 phút và lệnh mạng 5 phút.
`timeouts` đã cấu hình tường minh vẫn được giữ. Fleet chèn hạn giờ thực tế vào
prompt ban đầu và prompt chạy tiếp; `fleet wait --timeout` chỉ giới hạn thời
gian chờ của lệnh, không đổi hạn giờ của agent.

Sau khi đọc diff và kiểm tra kết quả, leader ghi điểm **0–10** và số lỗi mình
phát hiện; trạng thái task `review` tự nó không có nghĩa là run đã thành công:

```powershell
fleet review <taskId> --score 8 --defects 2 --verdict partial --category ui --note "Cần sửa trạng thái lỗi khi lưu"
fleet reviews --model <modelId> --json
```

`--run <runId>` chọn đúng lần chạy cần chấm; nếu bỏ qua thì lấy lần mới nhất.
Gửi lại review cho cùng run từ cùng leader sẽ thay thế điểm cũ. Trang Đánh giá
chỉ lấy review mới nhất mỗi run để tránh đếm trùng. Các verdict là `pass`,
`partial`, `fail`; có thể chỉ ghi lỗi, không truyền `--score`.

Nhập điểm benchmark từ nguồn công bố, luôn giữ tên benchmark, thang điểm,
nguồn và ngày đo. Không gộp điểm phần trăm, Elo và 0–10 thành một điểm chung:

```powershell
fleet bench add --model <modelId> --benchmark "Example benchmark" --score 62.4 --scale % --source web --url https://example.com/results --at 2026-11-01
fleet bench import C:\bench\scores.json
fleet bench list --model <modelId> --json
```

File import là một mảng JSON; toàn bộ dữ liệu phải hợp lệ trước khi ghi.
Điểm tự chấm dùng `--source local --evaluator leader --task <taskId>`.
Để Codex/GPT-6 Astra chấm ảnh: tạo task đánh giá riêng với rubric cố định,
chọn model ID đã được CLI xác minh và nhập JSON điểm trả về. Astra hiện xuất
hiện dưới `opencode/gpt-6-astra` trong danh sách OpenCode trên máy phát triển;
quyền gọi thật còn phụ thuộc tài khoản. Fleet không tự chạy model chấm.

Trang **Đánh giá** thay So sánh agent, giữ view id `compare`. Một dòng tương
ứng agent/provider/model; chỉ model đã dùng hiện mặc định. Tok/s là tốc độ
hiệu dụng gồm thời gian tool/mạng. Run nhiều model không được dùng làm mẫu
tốc độ từng model. Chưa đủ 3 run, chưa có điểm leader hoặc chưa xác minh được
model thật thì kết quả chỉ là tạm tính, chưa có hạng chính thức.

Bảng giá chỉnh được tại trang Đánh giá và lưu trong
`<FLEET_DATA_DIR>\model-prices.json`; bản mặc định ở `shared/model-prices.json`
có URL/ngày tra chính hãng. USD là ước tính: API Standard, phí cache write,
tool, service tier và phụ phí context chưa được đo riêng. DeepSeek dùng giá
peak làm mốc, off-peak thấp hơn. Qoder quy đổi theo giá mua thêm $20/1.500
credit, không phải số tiền thực trả của gói. Giá chưa xác minh giữ `null`;
không suy giá model preview từ một model khác. Dữ liệu thiếu khác với 0.

## Checklist trước khi merge

- Task đã dừng chạy, kết quả đáp ứng mọi tiêu chí trong brief.
- Đã đọc `finalMessage`, danh sách file và toàn bộ diff; không có thay đổi ngoài phạm vi.
- `checkPassed` là `true`; nếu chưa có check, đã chạy kiểm tra phù hợp và đọc kết quả.
- Đã kiểm tra trường hợp biên, lỗi hồi quy và các task phụ thuộc.
- Repo gốc sạch và đang ở đúng `baseBranch` của plan.

Sau khi review đạt, merge qua fleet:

```powershell
fleet merge $task.id --json
```

Fleet tự commit thay đổi của worktree rồi merge vào nhánh gốc. Nếu repo bẩn,
sai nhánh hoặc có conflict, đọc lý do, giải quyết nguyên nhân rồi review lại;
không coi merge thất bại là hoàn tất.

Các cờ hỗ trợ khi merge:
- `fleet merge <id> --force`: cho phép ép merge task ở trạng thái `'failed'`, `'timeout'`, hoặc `'quota'` sau khi leader đã tự review cẩn thận mã nguồn và xác nhận kết quả đạt yêu cầu dù check tự động hoặc agent gặp sự cố.
- `fleet merge <id> --allow-dirty-unrelated`: cho phép merge khi repo chính đang có các file bẩn hoặc untracked chưa commit, với 2 điều kiện an toàn:
  1. Các file bẩn/untracked này **hoàn toàn không trùng lặp** với bất kỳ file nào mà task thay đổi.
  2. **Không có thay đổi nào đang được staged** trong git index của repo chính (nếu có staged changes, lệnh merge luôn bị chặn để tránh commit nhầm).
  Nếu có file trùng lặp hoặc staged changes, lệnh merge sẽ từ chối và liệt kê cụ thể các file xung đột (`overlapping` hoặc `files`).

Nếu bỏ kết quả, xoá worktree và nhánh task (lịch sử vẫn được giữ):

```powershell
fleet discard $task.id --json
```

Chẩn đoán: `fleet list --plan <plan-id> --json`, `fleet log <task-id> --follow`,
`fleet stop <task-id>`. Task cần tiếp quản: mở UI, chọn task, bấm **Mở terminal**;
nếu đang chạy, xác nhận dừng agent trước khi thao tác.

## Sao lưu và chẩn đoán khởi động

- Mỗi lần khởi động, server chạy `PRAGMA integrity_check`; nếu tốt và bản sao lưu mới nhất đã quá 24 giờ thì tạo
  `backups/fleet-<thời điểm>.db` (giữ 5 bản). Bản sao trước khi sửa nằm ở `backups/repair-<thời điểm>.db`.
- Khi khởi động thất bại, server ghi `startup-error.json` (nguyên nhân, hướng xử lý, log đã che thông tin nhạy cảm).
  App Desktop và CLI hiển thị nội dung này; file tự xoá sau lần khởi động thành công.
- `timeouts.networkMin` (mặc định 5, đặt 0 để tắt) dừng task khi lệnh mạng như `curl` treo. Chỉ có hiệu lực với
  Codex và Qoder; Antigravity và OpenCode không báo lệnh trước khi chạy xong nên vẫn dựa vào `idleMin`/`totalMin`.
  Trong brief nên yêu cầu agent đặt timeout cho mọi lệnh tải mạng.
