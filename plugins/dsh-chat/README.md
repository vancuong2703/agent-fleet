# DSH Chat 0.3.0

Terminal chat/code cho DeepSeek Harness Desktop **0.2.2-rc.1 và 0.2.2-rc.2** trên Windows. Màn hình chính có cá voi và chữ DeepSeek dạng pixel, ô nhập ở giữa, menu model có tìm kiếm và bảng lệnh. Các tool, model adapter, sandbox và session chạy bằng runtime DSH gốc.

## Bắt đầu

Trong thư mục dự án cần làm việc, gõ:

```cmd
dsh
```

**Đổi model:** nhấn **F2**, gõ tên, dùng ↑/↓ rồi Enter. Không cần nhớ `provider/model`. Lựa chọn được nhớ cho phiên mới và lần mở sau. Ctrl+F đánh dấu yêu thích; Ctrl+R tải lại catalog; Ctrl+A mở Desktop để cấu hình provider.

Metadata thinking lấy từ `resolveModelInfo()` của đúng route nếu catalog chỉ trả summary.
Danh sách JSON cho Fleet có `reasoningLevels` và `reasoningDefault`; không gửi prompt
để đọc metadata. Nếu resolve lỗi vẫn giữ model và trả warning, không xem catalog thiếu
là danh sách đầy đủ để từ chối route khác.

**Xem các thao tác khác:** Ctrl+P mở bảng lệnh; gõ `/` để tìm lệnh ngay từ ô nhập. Ctrl+O tìm hội thoại cũ. Gõ `@` ở đầu một từ để mở bộ chọn file.

Nếu đã cài lệnh `dsh` từ bản trước thì chỉ cần đóng cửa sổ chat cũ và chạy lại. Nếu CMD báo không tìm thấy lệnh, cài một lần:

```cmd
powershell -ExecutionPolicy Bypass -File "C:\TOOL\agent-fleet-upgrade\plugins\dsh-chat\install-command.ps1"
```

Mở lại terminal sau khi cài. Để dùng ngay trong CMD hiện tại:

```cmd
set "PATH=C:\TOOL\agent-fleet-upgrade\plugins\dsh-chat;%PATH%"
dsh
```

Có thể chạy trực tiếp `plugins\dsh-chat\dsh.cmd`. Frontend không cần `npm install`. Cần Node.js 22+; bản portable Agent Fleet tự dùng Node được đóng gói.

## Phím thường dùng

| Thao tác | Phím |
|---|---|
| Chọn model bằng tên | F2 hoặc Ctrl+X, rồi M |
| Bảng lệnh | Ctrl+P |
| Tìm/mở session | Ctrl+O hoặc Ctrl+X, rồi L |
| Phiên mới | Ctrl+X, rồi N |
| Build / Plan | Shift+Tab |
| Chọn thinking effort | Ctrl+X, rồi E |
| Chọn file/ảnh | `@` ở đầu từ hoặc Ctrl+X, rồi F |
| Gửi; chỉnh hướng tác vụ đang chạy | Enter |
| Xếp việc tiếp theo | Ctrl+X, rồi Q |
| Xuống dòng | Ctrl+J; Alt+Enter/Shift+Enter khi terminal hỗ trợ |
| Dừng tác vụ | Esc hoặc Ctrl+C khi đang chạy |
| Đóng menu | Esc |
| Cuộn lịch sử | PageUp / PageDown |
| Mở rộng/thu gọn output tool | F4 |
| Thoát và lưu | `/quit`, Ctrl+D; Ctrl+C khi rảnh và ô nhập trống |

Menu dùng ↑/↓, PageUp/PageDown và Enter. Tìm kiếm model/session không sửa draft đang viết. Draft cũng được giữ khi DSH hỏi quyền hoặc duyệt plan. Trong hộp câu hỏi, nhập số/câu trả lời; PageUp/PageDown đọc nội dung dài. Khi hỏi quyền, **y** chỉ cho phép một lần; Enter trống từ chối.

## Những cách truyền prompt

