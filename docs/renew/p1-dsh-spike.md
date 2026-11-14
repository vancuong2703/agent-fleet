# P1 — Spike DSH Bridge: Rust gọi DeepSeek Harness qua `dsh-chat.mjs`

Ngày lập: 14/11/2026. Phạm vi: **hai file** — `native-slint/src/dsh_bridge.rs` và tài liệu này.
Đối chiếu với [hợp đồng kiến trúc P0-B](p0-architecture-contract.md) §3 (DSH bridge S1–S4) và
[plan renew](../superpowers/plans/2026-11-14-agent-fleet-renew-rust-slint.md) §4/§7.

Nhãn dùng xuyên tài liệu: **[NGUỒN]** đọc trực tiếp từ source (kèm số dòng);
**[CHX]** chưa chạy được thí nghiệm — không được coi là đã xác minh; **[CHẶN]** bị chặn bởi môi trường.

Trạng thái: **code đã viết, chưa biên dịch và chưa chạy lệnh DSH thật.** Lý do ở §1.2. Cả bốn sản phẩm
S1–S4 vẫn **chưa đạt**; tài liệu này chốt được phần hợp đồng suy ra từ source và ghi lại đúng những gì
còn phải đo, không thay thế số đo.

---

## 1. Trạng thái thực thi

### 1.1 Việc đã làm được

| Việc | Kết quả | Bằng chứng |
| --- | --- | --- |
| Đọc source để chốt argv/env/JSONL | Xong | `plugins/dsh-chat/bin/dsh-chat.mjs`, `bin/dsh.mjs`, `src/cli-options.mjs`, `src/core.mjs`, `src/plugin.mjs`, `server/adapters/dsh.ts`, `server/dsh-chat.ts`, `server/model-list.ts`, `server/adapters/metadata.ts`, `server/reasoning.ts`, `shared/reasoning.ts`, `test/server/dsh.test.ts` |
| Viết bridge helper bằng Rust (`std` + `serde_json`) | Xong, 25 test trong `#[cfg(test)]` | `native-slint/src/dsh_bridge.rs` |
| Phát hiện 2 lỗi argv trong brief (mục 3) | Xong, đã khóa bằng test | §3 F1, F2 |
| Chạy `cargo test` / `rustfmt` | **[CHẶN]** chưa chạy | §1.2 + §12 |
| Chạy `-V` và `models --json` thật | **[CHẶN]** chưa chạy | §1.2 + §13 |

### 1.2 Vì sao chưa chạy được lệnh thật **[CHẶN]**

Mọi lệnh shell trong phiên này đều thất bại **trước khi** chương trình được thực thi:

- `pwsh -Command "Write-Output shell-ok"` → stdout rỗng, stderr rỗng, exit code `3221225794`
  (`0xC0000142`, `STATUS_DLL_INIT_FAILED`). Lặp lại y hệt, kể cả trong một subagent độc lập.
- `terminal_open` (PTY bền) → `no PTY backend registered for "shell"`.
- Đề nghị mở rộng sandbox cho đúng lệnh đó bị từ chối, nên không có đường vòng nào được dùng.

Hệ quả: không chạy được `DeepSeek Harness.exe`, không chạy được `node`, `rustc`, `cargo`, `rustfmt`.
**Không có số đo nào trong tài liệu này được tạo ra từ lệnh thật**; mọi dòng có nhãn **[CHX]** phải được
đo lại ở máy có shell. Đây không phải lỗi của bridge hay của DSH.

---

## 2. Bề mặt khởi chạy đã chốt theo source

Bốn lệnh bridge, đúng thứ tự argv mà `cli-options.mjs:11–38` chấp nhận:

