# P1 — Spike DSH Bridge: Rust gọi DeepSeek Harness qua `dsh-chat.mjs`

Ngày lập: 14/11/2026; cập nhật số đo & kiểm chứng: 15/11/2026. Phạm vi ban đầu: `native-slint/src/dsh_bridge.rs` và tài liệu này; vòng Gate G1 mở rộng kiểm chứng qua `scripts/renew-p1-spike.mts`, `test/fixtures/renew/dsh-real-smoke.jsonl`, `docs/renew/p1-spike-metrics.json`, `win_pty.rs`, `term_session.rs` và `AgentFleetSlint-0.1.2`.
Đối chiếu với [hợp đồng kiến trúc P0-B](p0-architecture-contract.md) §3 (DSH bridge S1–S4) và
[plan renew](../superpowers/plans/2026-11-14-agent-fleet-renew-rust-slint.md) §4/§7.

Nhãn dùng xuyên tài liệu: **[NGUỒN]** đọc trực tiếp từ source (kèm số dòng);
**[ĐO THẬT]** kết quả đo trực tiếp qua `scripts/renew-p1-spike.mts` (lưu ở [docs/renew/p1-spike-metrics.json](p1-spike-metrics.json)), `win_pty.rs` và `AgentFleetSlint-0.1.2` (0 cuộc gọi LLM upstream, 0 quota).

Trạng thái: **đã biên dịch, kiểm thử Rust (`56/56` Medium IL) và hoàn tất đo S1–S4.** Cả bốn sản phẩm S1–S4 đều **Đạt**; các sai khác phát hiện từ stream/IPC thật và lưu ý Windows Low-IL đã được ghi rõ ở §1.2, §4 và §10–§12.

---

## 1. Trạng thái thực thi

### 1.1 Việc đã làm được

| Việc | Kết quả | Bằng chứng |
| --- | --- | --- |
| Đọc source để chốt argv/env/JSONL | Xong | `plugins/dsh-chat/bin/dsh-chat.mjs`, `bin/dsh.mjs`, `src/cli-options.mjs`, `src/core.mjs`, `src/plugin.mjs`, `server/adapters/dsh.ts`, `server/dsh-chat.ts`, `server/model-list.ts`, `server/adapters/metadata.ts`, `server/reasoning.ts`, `shared/reasoning.ts`, `test/server/dsh.test.ts` |
| Bridge helper bằng Rust (`std` + `serde_json`) | **31/31 test PASS** | `native-slint/src/dsh_bridge.rs` (gồm parity 2.7.43 `commandPolicy`/`externalTempDir`/`quota` và test `dsh-real-smoke.jsonl`) |
| Phát hiện 2 lỗi argv trong brief (mục 3) | Xong, đã khóa bằng test | §3 F1, F2 |
| Chạy `cargo test` toàn crate `0.1.2` | **56/56 PASS (Medium IL)** | `$env:CARGO_TARGET_DIR=".tmp\rust-target"` -> 2.81s (`win_pty` 9/9, `dsh_bridge` 31/31, `protocol` 3/3, `backend` 3/3, `terminal` 5/5, `term_session` 5/5); `dist/AgentFleetSlint-0.1.2` pass `--local-pty-smoke` & `slint-smoke.mts` |
| Chạy S1–S4 & đo RAM/CPU 60s thật | **Xong (0 upstream calls)** | `scripts/renew-p1-spike.mts --idle-sec 60` → [p1-spike-metrics.json](p1-spike-metrics.json), [dsh-real-smoke.jsonl](../../test/fixtures/renew/dsh-real-smoke.jsonl), Fleet plan `p-8u5lin` (`t-y40ylr`/`r-807xx4`, `t-yairm5`/`r-8o304b`, `t-ge4n7s`/`r-litosm`) |

### 1.2 Kết quả môi trường đã giải quyết & hai lưu ý Windows thật

