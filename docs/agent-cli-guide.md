# Cách gọi các CLI agent (kinh nghiệm thực tế)

Ghi lại ngày 03/11/2026 trên máy phát triển (Windows 11). Đây là kinh nghiệm leader Claude rút ra khi
dò và gọi các CLI. Codex và các agent khác dùng tài liệu này khi cấu hình `fleet` hoặc tự gọi CLI.
Trước khi dùng, kiểm tra lại version: mỗi version CLI có thể đổi cờ và cách hiển thị.

## 1. Vị trí binary và version

| Agent | Binary | Version | Ghi chú |
|---|---|---|---|
| Codex | `%LOCALAPPDATA%\Programs\OpenAI\Codex\bin\codex.exe` | 0.166.0 | Không có `--full-auto` |
| Qoder | `%USERPROFILE%\.qoder\bin\qodercli\qodercli.exe` | 1.1.81 | `qoder.cmd` chỉ là wrapper. Gọi `.exe` trực tiếp |
| Antigravity | `%LOCALAPPDATA%\agy\bin\agy.exe` | 1.5.8 | Kiểm tra lại ngày 13/11/2026 |
| OpenCode | `%LOCALAPPDATA%\Programs\ai.opencode.desktop\resources\opencode-cli.exe` | 2.2.5 | **Không có trên PATH.** Gọi `opencode` theo tên sẽ thất bại |
| DeepSeek Harness (dsh) | `%LOCALAPPDATA%\Programs\DeepSeek Harness\DeepSeek Harness.exe` | 0.3.0 | Gọi qua bridge `plugins/dsh-chat/bin/dsh-chat.mjs` |

Cách resolve: đọc `agents.<id>.bin` trong config trước, sau đó `where.exe`, cuối cùng các đường dẫn ở bảng trên.
Git Bash không thấy được một số binary mà PowerShell thấy, vì vậy đừng dùng `command -v` để kết luận "không cài".

## 2. Cấu hình fleet (`<FLEET_DATA_DIR>/fleet.config.json`)

```json
{
  "agents": {
    "opencode": {
      "bin": "C:\\Users\\<user>\\AppData\\Local\\Programs\\ai.opencode.desktop\\resources\\opencode-cli.exe",
      "maxParallel": 2,
      "extraArgs": ["--model", "tokenharbor/deepseek-v4.1-flash-1017"]
    }
  }
}
```

- Adapter OpenCode dựng lệnh theo dạng `run --standalone --format json --auto <extraArgs> -- <brief>`
  (`server/adapters/opencode.ts:97`). Vì vậy model được truyền qua `extraArgs`.
  `server/adapters/metadata.ts` cũng đọc `--model` từ đó để ghi model vào thống kê.
- `extraArgs` áp dụng cho mọi task của agent đó. Muốn dùng model khác cho một task riêng: đổi config,
  khởi động lại server khi không còn task nào đang chạy, rồi mới giao task.
- Ví dụ JSON ở trên chỉ minh hoạ cách truyền model qua `extraArgs`.
  - Ngày 11/11/2026, config thật của máy này **không** đặt `extraArgs` cho OpenCode, nên task OpenCode chạy model mặc định trong `opencode.json` (`harbor-pool/deepseek-v4.1-flash:free`).
  - Khi đó `run.model` của Fleet để trống. Muốn Fleet ghi đúng model thì dùng `fleet run --model <provider/model>`, hoặc đặt `extraArgs` như trên.

## 3. OpenCode + DeepSeek V4.1 Flash 1017

- Model id chính xác: **`tokenharbor/deepseek-v4.1-flash-1017`** ("DeepSeek V4.1 Flash 1017 (Token Harbor plan)",
  context 1M, output 128K). Provider `tokenharbor` gọi thẳng tới `https://tokenharbor.ai/v1`, không đi qua pool.
- Các biến thể dễ nhầm:

  | Model id | Đặc điểm |
  |---|---|
  | `tokenharbor/deepseek-v4.1-flash:free` | Bản free |
  | `harbor-pool/deepseek-v4.1-flash:free` | Đi qua pool cục bộ 127.0.0.1:20130, xoay vòng 13 key |
  | `opencode/deepseek-v4.1-flash(-free)` | |
  | `opencode/deepseek-v4-pro` | |