| # | Mục đích | argv (sau `electron_exe`) | env | stdin |
| --- | --- | --- | --- | --- |
| 1 | Version runtime native (`dsh -V`) | `--expose-internals <install>\resources\app.asar\dsh\node_modules\@deepseek-ai\dsh-desktop-host\lib\cli.js -V` | `ELECTRON_RUN_AS_NODE=1` | null |
| 2 | Self-check bridge (`--check`) | `<entry> --install <dir> --check` | `ELECTRON_RUN_AS_NODE=1` | null |
| 3 | Liệt kê model | `<entry> models --install <dir> --json` | `ELECTRON_RUN_AS_NODE=1`, `DSH_CHAT_FLEET=1` | null |
| 4 | Headless run | `<entry> run --install <dir> [--model <m>] [--effort <e>] --json --permission workspace-write --cwd <cwd> [--session <id>] -` | `ELECTRON_RUN_AS_NODE=1`, `DSH_CHAT_FLEET=1` | brief (UTF-8, rồi **đóng**) |

Căn cứ **[NGUỒN]**: lệnh 4 trùng khớp từng phần tử với `server/adapters/dsh.ts:178–193` và
`test/server/dsh.test.ts:139–159`; lệnh 3 trùng khớp `server/model-list.ts:79`; lệnh 1 trùng khớp
`dshCliArgs` (`server/adapters/dsh.ts:46–52`) và `dsh.mjs:7–15`; lệnh 2 là nhánh `--check` của
`dsh-chat.mjs:71`.

Quy ước cố định của bridge `[NGUỒN]`:

- `install_dir` = `path.win32.dirname(bin)` (`server/dsh-chat.ts:16`), tức giá trị của `--install`.
- `ELECTRON_RUN_AS_NODE=1` do bridge tự đặt cho runtime con (`dsh-chat.mjs:67`, `:87`), và ở phía Rust
  nó đặt cho chính `DeepSeek Harness.exe` để chạy `.mjs` — nhờ vậy **không cần `node.exe` hệ thống**.
- `DSH_CHAT_FLEET=1` có hai tác dụng thật: (a) bỏ qua preferences của người dùng
  (`core.mjs:129` → `preferences = {}`), (b) **không** diễn giải brief bắt đầu bằng `/` thành lệnh nội bộ
  (`plugin.mjs:80` → `const command = !options.fleet && /^\/[^\s]+/.test(prompt)`). Thiếu cờ này, một
  brief kiểu `/help` sẽ chạy như lệnh cục bộ thay vì gửi cho model.
- Thời gian: startup handshake **45 s** (`dsh-chat.mjs:97`), shutdown **12 s** (`:95`), job mặc định
  **60 phút** khi không có `--timeout` (`:130`). Adapter **không** truyền `--timeout`; Rust core tự kill.
- Exit code (`dsh-chat.mjs:166`): `0` chỉ khi process con thoát 0 **và** đã `interactive|doctor|finalSeen|listed`.
  Vì bridge chặn version **trước khi spawn** (`:72`), một runtime lạ cho ra: stderr `DSH: ...`, exit ≠ 0,
  và **không có dòng `final`** → Rust phải hiện đây là lỗi cấu hình runtime, không phải lỗi agent.
- Whitelist runtime: chỉ `0.2.2-rc.1` và `0.2.2-rc.2` (`dsh-chat.mjs:72`). Frontend hiện là
  `dsh-fleet-chat` **0.3.0** (`plugins/dsh-chat/package.json:4`).

---

## 3. Hai cái bẫy argv (đã sửa trong code, khác brief)

### F1 — `dsh-chat.mjs ... -V` không tồn tại, luôn thất bại **[NGUỒN]**

Brief yêu cầu chạy `DeepSeek Harness.exe dsh-chat.mjs --install <dir> -V`. Nhưng `-V` không nằm trong
bảng option của frontend (`cli-options.mjs:4–10`), không phải `--version`, và rơi vào nhánh
`arg.startsWith('-')` → **throw** `Unknown option: -V. See dsh --help.` (`cli-options.mjs:35`), bắt ở
`dsh-chat.mjs:168–169` → stderr `DSH: Unknown option: -V. See dsh --help.`, exit 1.