1. **Quirk Windows GUI-subsystem ở `DeepSeek Harness.exe`**: `DeepSeek Harness.exe` biên dịch dạng Electron GUI subsystem. Nếu gọi thẳng `& $exe ...` trong PowerShell mà **không pipe stdout/stderr**, PowerShell trả về ngay với stdout rỗng và `$LASTEXITCODE` rỗng. Khi gọi qua pipe (`Stdio::piped()` trong Rust `Command`, `execFile`/`spawn` trong Node, hoặc `| Out-String` trong PowerShell), tiến trình đợi kết thúc và trả đủ stdout/stderr/exit code.
2. **Low Mandatory Level (`NW`) kế thừa trên `native-slint/target`**: trên máy kiểm chứng, thư mục repo mang ACL `Mandatory Label\Low Mandatory Level:(I)(OI)(CI)(NW)`, nên EXE chạy trực tiếp từ `native-slint/target/{debug,release}` bị hạ xuống Low IL → `scripts/slint-preview.ps1 -Action test` đạt **52 passed, 4 failed** (chỉ 4 test ConPTY spawn `node.exe` trong `win_pty::tests` fail `0xC0000142` `STATUS_DLL_INIT_FAILED`), tương tự khi chạy thẳng `native-slint/target/release/agent-fleet-slint.exe --local-pty-smoke` (`exit 3221225794`). Khi biên dịch/chạy ở Medium IL (`.tmp\rust-target` cho `cargo test` hoặc bản đóng gói `dist\AgentFleetSlint-0.1.2`), tất cả **56/56 test** và `--local-pty-smoke` đều pass 100%.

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
| `{type:'usage', usage}` | `core.mjs:144` | `Unknown(Value)` — **đã sửa theo S2/S3** (streaming partial, không cộng trùng `step_end`) |
| `{type:'interaction_required', kind}` | `core.mjs:445`, `:452` | `Error { category:'agent', text:'DSH requires an interactive <kind>…' }` — **nguyên văn** `server/adapters/dsh.ts:141` |
| `{type:'final', finishReason≠'completed', error, errorCode}` | `dsh-chat.mjs:146` | `Error { category, text }` |
| `{type:'final', reason:{kind:'error', error:{code,message}}}` | `dsh-chat.mjs:146` | `Error { category, text }` |
| `{type:'final', …, text}` | `dsh-chat.mjs:146` | `Message(String)` |
| `{type:'final', sessionId, finishReason:'error', error:'Runtime ended before returning a complete result.'}` | `dsh-chat.mjs:160–163` (tự sinh) | `Error { category:'agent', … }` |
| `{type:'model', model, effort}` | `dsh-chat.mjs:121–125` | `Model { model, effort }` (`dsh_bridge.rs` parse string `"provider/model"`; xem Q7) |
| `{type:'text_delta'}` | `core.mjs:142` | `Unknown(Value)` (partial của `text`, không được cộng hai lần) |
| dòng khác / type lạ | runtime in nguyên văn | `Unknown(Value)` |
| dòng trắng | — | `Ok(None)` |
| không phải JSON / không phải object | log rác, dòng bị cắt, text crash | `Err` — **chỉ kèm số byte, không kèm nội dung** |

Ba sai khác thật phát hiện từ S2/S3 (`test/fixtures/renew/dsh-real-smoke.jsonl` và `ipcCapture` trong [p1-spike-metrics.json](p1-spike-metrics.json)):

1. **Tránh cộng đúp token giữa `{type:'usage'}` và `{type:'step_end'}`**: trong stream thật của `DeepSeek Harness 0.2.2-rc.2` + `mock-provider.mjs` (`dsh-real-smoke.jsonl`), runtime phát **cả hai** dòng `{"type":"usage","usage":{"inputTokens":64,"outputTokens":12}}` (dòng 5) lẫn `{"type":"step_end","stepId":"step-p1-smoke-1",...,"usage":{"inputTokens":64,"outputTokens":12}}` (dòng 7). Theo `server/adapters/dsh.ts` và `docs/agent-cli-guide.md`, streaming `usage` phải giữ ở `Unknown` và chỉ cộng `step_end` / `status(phase=step_end)`. `dsh_bridge.rs` đã bỏ nhánh `Some("usage")`, và test `parses_real_dsh_smoke_jsonl_without_double_counting_usage` khóa tổng về `64` input / `12` output thay vì `128` / `24`.
2. **Thứ tự IPC thật trong chế độ `run`**: `child -> bridge` phát `{type:'state', status:'idle', sessionId, selection}` tại `964.6 ms` **trước** `{type:'ready'}` (`964.7 ms`), kéo theo hai dòng JSONL `session` và `model` xuất ra `stdout` ngay trước khi bridge gửi `bootstrap` (`964.7 ms`); sau đó mới tới `state` (`working`), `event` (`text_delta`, `usage`, `text`, `step_end`) và `final` (`1036.2 ms`). Không chỉnh bảng P0-B, ghi nhận đây là hành vi thật của runtime.
3. **Kiểu trường `final.model`**: ở event `model` và `step_end`, `model` là chuỗi `"provider/model"` (`"local-test/fast"`); còn trong frame/event `final`, `model` là object `{"provider":"local-test","model":"fast"}`.