- Liệt kê model: `opencode-cli models`. Lọc DeepSeek: `opencode-cli models | grep -i deepseek`.
- Smoke test đã chạy (thư mục trống, không có repo):
  ```bash
  opencode-cli run --standalone --format json -m tokenharbor/deepseek-v4.1-flash-1017 -- "Reply with exactly one word: OK" </dev/null
  ```
  - Kết quả: exit 0 sau **5 giây**, trả "OK".
  - Usage: `tokens.input` 7.731 (gần như toàn bộ là system prompt), `output` 3, `cost` 0.
  - Output JSONL gồm 3 dòng: `step_start`, `text`, `step_finish`. Usage nằm ở `step_finish`.
- Luôn dùng `--standalone`. Thiếu cờ này, lệnh sẽ bám vào background service của app desktop và có thể treo.
- Từ Fleet 2.7.30: sau khi launcher OpenCode thoát (thành công/lỗi), runner chờ dọn hậu duệ sinh trong lượt đó rồi mới báo xong/chạy check. Dashboard probes cũng dọn như vậy và dùng MCP overlay tạm như model discovery; không tìm/kill theo tên exe.
- Luôn đóng stdin (`</dev/null` hoặc `-NonInteractive`). Nếu không, CLI có thể chờ input.
- Model sau `-m` phải có dạng `provider/model`. Biến thể (variant) dùng `#`, ví dụ `provider/model#high`.
- Thinking cho 3 model Token Harbor (`tokenharbor/*`, `harbor-pool/*`), giống DSH:
  - Đã cấu hình `reasoning: true`. Mặc định gửi `thinking: {type: enabled}` + `reasoning_effort: high`.
  - Các variant: `#off` (`thinking: disabled`), `#low`, `#high`, `#max`.
  - Token Harbor chỉ tôn trọng bật/tắt, nên thực tế chỉ `#off` khác. Ví dụ: `-m harbor-pool/deepseek-v4.1-flash:free#off` cho task đơn giản.
  - Đo ngày 11/11: mặc định ra 7 token output, `#off` ra 1 token cho cùng câu hỏi.
  - OpenCode báo `tokens.reasoning: 0` vì không tách phần reasoning, nhưng token suy nghĩ vẫn nằm trong `output`.
  - Bản cũ: `opencode.json.bak-before-thinking`.

## 4. Qoder
- Adapter đã dựng sẵn lệnh `qodercli -p -o stream-json --permission-mode auto -w <cwd> <extraArgs> -- <brief>`
  (`server/adapters/qodercli.ts:102`), nên không cần thêm vào `extraArgs`. Không đổi sang `accept_edits`:
  ở chế độ đó Qoder từ chối Bash dưới `-p`, và lệnh check sẽ không chạy được.
- Lệnh đọc an toàn: `qodercli --version`, `qodercli status -o json`, `qodercli --list-models` (15 model, không kèm giá).
- Credit chỉ có trong stream-json (`credits`, `original_credits`, `total_credits`) hoặc qua PTY `/usage`.
- Hệ số giá theo model: chưa tìm thấy nguồn không tương tác nào. Xem spike ở T2.
- Từ Fleet 2.7.41, parser metadata phân biệt nhãn định tuyến `'auto'` của Qoder với model cụ thể (`reportedConcreteModel`, ví dụ `Qwen3.8-Flash`). Nhãn `'auto'` không đè lên hoặc che lấp model thực tế được báo cáo. Khi model thực tế khác với model đã chọn, Fleet hiển thị cảnh báo mismatch rõ ràng.
- Từ Fleet 2.7.45, xử lý startup race condition của `qodercli 1.1.86` khi truyền `--model Qwen4-Max-Preview` (key nội bộ `qmodel_latest` vs tên hiển thị `Qwen4-Max-Preview`): Fleet tự động chuẩn hoá `Qwen4-Max-Preview` thành `qmodel_latest` trong `server/adapters/qodercli.ts`, đồng thời theo dõi sự kiện `system.init` để phát hiện sớm fallback về `auto` và retry hoặc fail fast thay vì tiếp tục chạy âm thầm trên `auto`.