`-V` là cờ của **runtime native**, do `bin/dsh.mjs:7–15` chuyển tiếp (`dsh -V`), tức
`cli.js -V` với `ELECTRON_RUN_AS_NODE=1`. `dsh_bridge::build_version_command` vì vậy dựng **đường
native**: `[--expose-internals, <install>\resources\app.asar\...\cli.js, -V]` — đúng đường
`dshAdapter.detect` đang chạy trong production, và vẫn có `-V` như brief yêu cầu.
Đường bridge tương đương (in cả version frontend, runtime và install) là `build_check_command`
(`--check`, `dsh-chat.mjs:71`).

### F2 — Thứ tự `models` nguy hiểm: sai thứ tự = **tốn quota model** **[NGUỒN]**

`cli-options.mjs:19` chỉ nhận từ khóa thao tác ở **`argv[0]`**: `if (i === 0 && ['run','models','sessions','commands'].includes(arg))`.
Với argv theo brief `--install <dir> models --json`, chữ `models` không ở vị trí 0 nên bị đẩy vào
`positional` (`:36`) và trở thành **prompt**. Vì stdout/stdin là pipe (không phải TTY), `dsh-chat.mjs:75–78`
đổi thao tác `chat` → `run` với prompt `"models"` — tức một lượt gọi model thật. Đây không phải lỗi hiển
thị mà là chi phí thật.

Thứ tự đúng, trùng `server/model-list.ts:79`: `<entry> models --install <dir> --json`.
`dsh_bridge::build_models_command` dựng đúng thứ tự này; test
`models_probe_keeps_the_operation_keyword_first` khóa lại.

Hệ quả cho lệnh 4: `run` cũng **phải** ở vị trí 0 (`dsh-chat.mjs` nhận `run` ở `argv[0]`), nên argv của
`build_headless_command` bắt đầu bằng `<entry> run …` chứ không phải `<entry> --install …`.

---

## 4. Hợp đồng JSONL: `stdout` của `dsh-chat run --json`

Một object JSON mỗi dòng. Bảng dưới là ánh xạ Rust đã viết (`parse_dsh_event_line`), đối chiếu bảng 3.2
của hợp đồng P0-B; các nhánh không có chỗ trong `DshEvent` giữ nguyên thành `Unknown(Value)`.

| Dòng `stdout` | Nguồn | `DshEvent` |
| --- | --- | --- |
| `{type:'session', sessionId}` | `dsh-chat.mjs:118–120` | `Session(String)` |
| `{type:'text', text}` | `core.mjs:401` | `Message(String)` |
| `{type:'thinking_delta'\|'thinking', text}` | `core.mjs:143` | `Thinking(String)` |
| `{type:'tool_call', tool, callId, arguments}` | `core.mjs:410` | `ToolUse { name, input }` (`arguments` chuỗi JSON được parse; chuỗi không phải JSON giữ nguyên) |
| `{type:'tool_result', callId, text, isError}` | `core.mjs:411` | `ToolResult { output, is_error }` |
| `{type:'step_end', stepId, model, usage}` | `core.mjs:403–406` | `Usage { … }` |
| `{type:'status', phase:'step_end', usage}` | `server/adapters/dsh.ts:115–127` | `Usage { … }` (chỉ khi `phase == step_end`) |
| `{type:'usage', usage}` | `core.mjs:144` | `Usage { … }` |
| `{type:'interaction_required', kind}` | `core.mjs:445`, `:452` | `Error { category:'agent', text:'DSH requires an interactive <kind>…' }` — **nguyên văn** `server/adapters/dsh.ts:141` |
| `{type:'final', finishReason≠'completed', error, errorCode}` | `dsh-chat.mjs:146` | `Error { category, text }` |
| `{type:'final', reason:{kind:'error', error:{code,message}}}` | `dsh-chat.mjs:146` | `Error { category, text }` |
| `{type:'final', …, text}` | `dsh-chat.mjs:146` | `Message(String)` |
| `{type:'final', sessionId, finishReason:'error', error:'Runtime ended before returning a complete result.'}` | `dsh-chat.mjs:160–163` (tự sinh) | `Error { category:'agent', … }` |
| `{type:'model', model, effort}` | `dsh-chat.mjs:121–125` | `Unknown(Value)` — xem Q7 |
| `{type:'text_delta'}` | `core.mjs:142` | `Unknown(Value)` (partial của `text`, không được cộng hai lần) |
| dòng khác / type lạ | runtime in nguyên văn | `Unknown(Value)` |
| dòng trắng | — | `Ok(None)` |
| không phải JSON / không phải object | log rác, dòng bị cắt, text crash | `Err` — **chỉ kèm số byte, không kèm nội dung** |