Quy tắc trạng thái mà **caller** phải tự làm (hàm parse là thuần):

1. `final.text` lặp lại `text` cuối → phải dedupe theo `lastText` (`server/adapters/dsh.ts:74`, `:156`).
2. `sessionId` còn xuất hiện trên dòng không phải `session` (kể cả `final`) → dùng `event_session_id`.
3. `usage` là **delta theo bước**, phải cộng dồn; DSH **không** đánh `attributionOnly`
   (`server/adapters/dsh.ts:119–121`).
4. `errorCategory` (`server/adapters/dsh.ts:55–60`): `errorCode === 'SERVER'`, `\b503\b`/`\b429\b`, hoặc
   `network|socket hang up|ECONNRESET|ETIMEDOUT|fetch failed` ⇒ `system`; `quota`/`rate limit`/`insufficient balance` (thêm từ 2.7.41) ⇒ `quota`; còn lại `agent`.
5. **`null` khác `0`**: `cost_usd: Option<f64>` giữ `None` (không báo) khác `Some(0.0)` (báo đúng 0).
   Ba trường token là `u64` theo yêu cầu thiết kế nên `null`/thiếu key ⇒ `0`; nếu core cần giữ `null`
   cho token thì phải đổi kiểu ở đây trước khi dùng. DSH chuẩn hoá `inputExcludesCache = true`
   (`server/adapters/dsh.ts:119`) — tức `inputTokens + cacheReadTokens`; bản Rust giữ **giá trị thô**
   (`input_tokens`, `cached_tokens`) và để tầng map sang `FleetEvent` áp quy tắc cộng đó.
6. Q7 (nguồn sự thật cho model): `dsh_bridge.rs` đã giải mã `DshEvent::Model { model, effort }` cho dòng `{type:'model'}` (khi chuỗi không rỗng), khớp đường ống `withMetadata` của Node; việc nối xuống UI/DB theo dõi tiếp ở P2.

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
  carrier đủ để chạy `dsh-chat.mjs` **[ĐO THẬT]** — đã kiểm chứng qua S1–S4 trên bản cài `0.2.2-rc.2` và
  `DSH Chat 0.3.0`, giúp gói Fleet không phải kẹp thêm `node.exe` (~89 MiB).
- RAM/kích thước: bridge + runtime là tiến trình JS/Electron, phải **cộng đủ** vào App RAM và kích thước
  unpacked (Gate G3) nếu giữ chạy nền; nếu spawn theo lượt (`dsh-chat run`), RAM idle giữa các lượt bằng `0 MiB` (§10).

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

## 10. RAM, CPU, startup và kích thước: **[ĐO THẬT]**

Đo bằng `npx tsx scripts/renew-p1-spike.mts --idle-sec 60` (`gitHead: 76b9abf`, `Windows_NT 10.0.26300`, `13th Gen Intel Core i7-13700HX`, 24 logical CPUs, 16 GiB RAM, toàn bộ dữ liệu tạm nằm ở `.tmp/renew-p1-spike-*`, không đụng `%LOCALAPPDATA%` của người dùng, 0 cuộc gọi LLM upstream; chi tiết trong [docs/renew/p1-spike-metrics.json](p1-spike-metrics.json)):