## 5. Antigravity (agy)
- Từ Fleet 2.7.31, check và quota sampler AGY không dùng PTY nữa. Bản 2.7.30 mới bỏ helper khi đóng terminal, chưa đủ theo phản hồi người dùng.
- `agy models`: in mỗi dòng theo dạng `id<TAB>Tên`, gồm 13 model.
- Với 1.5.8, dùng báo cáo local print: `agy -p /usage --output-format text --print-timeout 5s` và `agy -p /credits --output-format text --print-timeout 5s`. Không có subcommand `agy usage`, `agy credits` hay `agy status` trong help của bản này.
- Fleet chạy các lệnh trên hidden trong thư mục riêng, đóng stdin, deadline ngoài 20 giây/lệnh từ 2.7.32 (cold startup đo được 8–10 giây, nằm ngoài `--print-timeout`). Output `/usage` là TSV `group<TAB>window<TAB>percent<TAB>reset ISO`; `/credits` có `Remaining credits<TAB>0`. Gặp yêu cầu đăng nhập thì dừng ngay, không chờ OAuth và không tiếp tục model discovery. CLI cũ chưa kiểm chứng không tự fallback PTY.
- **Exit code 0 không có nghĩa là thành công.** Với `--mode accept-edits`, lệnh bị từ chối vẫn có thể trả 0.
  Phải đọc `errorCategory`. Lệnh check cần được allow qua `--settings {"permissions":{"allow":["command(<lệnh check>)"]}}`.
