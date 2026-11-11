# Cách gọi các CLI agent (kinh nghiệm thực tế)

Ghi lại ngày 03/11/2026 trên máy phát triển (Windows 11). Đây là kinh nghiệm leader Claude rút ra khi
dò và gọi các CLI. Codex và các agent khác dùng tài liệu này khi cấu hình `fleet` hoặc tự gọi CLI.
Trước khi dùng, kiểm tra lại version: mỗi version CLI có thể đổi cờ và cách hiển thị.

## 1. Vị trí binary và version

| Agent | Binary | Version | Ghi chú |
|---|---|---|---|
| Codex | `%LOCALAPPDATA%\Programs\OpenAI\Codex\bin\codex.exe` | 0.166.0 | Không có `--full-auto` |
| Qoder | `%USERPROFILE%\.qoder\bin\qodercli\qodercli.exe` | 1.1.81 | `qoder.cmd` chỉ là wrapper. Gọi `.exe` trực tiếp |
| Antigravity | `%LOCALAPPDATA%\agy\bin\agy.exe` | 1.4.12 | |
| OpenCode | `%LOCALAPPDATA%\Programs\ai.opencode.desktop\resources\opencode-cli.exe` | 2.2.5 | **Không có trên PATH.** Gọi `opencode` theo tên sẽ thất bại |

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

## 5. Antigravity (agy)
- `agy models`: in mỗi dòng theo dạng `id<TAB>Tên`, gồm 13 model.
- Hạn mức và credit chỉ có qua PTY: `/usage` và `/credits`. Lần đầu chạy cần `/help`, rồi Esc, mới gõ lệnh tiếp.
- **Exit code 0 không có nghĩa là thành công.** Với `--mode accept-edits`, lệnh bị từ chối vẫn có thể trả 0.
  Phải đọc `errorCategory`. Lệnh check cần được allow qua `--settings {"permissions":{"allow":["command(<lệnh check>)"]}}`.

## 6. Codex
- `codex login status`, `codex --version`, `codex doctor` là các lệnh đọc an toàn.
- Hạn mức 5h và tuần chỉ có qua PTY `/status`. Nếu gặp "data not available yet", gửi lại `/status` tối đa 2 lần.
- Model mặc định nằm trong `~/.codex/config.toml` (`model`, `model_reasoning_effort`).
- Muốn bật mạng trong sandbox: `-c sandbox_workspace_write.network_access=true`. Adapter hiện chưa truyền cờ này.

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
- Agent `dsh` trong Fleet (từ 2.7.12):
  - Fleet có agent `dsh` (tên hiển thị "DeepSeek Harness"). Bin mặc định: `%LOCALAPPDATA%\Programs\DeepSeek Harness\DeepSeek Harness.exe`.
  - Không spawn `dsh.cmd`. Fleet chạy thẳng exe như Node: `"<bin>" --expose-internals "<dir>\resources\app.asar\dsh\node_modules\@deepseek-ai\dsh-desktop-host\lib\cli.js" …` với env `ELECTRON_RUN_AS_NODE=1`; headless thêm `--profile headless --json --permission-mode workspace-write --approval-policy never`, brief đưa qua stdin (`-`).
  - Đọc version miễn phí: `… cli.js -V` (ví dụ `0.2.2-rc.1`). Dashboard chỉ probe version + mở app, không chạy lệnh tốn quota.
  - **Không hỗ trợ `--model`**: model chọn trong profile `~/.dsh/profiles/headless`; `fleet run --agent dsh --model X` trả `bad_request`.
  - Usage (`status.step_end.usage`) được cộng vào token của run.
    - Model ghi theo mục `agent-default-model` trong `cordis.patch.yml` của profile headless, ví dụ `tokenharbor/deepseek-v4.1-flash:free`. Đọc không được thì ghi `dsh-profile`.
    - Trước khi sửa (2.7.12), usage bị đánh dấu `attributionOnly`, nên run `dsh` không có tổng token.
  - Không chạy headless thật khi test (tốn quota) — chỉ dùng fixture `server/adapters/__fixtures__/dsh/basic.jsonl`.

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