Quy tắc trạng thái mà **caller** phải tự làm (hàm parse là thuần):

1. `final.text` lặp lại `text` cuối → phải dedupe theo `lastText` (`server/adapters/dsh.ts:74`, `:156`).
2. `sessionId` còn xuất hiện trên dòng không phải `session` (kể cả `final`) → dùng `event_session_id`.
3. `usage` là **delta theo bước**, phải cộng dồn; DSH **không** đánh `attributionOnly`
   (`server/adapters/dsh.ts:119–121`).
4. `errorCategory` (`server/adapters/dsh.ts:55–60`): `errorCode === 'SERVER'`, `\b503\b`/`\b429\b`, hoặc
   `network|socket hang up|ECONNRESET|ETIMEDOUT|fetch failed` ⇒ `system`; còn lại `agent`.
5. **`null` khác `0`**: `cost_usd: Option<f64>` giữ `None` (không báo) khác `Some(0.0)` (báo đúng 0).
   Ba trường token là `u64` theo yêu cầu thiết kế nên `null`/thiếu key ⇒ `0`; nếu core cần giữ `null`
   cho token thì phải đổi kiểu ở đây trước khi dùng. DSH chuẩn hoá `inputExcludesCache = true`
   (`server/adapters/dsh.ts:119`) — tức `inputTokens + cacheReadTokens`; bản Rust giữ **giá trị thô**
   (`input_tokens`, `cached_tokens`) và để tầng map sang `FleetEvent` áp quy tắc cộng đó.
6. Q7 (nguồn sự thật cho model) vẫn **chưa chốt trong code**: dòng `{type:'model'}` ở lại `Unknown`,
   không tự suy ra model; `build_headless_command` đặt model qua `--model` khi người dùng chọn.

---

## 5. `models --json`: một JSON object, không phải JSONL **[NGUỒN]**

- Bridge in **một dòng duy nhất**: `plugin.mjs:67` gửi `{type:'listing', data}`, `dsh-chat.mjs:136` in
  `JSON.stringify(message.data)`; `data = await controller.catalog()` = `{ items, warning }`
  (`core.mjs:206–229`).
- Trường trong mỗi item là **camelCase**: `id`, `label`, `description`, `group`, `provider`, `model`,
  `reasoningLevels`, `reasoningDefault`, `favorite` (`core.mjs:219–223`). Brief giả định
  `name` / `reasoning_levels` / `reasoning_default` / `free` — **không có trên wire**. Bản Rust chấp nhận
  cả hai cách viết; `name` lấy từ `label` (thiếu thì bằng `id`), và `free` **suy ra** từ hậu tố `:free`
  của model id, hoặc từ `free`/boolean nếu runtime có phát.
- `reasoningDefault` chỉ được giữ khi nằm trong `reasoningLevels` đã lọc, đúng quy tắc
  `server/model-list.ts:100–101`; level lạ (ví dụ `bogus`) bị bỏ.
- `warning` khác rỗng ⇒ danh sách **thiếu provider**, không được coi là đầy đủ
  (`server/model-list.ts:103–107`) → `parse_models_response` trả về `DshModelList { items, warning }`.