- Từ Fleet 2.7.36, run/retry/continue và terminal của task thêm `read_file(<repo chính>)` qua `--settings` riêng phiên. Quyền này bao phủ các file con, kể cả dependency đọc qua junction, và giữ nguyên `deny`/`ask` của người dùng. Không cấp quyền ghi repo chính hoặc tự cho phép terminal command. Cú pháp theo [tài liệu AGY](https://antigravity.google/docs/permissions?tab=cli); không cần hậu tố `/**`.
- Từ Fleet 2.7.77: `run_command` của AGY CLI không có tham số `Cwd`; shell chạy ở thư mục mặc định của phiên, và khi Fleet desktop chạy tài khoản agy2..agy5 thì thư mục này có thể là `C:\`. Fleet nhắc agent mở đầu mỗi lệnh bằng `Set-Location -LiteralPath '<worktree>'; ` và sinh rule `command(regex:...)` chấp nhận cả hai dạng. Cú pháp rule: `command(<tiền tố>)` khớp theo từng từ; `command(regex:<RE2>)` khớp nguyên dòng; chuỗi `a; b` **không** được tách để khớp từng đoạn.
- Từ Fleet 2.7.41, tuỳ chọn `--allow-read <dir>` (hỗ trợ truyền lặp lại nhiều lần trên run/retry/continue) tự động bổ sung các rule `read_file(<dir>)` vào `--settings` cấp cho phiên AGY. Danh sách đường dẫn được chuẩn hoá POSIX, khử trùng lặp và xác thực an toàn. AGY có thể đọc an toàn tài liệu tham khảo, thư mục chia sẻ, thư viện ngoài worktree/repo mà không được phép ghi.

## 6. Codex
- `codex login status`, `codex --version`, `codex doctor` là các lệnh đọc an toàn.
- Từ Fleet 2.7.33, Dashboard và fallback sampler đọc hạn mức qua `codex app-server`: handshake `initialize` → `initialized` → `account/rateLimits/read`, rồi đóng tiến trình. Không tạo thread, không login và không cần PTY; đo thật 1,4–2,1 giây. Chỉ giữ quota/credits, bỏ account ID và reset-credit IDs. [Giao thức chính thức](https://learn.chatgpt.com/docs/app-server).
- Model mặc định nằm trong `~/.codex/config.toml` (`model`, `model_reasoning_effort`).
- Fleet truyền `-c sandbox_workspace_write.network_access=true` để cài dependency. Từ 2.7.36, cache npm dùng `<FLEET_DATA_DIR>/briefs/npm-cache`, tạo trước khi chạy và cấp riêng bằng `--add-dir`; `npm_config_cache` được đặt cả trong môi trường CLI lẫn môi trường shell Codex. Không ghi cache npm hệ thống.
- **Git trong sandbox Windows vẫn hạn chế:** `git add`/`commit` trong linked worktree có thể bị chặn ở `index.lock` của repo chính. Từ 2.7.41, worker có thể ghi thông điệp commit dự kiến vào file UTF-8 `.fleet/commit-message.txt` trong worktree. Fleet tự động đọc khi kết thúc task, loại bỏ BOM (U+FEFF), tạo commit hoàn tất sạch sẽ và dọn dẹp file/thư mục `.fleet`. Fleet cũng tự động commit khi `fleet merge` nếu worker chưa kịp commit.
- Worktree cô lập cache và biến tạm qua thư mục `.fleet-tmp` (xem mục 8b).

### Thinking theo từng job (Fleet 2.7.33)

- Composer và retry có **Mức thinking**. API nhận `reasoningEffort`; CLI dùng `--thinking high` hoặc `--thinking default`. Retry/continue giữ mức trước khi không đổi model/agent; thay model thì đặt lại; `null` dùng mặc định CLI.
- Codex dùng mức từ cache của đúng model; AGY dùng `/effort` chỉ đọc; OpenCode dùng variants trong config/catalog. Từ 2.7.38, DSH resolve metadata của từng route (catalog summary không đủ) và giữ `defaultEffort`; Qoder bổ sung snapshot `/effort` 1.1.86 cho 13 tên model đã xác minh. Auto/Fast/Efficient hoặc model chưa xác minh giữ mặc định. Không ghi config của agent.
- Qoder `off` dùng `--thinking disabled`; từ 2.7.39 mức dương chỉ dùng `--reasoning-effort <level>` và bỏ mode/budget/effort cũ của lượt đó. **Không thêm `--thinking enabled`**: Qoder 1.1.86 xem đây là mode budget cố định, bắt buộc `--thinking-budget`, và từ chối trước khi chạy task nếu thiếu. Không tự quy đổi effort thành số token. `Ultracode` trong panel là workflow của phiên, không phải cờ effort. DSH dùng `--effort <level>`; hiện các route DeepSeek của máy quảng bá `off/low/high/max`, mặc định `high`, nhưng upstream có thể chỉ phân biệt bật/tắt.
- Kiểm chứng cờ CLI thật, không gửi prompt: `npx tsx scripts/qoder-thinking-smoke.mts`; thêm `--all-models` để đi qua mọi mức của các model được catalog hiện tại và Fleet cùng quảng bá.
- Không có một tập mức chung cho mọi model. Xem [bảng nguồn và giới hạn](superpowers/plans/2026-11-13-thinking-startup-memory.md).

## 7. harbor-key (pool key cho OpenCode)
- Chỉ dùng các cách đọc:
  - `GET http://127.0.0.1:20130/stats`, `/health`
  - `powershell -NoProfile -NonInteractive -ExecutionPolicy Bypass -File "%USERPROFILE%\.config\opencode\harbor-key.ps1" list`
- **Không chạy** `check` (gửi request thật lên upstream) hay `add/remove/date/exhaust/reset/set` (ghi file).

## 7b. DeepSeek Harness (dsh) + th-key (pool key Token Harbor)
- CLI: `%LOCALAPPDATA%\Programs\DeepSeek Harness\resources\runtime\cli\bin\dsh.cmd` (không có trên PATH).
  Một task rồi thoát: `dsh.cmd headless [--json] [--permission-mode workspace-write] "<task>"`.
- Profile `headless` mặc định dùng `tokenharbor/deepseek-v4.1-flash:free`; profile desktop có thêm route này để chọn.
  Key free gọi model `-1017` (cần gói) sẽ nhận 402 "No active plan". Pool trả lỗi này về cho client, không khoá key.
  Cấu hình nằm ở `~/.dsh/profiles/<profile>/cordis.patch.yml` (bản cũ: `*.bak-before-th-key`).
- Pool riêng của DSH: `127.0.0.1:20131`, các file nằm trong `~/.dsh/th-key/`:
  - `key-pool.json`: cùng thuộc tính với pool harbor
  - `key-pool-server.mjs`: bản port Node của `key-pool.ts`
  - `plugin/`: plugin `dsh-th-key`, tự bật pool khi dsh khởi động
- Lệnh `th-key` (shim `~/.local/bin/th-key.cmd`) có các lệnh giống `harbor-key`:
  `add/list/remove/check/date/exhaust/reset/set`, thêm `start/stop`.
  Key mới đặt tên `TH_API_KEY`, `TH_API_KEY_2`… Chỉ đọc: `th-key list`, `GET :20131/stats`, `/health`.
- Pool chưa có key thì dsh báo `503 key_pool_exhausted`.
- Bundle bật thêm (khai báo ở `~/.dsh/profiles/<profile>/package.json`, bản cũ: `*.bak-before-bundles`):
  - Cả hai profile:
    - `experimental-terminal-bundle`: tool `terminal_*`, giữ shell sống qua nhiều lần gọi
    - `experimental-session-search`: tool `session_*`, tìm lại các session cũ
    - `experimental-tool-worktree`: tool `create_worktree`
  - Chỉ desktop: `cot-translation-bundle`, `forge-bundle`, `plugin-market-bundle`.
  - Không bật `session-titles` và `auto-review` cho headless, vì chúng gọi thêm LLM và tốn quota pool.
- Lệnh chung `key` (`~/.local/bin/key.cmd`):
  - `key --help`: trợ giúp của tất cả các lệnh.
  - `key th|harbor|routeway <lệnh>`: gọi lệnh của pool đó.
  - `key list` / `key stats`: chạy cho cả hai pool.
  - Mỗi lệnh riêng cũng nhận `--help`, `-h`, `/?` hoặc `help`.
- Route `tokenharbor` khai báo output 128K (`maxTokens: 128000`, giống `limit.output` trong `opencode.json`),
  `input: [text, image]` và effort `off/low/high/max` (mặc định `high`).
  Effort gửi theo `thinkingFormat: deepseek`, tức `thinking: {type}` kèm `reasoning_effort`.
  Đo ngày 2026-11-10:
  - Token Harbor chỉ tôn trọng bật/tắt `thinking`.
  - `low` và `max` đều dùng hết 30K token output với cùng một câu khó, và giá trị sai (`bogus`) vẫn được chấp nhận.
- 429 dạng `rate_limit` hoặc "heavy load" chỉ làm key tạm nghỉ (theo `retry-after`, hoặc 3 phút).
  Chỉ 402 hoặc thông báo quota thật mới khoá key tới hết chu kỳ.
  Pool `harbor` của OpenCode (`key-pool.ts`) đã được sửa giống vậy từ 2026-11-10.
- Giới hạn mềm (cả `th` lẫn `harbor`):
  - Key chạm 100% vẫn được dùng, nhưng chỉ khi mọi key dưới 100% đều không dùng được.
  - Key chỉ bị khoá khi upstream báo hết (402 hoặc quota), hoặc khi chạy `exhaust` tay.
  - "429 hai lần" chỉ khoá key, không học giới hạn.
- Giới hạn tự học theo từng key, đánh dấu `*` ở cột Limit của `list`:
  - Upstream báo hết → giới hạn = số token output lúc đó.
  - Hết chu kỳ mà key vượt 100% vẫn chưa bị báo hết → nâng giới hạn lên bằng số đã dùng.
  - `forget NAME` xoá giới hạn đã học.
- Thống kê nằm ở `key-pool-history*.json`: mỗi chu kỳ một bản ghi, gồm output và request theo từng giờ (giờ máy).
  - Lệnh `th-key stats` / `harbor-key stats` tính giới hạn thật trung bình và tỷ lệ dùng theo 4 khung giờ.
  - Khi có từ 4 chu kỳ hết quota trở lên, lệnh ước lượng hệ số "tốn quota" của từng khung giờ (bình phương tối thiểu).
- Agent `dsh` trong Fleet (từ 2.7.29, DSH Chat 0.3.0, cập nhật 2.7.43):
  - Fleet có agent `dsh` (tên hiển thị "DeepSeek Harness"). Bin mặc định: `%LOCALAPPDATA%\Programs\DeepSeek Harness\DeepSeek Harness.exe`.
  - Không spawn `dsh.cmd`. Fleet dùng Node đi kèm để chạy `plugins/dsh-chat/bin/dsh-chat.mjs run --install "<dir chứa bin>" --json ... -`; brief đưa qua stdin. Bridge sau đó nạp runtime DSH gốc với `ELECTRON_RUN_AS_NODE=1`.
  - **Chế độ sandbox và quyền lệnh trong Fleet 2.7.43:**
    - **Mặc định an toàn (sandbox `workspace-write`):** Chạy headless mặc định với `--permission workspace-write --approval-policy never`. DSH chỉ có quyền đọc/ghi trong thư mục worktree và tự động từ chối mọi yêu cầu leo thang quyền, tránh treo tiến trình chờ prompt tương tác.
    - **Thứ tự tham số (`extraArgs` override):** Từ 2.7.43, các cờ mặc định được đặt đúng thứ tự trước `extraArgs`, bảo đảm cấu hình người dùng trong `extraArgs` có thể ghi đè cờ mặc định khi cần.
    - **Opt-in per-task `--command-policy auto` (`danger-full-access`):** Khi công việc cần DSH tự chạy kiểm thử (ví dụ Vitest/Vite cần named pipes hoặc IPC bị sandbox chặn) hoặc chạy `git commit` trực tiếp trong linked worktree, người dùng có thể opt-in tắt sandbox cho phiên đó:
      - Web UI: Checkbox "Tắt sandbox DSH (danger-full-access cho công việc này)" trong Composer (mặc định tắt) hoặc chọn "Tắt sandbox DSH (danger-full-access — chỉ phiên này)" trong dialog Retry.
      - CLI: Truyền `--command-policy auto`, Fleet sẽ chuyển `--permission danger-full-access` cho DSH.
    - **Phối hợp `.fleet/commit-message.txt` và unconfined `checkCmd`:** Khi chạy trong sandbox `workspace-write`, DSH không cần quyền git commit hay vượt sandbox; agent chỉ cần ghi commit message vào `.fleet/commit-message.txt`, Fleet sẽ tự động tạo git commit sau khi hoàn thành. Lệnh kiểm tra `checkCmd` do runner của Fleet chạy độc lập bên ngoài sandbox DSH (unconfined), bảo đảm bộ test chạy đầy đủ.
  - Đọc version miễn phí: `… cli.js -V` (ví dụ `0.2.2-rc.2`). Từ Fleet 2.7.36, bridge hỗ trợ `rc.1` và `rc.2`, gồm API chờ cây agent đổi từ `waitForChildren` sang `waitForTreeWork`. Dashboard chỉ probe version + mở app, không chạy lệnh tốn quota.
  - **Hỗ trợ model riêng cho từng run/retry/continue:** `fleet run --plan PLAN_ID --agent dsh --model tokenharbor/deepseek-v4.1-flash:free --title "Sửa lỗi" --brief-text "Nội dung"`. Dùng `#off/#high` khi route hỗ trợ effort đó. Không sửa model mặc định hoặc preferences của người dùng.
  - Danh sách model lấy từ `dsh models --json` qua frontend đi kèm; danh sách thiếu do provider lỗi không được dùng để từ chối những route còn lại. Khi provider không xác minh được catalog, runtime DSH kiểm tra model trước khi gửi prompt.
  - Usage (`step_end.usage`, mỗi `stepId` tính một lần) được cộng vào token của run; streaming usage, final usage và history khi resume không tính lại.
    - Model và session lấy từ sự kiện CLI. Không chỉ định model thì giữ model của session khi resume, hoặc dùng mặc định profile headless cho session mới (mặc định model `tokenharbor/deepseek-v4.1-flash:free` và reasoning `high`). Parser vẫn đọc được fixture JSONL headless cũ.
    - Từ Fleet 2.7.41: khi model bỏ trống hoặc rỗng, runner tự động gán model và reasoning mặc định từ headless profile hoặc catalog DSH. Trên bản cài đặt mới (clean install), danh sách model DSH được nạp catalog dự phòng thay vì để trống.
    - Phân loại lỗi quota: thông điệp 402, 429 hoặc cạn kiệt số dư được xếp chính xác vào `errorCategory: quota` (không phải `agent` hay `system`), kèm theo thời điểm phục hồi nếu có (`quotaResetText`, `quotaResetAt`).
    - Trước khi sửa (2.7.12), usage bị đánh dấu `attributionOnly`, nên run `dsh` không có tổng token.
  - Terminal trong Fleet mở DSH Chat ở worktree tương ứng; tiếp quản task khôi phục session và model của run. App GUI vẫn mở qua `/desktop`. Không cần PATH toàn máy cho tích hợp Fleet.
  - Test thường dùng fixture; kiểm tra native tùy chọn `npx tsx plugins/dsh-chat/test/fleet-smoke.mts` tạo home riêng với adapter cục bộ, không gọi upstream hoặc dùng quota.

## 8. Quy tắc chung khi gọi CLI
Từ 2.7.15: hạn giờ mặc định của một lượt Fleet là **60 phút** (`idleMin` 10,
`networkMin` 5); cấu hình tường minh được giữ. Hạn giờ thực tế được chèn vào
prompt khi giao việc và khi chạy tiếp. `fleet wait --timeout` chỉ đổi thời
gian chờ của leader. Sau khi review, dùng `fleet review` để ghi điểm/lỗi;
xem quy trình và benchmark import trong `docs/leader-guide.md`.

1. Gọi lệnh đọc trước (`--version`, `--help`, list). Chỉ giao việc thật khi các lệnh này chạy bình thường.
2. Chạy smoke trong một thư mục trống với prompt ngắn nhất, để đo thời gian và token trước khi giao task lớn.
3. Đặt timeout cho mọi lệnh. Chạy với `shell:false`. Không gọi trực tiếp `.cmd` hay `.ps1`.
4. Không in key ra màn hình. Khi đọc config có `apiKey`, mask trước khi hiển thị.
5. Ghi version CLI vào fixture và NOTES. Khi CLI lên version, chạy lại smoke trước khi tin parser cũ.

## 8b. Môi trường sandbox `.fleet-tmp`, layout worktree và fallback commit (Fleet 2.7.41)

1. **Cô lập biến môi trường và cache (`.fleet-tmp`):**
   Mỗi git worktree được trang bị thư mục `.fleet-tmp/` (tự động đưa vào `.git/info/exclude` của git common dir để giữ sạch worktree).
   Trước khi chạy agent hoặc lệnh check, Fleet tự động thiết lập các biến môi trường sau trỏ vào bên trong worktree:
   - `TMP`, `TEMP`, `TMPDIR`: trỏ vào `.fleet-tmp/tmp`
   - `npm_config_cache`, `NPM_CONFIG_CACHE`: trỏ vào `.fleet-tmp/npm-cache`
   - `VITE_CACHE_DIR`: trỏ vào `.fleet-tmp/vite-cache`
   Nhờ đó, các công cụ build, bundler (Vite, Rollup) và npm không ghi đè cache lẫn nhau hoặc gây xung đột truy cập với repo chính và các task chạy song song.

2. **Cấu trúc liên kết dependency (`--deps link`):**
   Khi chạy với chế độ `--deps link` (mặc định), Fleet tạo thư mục `node_modules` thực bên trong worktree, trong đó từng package riêng lẻ là một Windows directory junction liên kết tới package tương ứng trong `node_modules` của repo chính.
   Toàn bộ thư mục cache tương đối (`.vite`, `.vite-temp`, `.vitest`, `.cache`) được bỏ qua khỏi junction. Nhờ vậy các công cụ dev/test có thể ghi cache cục bộ bên trong worktree mà không ảnh hưởng tới repo gốc. Khi xoá hoặc huỷ bỏ worktree, Fleet gỡ các junction này trước để bảo đảm không bao giờ xoá nhầm `node_modules` thật của repo chính.

3. **Fallback commit cho sandbox Windows (`.fleet/commit-message.txt`):**
   Trong môi trường sandbox Windows bị giới hạn quyền truy cập git (ví dụ lệnh `git commit` thất bại do xung đột khoá `index.lock` trong linked worktree), worker có thể ghi thông điệp commit mong muốn dưới dạng văn bản UTF-8 vào `.fleet/commit-message.txt`.
   Khi runner dọn dẹp và kết thúc lượt chạy, Fleet tự động đọc file này, loại bỏ ký tự BOM (U+FEFF) nếu có, tạo commit sạch sẽ trên nhánh của task và dọn dẹp file/thư mục `.fleet`.