1. **Startup & thời gian phản hồi**:
   - Native `-V`: **164,6 ms**, exit `0` (`0.2.2-rc.2`).
   - Bridge `--check` (3 lần): lần đầu **219,9 ms**, các lần `[219.9, 219.6, 212.8] ms`, **median 219,6 ms** (mean `217,4 ms`).
   - `models --json` (`DSH_CHAT_FLEET=1`): **2173,5 ms**, `6` model / `3` provider.
   - Bẫy F1 (`--install <dir> -V`): **70,4 ms**, exit `1`, stderr `DSH: Unknown option: -V. See dsh --help.`.
   - Lượt `run` cục bộ với `mock-provider.mjs` (prompt `"P1_SPIKE_LOCAL"`): thời gian tới dòng `session` đầu tiên **`1211,9 ms`**, tới `model` `1212,1 ms`, tới `text_delta` đầu `1293,3 ms`, tới `step_end` `1293,3 ms`, tới **`final` `1296,3 ms`**, tiến trình thoát sau `1387,8 ms` (lịch sử `headless.json` không bị sửa).
   - `AgentFleetSlint-0.1.2 --local-pty-smoke`: **154,5 ms**, exit `0`.
2. **RAM cây tiến trình sidecar DSH** (2 tiến trình `DeepSeek Harness.exe` bridge + runtime con, 24 mẫu trong **60 s idle** sau `final`):
   - `PrivateMemorySize64`: min `159,88 MiB` (`167.641.088` B), **median `184,01 MiB`** (`192.948.224` B), **p95 `207,85 MiB`** (`217.944.064` B), max `207,85 MiB`. Ghi nhận thực tế: khoảng 31 s sau khi xong turn, runtime tự GC/giảm private bytes từ `207,85 MiB` xuống `~160 MiB`. Trong lúc lượt đang chạy (`activePrivateBytes`), peak đo được là `185,63 MiB` (`194.650.112` B).
   - `WorkingSet64`: min `187,35 MiB` (`196.452.352` B), **median `211,19 MiB`** (`221.446.144` B), **p95 `234,54 MiB`** (`245.936.128` B), max `234,55 MiB`.
   - **Đối chiếu ngưỡng plan §7 (`≤ 200 MiB` App RAM)**: nếu giữ sidecar DSH **chạy nền liên tục sau turn**, riêng p95 Private Bytes đã chạm `207,85 MiB` (chưa tính Slint UI `~10,4 MiB` đo ở P0-B). Vì DSH bridge trong thiết kế `run` **spawn theo lượt và tự thoát khi `final`** (`0 MiB` khi idle, vẫn đạt `~1,21 s` tới `session`), khuyến nghị giữ mô hình spawn theo lượt cho headless để App RAM idle thực tế luôn nằm dưới ngưỡng `≤ 200 MiB`; nếu sau này dựng sidecar thường trực phải dùng Worker/VM trim hoặc tái sử dụng có kiểm soát idle timeout.
3. **CPU idle 60 s sau `final`** (23 mẫu delta trên 24 CPU logic):
   - **Mean `0,03 %`**, median `0 %`, p95 `0,236 %`, max `0,315 %` (**đạt ngưỡng plan §7 ≤ 1 %**).
   - Thoát lịch sự qua IPC `SHUTDOWN`: exit `0`, không sót tiến trình.
4. **Kích thước unpacked**:
   - `plugins/dsh-chat` runtime (bỏ `test/`): **112.568 bytes** (**0,107 MiB**, 15 file); cả `test/`: 161.461 bytes (22 file).
   - `dist/AgentFleetSlint-0.1.2`: **19.431.353 bytes** (**18,53 MiB**; `AgentFleetSlint.exe` `16.528.896` B / `15,76 MiB`; bản nén `AgentFleetSlint-0.1.2-win-x64.zip` `8.383.281` B / `7,99 MiB`).
   - **Tổng gói unpacked (`AgentFleetSlint-0.1.2` + `plugins/dsh-chat` runtime)**: **19.543.921 bytes** (**`18,64 MiB`** — **đạt ngưỡng plan §7 ≤ 80 MiB**, thấp hơn bản Electron legacy `152,45 MiB` hơn 8 lần). Bản cài `DeepSeek Harness` của người dùng (`1.129.296.480` B / `1.076,98 MiB`, 7.895 file) là ứng dụng cài ngoài.

Ghi chú khởi động: bridge chặn version trước khi spawn, nên một máy **chưa cài** DSH cho ra lỗi cấu hình tức thời (stderr `DSH: ...`, exit ≠ 0, không có `final`) — Rust phân loại đây là lỗi cấu hình runtime, không báo "agent failed".

---

## 11. Sản phẩm S1–S4