- Liệt kê **không** đọc hay ghi gì của người dùng: `DSH_CHAT_FLEET=1` làm `preferences = {}` (`core.mjs:129`);
  `DSH_CHAT_FLEET` cũng là cách `server/model-list.ts:80` đang gọi.

Mã lỗi Rust tương ứng: catalog rỗng, không phải JSON, `items` không phải mảng, item không phải object,
item thiếu `id`, `id` không hợp lệ theo `isValidModelId` (`server/adapters/metadata.ts:133–135`). Thông báo
lỗi **không** chứa payload (payload có thể chứa credential do người dùng dán vào).

---

## 6. Kênh IPC: vì sao Rust **vẫn cần** sidecar JS (trả lời điều kiện 2, §3.3)

**Phát hiện:** kênh IPC `stdio: [..., 'ipc']` (`dsh-chat.mjs:88`) là kênh giữa **bridge và runtime DSH**,
do Node tạo cho tiến trình con của nó. Rust **không** cần tạo kênh này để *điều khiển* bridge: phía Rust
chỉ cần ba pipe (`stdin`/`stdout`/`stderr`) và một Job Object để sở hữu cây tiến trình.

Hệ quả cho quyết định:

- Rust **không thể** thay `dsh-chat.mjs` bằng `std::process` thuần, vì bridge phải là Node để mở kênh IPC
  với runtime và để chạy overlay/plugin. Vì vậy **sidecar JS vẫn còn** — câu đúng là "core Fleet bằng
  Rust; DSH bridge vẫn cần runtime Node/Electron đã cài" (plan §4, hợp đồng §3.3).
- Nhưng **không cần thêm `node.exe` hệ thống**: `DeepSeek Harness.exe` với `ELECTRON_RUN_AS_NODE=1` là
  carrier đủ để chạy `dsh-chat.mjs`. **[CHX]** — đây là câu hỏi chính chưa có bằng chứng chạy thật
  (hợp đồng §4.2). Cần đo ở §13 lệnh 1–4.
- RAM/kích thước: bridge + runtime là tiến trình JS/Electron, phải **cộng đủ** vào App RAM và kích thước
  unpacked (Gate G3), không tách ra ngoài.

---

## 7. Quy tắc resolve đường dẫn

| Thành phần | Nguồn | Ghi chú |
| --- | --- | --- |
| `electron_exe` | `<root>\DeepSeek Harness.exe` | `core.mjs:23` |
| `install_dir` | `dirname(electron_exe)` | `server/dsh-chat.ts:16`; là giá trị `--install` |
| `dsh_chat_entry` (dev repo) | `<app_root>\plugins\dsh-chat\bin\dsh-chat.mjs` | `server/dsh-chat.ts:7` |
| `dsh_chat_entry` (portable) | `<app_root>\resources\plugins\dsh-chat\bin\dsh-chat.mjs` | `server/dsh-chat.ts:7` (bản `../../`) |
| runtime CLI entry | `<install_dir>\resources\app.asar\dsh\node_modules\@deepseek-ai\dsh-desktop-host\lib\cli.js` | `core.mjs:24–25`; dùng cho `-V` |
| Thứ tự root cài đặt | `DSH_CHAT_INSTALL` → `%USERPROFILE%\AppData\Local\Programs\DeepSeek Harness` → `%LOCALAPPDATA%\Programs\DeepSeek Harness` | `core.mjs:19–21` |
| Điều kiện hợp lệ | chỉ khi tồn tại `DeepSeek Harness.exe` | `core.mjs:27` |

`resolve_default_dsh_spec(repo_or_app_root)` trong Rust giữ đúng thứ tự này và trả `None` (không panic)
khi thiếu bất kỳ mảnh nào. **Lưu ý về MSIX/portable:** đường dẫn `%LOCALAPPDATA%` có thể bị ảo hoá; khi
Fleet đóng gói portable, `repo_or_app_root` phải là thư mục **app**, vì frontend nằm trong
`resources\plugins\...` chứ không phải cạnh file `.exe`.