| Cách | Ví dụ |
|---|---|
| Mở chat bình thường | `dsh` |
| Có prompt đầu tiên | `dsh "Giải thích dự án này"` |
| Tham số prompt | `dsh -p "Sửa lỗi đăng nhập"` |
| Đọc task từ file UTF-8 | `dsh --prompt-file task.md` |
| Đính kèm code/ảnh | `dsh -p "Review code" -f src/auth.ts -f screenshot.png` |
| Chạy xong thoát | `dsh run "Tìm TODO và tóm tắt"` |
| Đọc stdin trong CMD | `type task.md \| dsh run` |
| Đọc stdin trong PowerShell | `Get-Content -Raw task.md \| dsh run` |
| JSONL cho script | `dsh run --json "Tóm tắt dự án"` |
| Tiếp tục phiên gần nhất của dự án | `dsh run --continue "Bổ sung kiểm tra"` |
| Mở một phiên cụ thể | `dsh --session session-...` |
| Chọn model bằng tham số | `dsh -m tokenharbor/deepseek-v4.1-flash:free` |
| Chọn effort trực tiếp | `dsh --effort high` |
| Mở ở thư mục khác | `dsh --cwd "C:\Projects\my-app"` |
| Chế độ lập kế hoạch | `dsh --plan` |

`--prompt-file`, stdin và prompt trực tiếp có thể kết hợp; chúng được ghép theo thứ tự đó, không xóa thụt lề code. Prompt giới hạn 1 MiB; file tham chiếu lớn hơn nên đính kèm bằng `--file`.

`dsh run` xuất text đã commit; `--json` xuất sự kiện JSONL gồm delta, tool, usage và bản ghi `final`. Mã thoát 0 chỉ khi hoàn tất; lỗi, hủy hoặc hết giờ trả mã khác 0. `--timeout 10m` đặt thời gian chờ (mặc định 60 phút). Chế độ không tương tác sẽ từ chối yêu cầu phê duyệt và báo cần mở session trong TUI; không treo chờ nhập.

## Lệnh và cấu hình

```cmd
dsh models --json
dsh sessions --json
dsh commands
dsh --help
dsh --check
dsh --doctor
```

`models`, `sessions` và `commands` không gửi prompt model và không tạo hội thoại trống. `--doctor` chỉ kiểm tra các dịch vụ khởi động, nhưng plugin bên ngoài vẫn có thể có tác dụng riêng lúc boot. `--check` chỉ đọc version.

| Lệnh trong chat | Tác dụng |
|---|---|
| `/models`, `/model` | Menu model có tìm kiếm |
| `/model provider/model` | Chọn route trực tiếp |
| `/effort` | Menu mức suy luận mà adapter hỗ trợ |
| `/commands`, `/help` | Tìm lệnh / hướng dẫn |
| `/new`, `/sessions`, `/resume` | Tạo hoặc chọn phiên |
| `/resume <id hoặc số>` | Khôi phục phiên; số lấy từ `/sessions list` |
| `/files`, `/attach` | Chọn file bằng menu |
| `/attach "C:\path\file.png"` | Đính kèm đường dẫn cụ thể |
| `/attachments clear` | Bỏ file đang chờ gửi |
| `/mode`, `/plan`, `/plan off` | Build / Plan |
| `/tools`, `/agents`, `/plugins` | Xem capability của profile |
| `/theme`, `/thinking` | Giao diện / ẩn hiện thinking |
| `/compact`, `/goal`, `/permission <preset>` | Lệnh native của DSH |
| `/desktop` | Mở các chức năng riêng của GUI |

Menu hợp nhất lệnh frontend với command registry của profile. Lệnh không tồn tại báo lỗi, không biến thành prompt tốn token. Các subcommand gốc vẫn dùng được: `dsh plugin ...`, `dsh headless ...`, `dsh web ...`, `dsh -V`, hoặc `dsh --native <arguments>`.

Model, mục yêu thích, theme và effort theo từng model lưu trong `$DSH_HOME/dsh-chat/<profile>.json`; chỉ lưu tùy chọn frontend. Credential vẫn do DSH quản lý. `--model` và `--effort` lúc gọi CLI áp dụng cho lần chạy đó; chọn từ menu được nhớ cho các phiên mới.

## Gọi qua Agent Fleet 2.7.29+

Trong app mới, sao chép phần **Kết nối Agent Fleet** sang terminal để lệnh `fleet` trỏ đúng server, rồi gọi:

```cmd
fleet run --plan PLAN_ID --agent dsh --model tokenharbor/deepseek-v4.1-flash:free --title "Sửa đăng nhập" --brief-text "Kiểm tra và sửa luồng đăng nhập"
fleet continue TASK_ID --model tokenharbor/deepseek-v4.1-flash-1017 --note "Bổ sung kiểm tra"
```