| Mã | Yêu cầu | Trạng thái |
| --- | --- | --- |
| S1 | Chạy lệnh **không gửi prompt** + smoke cục bộ, thu JSONL thật | **Đạt** — 4 probe S1 thật trên `0.2.2-rc.2` / `0.3.0` pass; mock run `0` upstream calls (`session` 1,21s / `final` 1,30s) |
| S2 | Ghi lại frame IPC thật (`state`, `ready`, `bootstrap`, `event`, `final`, `listing`) | **Đạt** — 10 frame `run` + 1 frame `listing` ghi ở [p1-spike-metrics.json](p1-spike-metrics.json); 3 sai khác ghi tại §4 |
| S3 | Dựng lại các nhóm event parser từ JSONL đã thu thật | **Đạt** — lưu `test/fixtures/renew/dsh-real-smoke.jsonl` (8 dòng); cả `server/adapters/dsh.ts` và `dsh_bridge::parses_real_dsh_smoke_jsonl_without_double_counting_usage` parse 1 `Session`, 1 `Message`, 1 `Usage` (`64/12`) |
| S4 | Vòng crash/cleanup chứng minh không sót tiến trình + ConPTY Rust | **Đạt** — DSH tree kill `431,7 ms` diệt sạch 2/2 PID; `win_pty.rs` (`OwnedPty` + `JobGuard`) pass 9/9 test Medium-IL gồm 30 phiên ConPTY (60 PIDs `< 32 MiB` tăng RAM) & detached descendant kill-on-close; `AgentFleetSlint-0.1.2 --local-pty-smoke` `EXIT=0` (`154,5 ms`) |

---

## 12. Việc còn lại và rủi ro

1. **Đã xong trong P1 (Gate G1)**:
   - Biên dịch & chạy test `native-slint` `0.1.2`: **56/56 PASS** ở Medium IL (`CARGO_TARGET_DIR=.tmp\rust-target`, `2.81s`), `dsh_bridge` **31/31**, `win_pty` **9/9**; `AgentFleetSlint-0.1.2` pass `--local-pty-smoke` và `scripts/slint-smoke.mts`.
   - Hoàn tất đo S1–S4 và §10 bằng `scripts/renew-p1-spike.mts --idle-sec 60` (`docs/renew/p1-spike-metrics.json`, `test/fixtures/renew/dsh-real-smoke.jsonl`).
2. **Rủi ro đã biết (đã khóa hoặc cần giữ ý ở P2+)**:
   - (a) thứ tự argv nếu chèn `--install` trước `run`/`models` (đã khóa bằng test F1/F2);
   - (b) quên `DSH_CHAT_FLEET=1` khiến brief `/...` chạy như lệnh nội bộ;
   - (c) quên đóng stdin ⇒ treo;
   - (d) kill bridge thiếu Job Object `KILL_ON_JOB_CLOSE` ⇒ runtime con mồ côi (đã giải quyết bằng `JobGuard`);
   - (e) `models --json` in **một** object, không phải JSONL;
   - (f) chạy binary/test ConPTY trực tiếp từ thư mục Low-IL (`native-slint/target`) sẽ gặp `0xC0000142` — luôn dùng `.tmp` hoặc `dist/` (Medium IL) khi test spawn `node.exe`.
   - (g) 2 cảnh báo `dead_code` nhỏ còn lại ở `term_session.rs` (`reset_replay`, `MouseWheelAction`) sẽ được dùng ở P2 khi nối tiếp UI.
3. **Còn mở cho P2**: nối `DshEvent::Model` / `effort` (Q7) từ `dsh_bridge` lên pipeline `FleetEvent` + bảng giá/token và triển khai runner Rust đầy đủ trên nền `OwnedPty`/`JobGuard`.

---

## 13. Lệnh tái lập và kết quả đã đo

Chạy trong PowerShell. Lưu ý §1.2: vì `DeepSeek Harness.exe` là ứng dụng Windows GUI-subsystem, khi gọi tay trong PowerShell **cần pipe (`| Out-String`)** để PowerShell chờ và đọc đủ output/exit code. **Chỉ lệnh 1–3 là read-only**; lệnh 4 cố tình sai để kiểm chứng F1, và `scripts/renew-p1-spike.mts` dùng `mock-provider.mjs` (0 upstream calls):