---

## 8. Edge case Windows đã xử lý trong code

| # | Vấn đề | Xử lý trong `dsh_bridge.rs` |
| --- | --- | --- |
| E1 | Cửa sổ console nhấp nháy | `CREATE_NO_WINDOW` (`windowsHide: true` của bridge), `#[cfg(windows)]` |
| E2 | Đường dẫn có dấu cách / Unicode | Không tự quote: `Command::arg` truyền argv qua `CreateProcess` với quoting của std. PowerShell chỉ cần cho bước tái lập bằng tay (§13) và ở đó **mỗi đối số một cặp nháy kép** |
| E3 | stdin phải được **đóng** sau khi ghi brief | `stdin(Stdio::piped())` + tài liệu hàm: bridge chờ EOF (`resolvePrompt`, `cli-options.mjs:66–77`); quên đóng ⇒ treo im lặng |
| E4 | Brief > 1 MiB | Giới hạn bridge (`cli-options.mjs:72`, `:80`) — phía Rust chỉ kiểm NUL/nội dung rỗng; khi vượt 1 MiB phải dùng `--file` |
| E5 | UTF-8 | Brief ghi bằng byte UTF-8; stdout bridge là UTF-8 (`JSON.stringify`) — **không** decode theo codepage ANSI. `chcp 65001` chỉ cần cho tái lập bằng tay. `Command::arg` với `Path` Unicode không bị mất dấu |
| E6 | Tham số bắt đầu bằng `-` hoặc có ký tự điều khiển | `check_flag_value` từ chối rỗng / control / bắt đầu `-` / có whitespace; `check_model` bắt buộc `provider/model` và charset theo `isValidModelId`; `check_effort` chỉ nhận 9 level của `shared/reasoning.ts:1`; `check_session` chỉ nhận `[A-Za-z0-9._:-]` |
| E7 | `option quá dài`/`--flag=value` | Không truyền dạng `=`; mọi flag đi kèm đối số riêng, đúng bảng `cli-options.mjs:4–10` |
| E8 | Bridge bị kill cứng ⇒ runtime con mồ côi | Rust **phải** gán cả bridge và runtime vào Job Object `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE` (J1/J2, hợp đồng §1.6). Trên Windows, `TerminateProcess` vào bridge **không** đảm bảo con chết theo |
| E9 | `--timeout` | **Không** truyền (giống adapter); bridge mặc định 60 phút (`dsh-chat.mjs:130`). Timeout 45 s startup / 12 s shutdown là của bridge — Rust core nên chọn timeout nhỏ hơn hoặc bằng để tự kiểm soát (`BRIDGE_STARTUP_MS`, `BRIDGE_SHUTDOWN_MS`, `BRIDGE_DEFAULT_RUN_MS`) |
| E10 | Brief bắt đầu bằng `/` | Bị hiểu là lệnh nội bộ nếu thiếu `DSH_CHAT_FLEET=1` (`plugin.mjs:80`) — luôn đặt cờ này |

---

## 9. Bảo mật

- **Không** đọc, ghi hay in credential: module không mở `~/.dsh`, không đọc `token`, không chạm profile
  người dùng; overlay `terminal.patch.yml` do bridge tạo trong `mkdtempSync` và tự xoá (`dsh-chat.mjs:81–84`).
- **Không** đưa giá trị vào thông báo lỗi: `check_flag_value`/`check_model`/`check_session` chỉ nêu tên
  trường và quy tắc; lỗi parse JSONL/JSON chỉ kèm **số byte**; test
  `validation_errors_never_echo_the_rejected_value`, `parse_models_rejects_junk_without_echoing_it` khóa lại.
- `redact_secrets` che đúng hai dạng mà bridge tự che trước khi in stderr (`dsh-chat.mjs:164`):
  `sk-` + ≥10 ký tự và `eyJ` + ≥15 ký tự → `[redacted]`. **Phải** gọi hàm này cho **mọi** stream trước khi
  vào log/task event/hộp thoại, vì bridge chỉ che stderr ở nhánh exit ≠ 0; stdout và nhánh thành công không được che.