`--model` áp dụng riêng cho lượt đó; có thể thêm `#off`, `#high` nếu model hỗ trợ effort tương ứng. Không truyền model thì dùng lựa chọn của session được khôi phục, hoặc model mặc định trong profile headless cho session mới. Fleet không đọc/ghi model đã chọn trong menu CLI. Giữ cấu hình `agents.dsh.bin` trỏ tới `DeepSeek Harness.exe`; Fleet tự dùng Node và frontend đi kèm, không cần đăng ký `dsh` vào PATH.

Nút **Mở DeepSeek Harness** trong Terminal nay mở DSH Chat. Khi tiếp quản một task, terminal dùng worktree, session và model của lượt đó; F2 vẫn đổi model và Ctrl+P mở bảng lệnh. App Desktop vẫn mở được qua `/desktop`.

JSONL có bản ghi `session` và `model` trước prompt; mỗi câu trả lời đã commit có `step_end` với `stepId`, model và usage. Fleet chỉ tính usage từ các bước commit, bỏ usage stream/final lặp lại và history khi resume. Brief của Fleet luôn được gửi như prompt, kể cả khi bắt đầu bằng dấu `/`. Lượt cần approval hoặc câu trả lời của người dùng báo lỗi thay vì chờ nhập vô hạn.

App 2.7.28 đang chạy vẫn dùng adapter cũ; mở app 2.7.29+ và lấy kết nối mới để áp dụng tích hợp này. Không cần đổi profile hoặc API key.

## Phạm vi

- Mặc định dùng profile `headless` hiện có: provider, credential store, tool, skills, subagent và workflow của profile. Các bundle terminal/session search/worktree vẫn hoạt động nếu profile đã bật chúng.
- Ảnh/file đi qua attachment store DSH, tối đa 8 file, mỗi file dưới 20 MiB. Model cần hỗ trợ ảnh nếu muốn hiểu ảnh.
- Profile `desktop` thuộc Electron; plugin và preset chỉ có ở Desktop **không tự sao chép** sang CLI. Phiên có preset Desktop được báo rõ thay vì khôi phục sai.
- Preview HTML, trang login/provider/settings, GUI plugin và reminder/schedule bridge vẫn dùng Desktop. `Ctrl+A` trong menu model hoặc `/desktop` mở ứng dụng đó.
- `--profile` dành cho profile tùy chỉnh dựa trên `dsh-base`, không có frontend khác chạy cạnh tranh. `--patch` thêm overlay và `DSH_HOME` được giữ nguyên. DSH có thể tái tạo `cordis.yml` theo cơ chế gốc khi boot; frontend không sửa manifest hay patch model của profile.

## Kiểm chứng và phát triển

```powershell
node --test plugins/dsh-chat/test/chat.test.mjs plugins/dsh-chat/test/workbench.test.mjs
node plugins/dsh-chat/test/runtime-smoke.mjs
node plugins/dsh-chat/test/run-smoke.mjs
npx tsx plugins/dsh-chat/test/fleet-smoke.mts
node plugins/dsh-chat/test/render-preview.mjs
```

Runtime smoke dùng DSH thật và adapter cục bộ xác định trước, kiểm tra giao diện/stream/session cùng prompt trực tiếp, file, stdin, attachments, JSONL và mã thoát khi lỗi. Không gọi provider upstream thật, không dùng quota. Preview qua xterm.js dùng cùng renderer ANSI, có ba độ rộng và hai theme; dữ liệu minh họa được ghi nhãn. Các script integration/preview dùng dependency phát triển của repo, không phải dependency chạy frontend.

Node giữ TTY và giao diện; Electron-as-Node nạp plugin native DSH. IPC truyền trạng thái và thao tác, tránh log làm hỏng màn hình. Adapter, sandbox, tool, Agent và persistence do DSH vận hành. Overlay tạm không chứa key và được xóa sau khi thoát. Runtime được khóa vào version đã kiểm chứng.

Thiết kế tương tác tham khảo [OpenCode TUI](https://opencode.ai/docs/cli/tui) và [cách truyền prompt của OpenCode](https://opencode.ai/docs/cli/commands); bitmap và phần triển khai frontend được viết riêng.