```powershell
$install = "$env:LOCALAPPDATA\Programs\DeepSeek Harness"
$entry   = "C:\TOOL\agent-fleet-upgrade\plugins\dsh-chat\bin\dsh-chat.mjs"
$exe     = "$install\DeepSeek Harness.exe"
$cli     = "$install\resources\app.asar\dsh\node_modules\@deepseek-ai\dsh-desktop-host\lib\cli.js"
$env:ELECTRON_RUN_AS_NODE = '1'

# 1) Version runtime native (`-V`) -> đã đo: `0.2.2-rc.2`, exit 0 (164,6 ms)
& $exe "--expose-internals" $cli "-V" | Out-String

# 2) Self-check bridge -> đã đo: `DSH Chat 0.3.0` / `Runtime: 0.2.2-rc.2` / `Install: ...`, exit 0 (median 219,6 ms)
& $exe $entry "--install" $install "--check" | Out-String

# 3) Liệt kê model -> đã đo: 1 dòng JSON (6 models, 3 providers, reasoningLevels=["off","low","high","max"], default="high", warning=""), exit 0 (2173,5 ms)
$env:DSH_CHAT_FLEET = '1'
& $exe $entry "models" "--install" $install "--json" | Out-String

# 4) Bẫy F1 (kỳ vọng THẤT BẠI) -> đã đo: stderr `DSH: Unknown option: -V. See dsh --help.`, exit 1 (70,4 ms)
& $exe $entry "--install" $install "-V" | Out-String

# 5) Bộ đo tự động S1-S4 + 60s idle RAM/CPU + Slint 0.1.2 ConPTY smoke (0 upstream calls)
npx tsx scripts/renew-p1-spike.mts --idle-sec 60

# 6) Bộ test Rust toàn crate ở Medium IL (56/56 PASS) và smoke đóng gói 0.1.2
$env:CARGO_TARGET_DIR = "C:\TOOL\agent-fleet-upgrade\.tmp\rust-target"
powershell -ExecutionPolicy Bypass -File scripts/slint-preview.ps1 -Action test
.\dist\AgentFleetSlint-0.1.2\AgentFleetSlint.exe --local-pty-smoke | Out-String
npx tsx scripts/slint-smoke.mts dist/AgentFleetSlint-0.1.2/AgentFleetSlint.exe
```

Số liệu chi tiết từng lần chạy được lưu đầy đủ ở [docs/renew/p1-spike-metrics.json](p1-spike-metrics.json) (đã kiểm tra không chứa credential `sk-`/`eyJ`).

---

## 14. Ánh xạ API đã viết

| Yêu cầu brief | Trong `native-slint/src/dsh_bridge.rs` |
| --- | --- |
| `DshInstallSpec` + `install_dir()` | `DshInstallSpec::{new, install_dir, runtime_cli_entry}` |
| `resolve_default_dsh_spec(&Path)` | `resolve_default_dsh_spec` (+ `resolve_spec_in` cho test) |
| `DshRunOptions` | `DshRunOptions` + `Default` (timeout = `BRIDGE_DEFAULT_RUN_MS`), gồm `command_policy` & `external_temp_dir` (2.7.43) |
| `build_version_command` | Có, nhưng đi **đường native `-V`** (F1) |
| `build_models_command` | Có, thứ tự `models` trước `--install` (F2) |
| `build_headless_command` | Có; `--model`/`--effort` trước `--json`; `--approval-policy never` / `--permission`; `--session`; `TMP`/`TEMP`/`TMPDIR`; brief qua `-` |
| `DshEvent` + `parse_dsh_event_line` | Có đủ 9 biến thể (gồm `Model`), bỏ streaming `usage` tránh cộng đúp; thêm `event_session_id` và phân loại lỗi `quota` |
| `parse_models_json` | Có; thêm `parse_models_response` trả `warning`, `DshModelInfo`, `DshModelList` |
| Test command/validate/fixture | 31 test (gồm khóa F1/F2, `null` vs `0` cho `cost_usd`, parity 2.7.43, fixture thật `dsh-real-smoke.jsonl`, cwd Unicode, redaction, layout dev/portable) |
| Phụ trợ | `is_verified_runtime`, `first_line`, `redact_secrets`, `resolve_external_temp_dir`, các hằng timeout/version/permission |