- Test và tài liệu này **không** chứa literal dạng credential: các chuỗi thử được ghép ký tự trong test.

---

## 10. RAM và startup: **[CHX] — chưa đo**

Không có số đo vì không chạy được lệnh (§1.2). Cần đo và ghi vào đây:

1. **Startup bridge**: `Measure-Command` quanh lệnh 2 (`--check`) và lệnh 4 với brief ngắn; tách
   "thời gian tới dòng `session` đầu tiên" khỏi "thời gian tới `final`".
2. **RAM**: lấy cả cây tiến trình (`DeepSeek Harness.exe` + con) — `WorkingSet64` và `PrivateMemorySize64`,
   lấy mẫu trong 60 s idle sau khi `final`, ghi **median** và **p95**, và cộng **toàn bộ** sidecar vào App RAM.
3. **CPU idle**: trung bình 60 s sau `final` (ngưỡng plan §7: ≤ 1 %).
4. **Kích thước**: bridge + assets JS nằm trong gói unpacked (ngưỡng plan §7: ≤ 80 MiB unpacked).

Ngưỡng quyết định giữ nguyên theo plan §7 / hợp đồng §3.3; vượt ngưỡng phải ghi số thật **và** lý do.

Ghi chú khởi động đã biết từ source: bridge chặn version trước khi spawn, nên một máy **chưa cài** DSH
cho ra lỗi cấu hình tức thời (stderr `DSH: ...`, exit ≠ 0, không có `final`) — Rust phải hiển thị đúng
nhóm lỗi này chứ không báo "agent failed".

---

## 11. Sản phẩm S1–S4

| Mã | Yêu cầu | Trạng thái |
| --- | --- | --- |
| S1 | Chạy lệnh **không gửi prompt**, thu JSONL thật | **Chưa đạt** — lệnh và kỳ vọng đã chốt (§13), chưa chạy được |
| S2 | Ghi lại frame IPC thật (`state`, `ready`, `bootstrap`, `event`, `final`) | **Chưa đạt** — frame suy từ `dsh-chat.mjs:114–153`; sai khác phải ghi thành finding, không sửa bảng |
| S3 | Dựng lại 4 nhóm event parser từ JSONL đã thu | **Một phần**: `parse_dsh_event_line` + test fixture nội bộ đã có, nhưng fixture là **suy từ source**, không phải JSONL thu thật |
| S4 | Vòng crash/cleanup chứng minh không sót tiến trình | **Chưa đạt** — phụ thuộc Job Object của `win_pty.rs` |

Tài liệu này **không** thay thế S1–S4; nó chốt phần hợp đồng và ghi rõ phần thiếu.

---

## 12. Việc còn lại và rủi ro

1. **[CHẶN]** Chạy `cargo test --locked --offline` trong `native-slint` **sau khi** leader thêm
   `mod dsh_bridge;` vào `main.rs` (file chưa được biên dịch lần nào). Nếu module không được tham chiếu,
   `cargo` sẽ không thấy nó — đây là lý do bản thân file có `#![allow(dead_code)]`.
2. Đo §10 và chạy §13 để đóng S1/S2/S4.
3. Rủi ro đã biết: (a) thứ tự argv nếu ai đó chèn `--install` trước `run`/`models` (đã có test khóa);
   (b) quên `DSH_CHAT_FLEET=1` khiến brief `/...` chạy như lệnh nội bộ; (c) quên đóng stdin ⇒ treo;
   (d) kill bridge mà không có Job Object ⇒ runtime mồ côi; (e) `models --json` in **một** object, code
   nào đọc theo kiểu JSONL sẽ hỏng.
4. Chưa chốt Q7 (nguồn model): hiện `--model` là nguồn ưu tiên khi người dùng chọn, dòng `{type:'model'}`
   vẫn `Unknown`; cần quyết định + test contract trước khi dùng cho số liệu token/cost theo model.

---

## 13. Lệnh tái lập (chạy ở máy có shell) và kết quả **dự kiến**

Chạy trong PowerShell, mỗi đối số một cặp nháy kép. **Chỉ lệnh 1–3 là read-only**; lệnh 4 cố tình sai để
kiểm chứng F1, và một lệnh `run` thật sẽ gửi prompt (tốn quota) nên chỉ chạy khi có chủ ý:

```powershell
$install = "$env:LOCALAPPDATA\Programs\DeepSeek Harness"
$entry   = "C:\TOOL\agent-fleet-upgrade\plugins\dsh-chat\bin\dsh-chat.mjs"
$exe     = "$install\DeepSeek Harness.exe"
$cli     = "$install\resources\app.asar\dsh\node_modules\@deepseek-ai\dsh-desktop-host\lib\cli.js"
$env:ELECTRON_RUN_AS_NODE = '1'

# 1) Version runtime native (`-V`) — dự kiến: stdout `0.2.2-rc.2`, exit 0
& $exe "--expose-internals" $cli "-V"

# 2) Self-check bridge — dự kiến: 3 dòng `DSH Chat 0.3.0`, `Runtime: 0.2.2-rc.2`, `Install: <dir>`, exit 0
& $exe $entry "--install" $install "--check"

# 3) Liệt kê model — dự kiến: MỘT dòng JSON {items:[...],warning:...}, exit 0
$env:DSH_CHAT_FLEET = '1'
& $exe $entry "models" "--install" $install "--json"

# 4) Bẫy F1 (kỳ vọng THẤT BẠI) — dự kiến: stderr `DSH: Unknown option: -V. See dsh --help.`, exit 1
& $exe $entry "--install" $install "-V"
```

Điều cần ghi lại khi chạy: stdout/stderr **nguyên văn** (đã che credential), exit code, thời gian, và với
lệnh 3: số item, danh sách `provider` khác nhau, có `reasoningLevels`/`reasoningDefault` hay không, có
`warning` hay không. Với lệnh 4, xác nhận thông báo lỗi đúng như F1 dự đoán.

Vòng headless (tốn quota, chỉ khi chủ ý): `dsh_bridge::build_headless_command` sinh đúng argv
`<entry> run --install <dir> --model <provider/model> --effort <level> --json --permission workspace-write --cwd <cwd> --session <id> -`,
với brief ghi vào stdin rồi đóng; kỳ vọng dòng `session` → `text` → `step_end` → `final`, exit 0.

---

## 14. Ánh xạ API đã viết

| Yêu cầu brief | Trong `native-slint/src/dsh_bridge.rs` |
| --- | --- |
| `DshInstallSpec` + `install_dir()` | `DshInstallSpec::{new, install_dir, runtime_cli_entry}` |
| `resolve_default_dsh_spec(&Path)` | `resolve_default_dsh_spec` (+ `resolve_spec_in` cho test) |
| `DshRunOptions` | `DshRunOptions` + `Default` (timeout = `BRIDGE_DEFAULT_RUN_MS`) |
| `build_version_command` | Có, nhưng đi **đường native `-V`** (F1) |
| `build_models_command` | Có, thứ tự `models` trước `--install` (F2) |
| `build_headless_command` | Có; `--model`/`--effort` trước `--json`; `--session` cho resume; brief qua `-` |
| `DshEvent` + `parse_dsh_event_line` | Có đủ 8 biến thể; thêm `event_session_id` |
| `parse_models_json` | Có; thêm `parse_models_response` trả `warning`, `DshModelInfo`, `DshModelList` |
| Test command/validate/fixture | 25 test, gồm khóa F1/F2, `null` vs `0` cho `cost_usd`, cwd Unicode, redaction, layout dev/portable |
| Phụ trợ | `is_verified_runtime`, `first_line`, `redact_secrets`, các hằng timeout/version/permission |
