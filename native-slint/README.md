# Agent Fleet Rust + Slint UI, Core & CLI (`0.6.8`)

Bản đạt độ tương đồng 90%–100% bố cục Desktop 2.7.45 **`0.6.6`** (hộp thoại Cài đặt không cuộn, Agent CLI 5 thẻ đồng đều với DonutGauge 5h/tuần và biểu đồ phân đoạn SVG thật, ToolDetail 2 cột 65/35, Terminal thẻ phóng 5 agent SVG, Jobs nhóm theo đợt kèm dải màu và nhật ký 3 cột, Evaluate bảng 9 cột và biểu đồ tốc độ tok/s, Dashboard 5 ô chỉ số) nối tiếp bản `0.6.5`, tái cấu trúc mô-đun hoá `0.6.4` và đợt renew **P6 (`0.6.0`)**. Gói phát hành hiện tại gồm 3 binary thuần Rust trong một thư mục phân phối duy nhất (`dist/AgentFleetSlint-0.6.8`), được tổ chức thành Cargo Workspace 4 crate (`agent-fleet-core`, `fleet-cli`, `fleet-slint-ui`, `agent-fleet-slint`), Slint `export global` state (`ui/state/*.slint`) và Rust vertical slices (`src/pages/*.rs`):
- `AgentFleetSlint.exe`: Giao diện desktop Slint 1.18.1 (`renderer-software`, `accessibility`) với sidebar 8 trang (`dashboard`, `agents`, `terminal`, `jobs`, `eval`, `usage`, `connections`, `guide`) + hộp thoại `settings` modal (mặc định mở tại `dashboard`), tự khởi chạy nền `agent-fleet-core.exe` (`Mode A — ATTACHED` kèm Win32 `JobGuard` `KILL_ON_JOB_CLOSE`) hoặc kết nối core độc lập (`Mode B — DETACHED` qua `--detached`, `--server-url`, `--token-file` hoặc server đang sống) kèm hộp thoại xác nhận đóng (`close-confirm-open`) đúng bảng §1.4.
- `agent-fleet-core.exe`: Lõi backend độc lập (`ProfileLock`, `winsqlite3.dll`, JSONL journal, `db_maintenance` check/backup/repair, `migration` `--import-profile`/`--backup-profile`/`--verify-profile`/`--rollback-profile`, Git/worktree + `/api/repositories/validate`, `TaskService` chạy 5 agent thật + `fake`, `UsageRecorder` + `token_meter`, `QuotaSampler`, `ModelPrices` + `Eval` + `UsageReport`, `dashboard_status` parser đầy đủ + Qoder ConPTY picker, `Observability` RAM/CPU/GPU + `ConnectionRegistry` lưu bền `connection-history.json` qua `/api/connections/history`, HTTP/1.1 + WebSocket `/ws`, `/ws/pty` và `/ws/terminal`).
- `fleet.exe`: CLI thuần Rust thay thế đầy đủ `cli/fleet.ts` (`plan`, `run`, `wait`, `result`, `log`, `diff`, `retry`, `continue`, `stop`, `discard`, `merge`, `list`, `doctor`, `connection`, `connect`, `review`, `reviews`, `bench`, `db check|backup|repair`, `profile import|backup|verify|rollback`, `ui`, `server`, `server stop`, `--json`, client headers, instance pinning).

> **Phạm vi P6 (Gate G3):** Hoàn thiện cơ chế di trú/backup/verify/rollback giữa `%LOCALAPPDATA%\AgentFleetDesktop` và `%LOCALAPPDATA%\AgentFleetNative`, chính sách đóng UI Mode A/B, bộ đo kiểm Gate G3 (`scripts/renew-benchmark.mts`, `scripts/renew-soak.mts`, `scripts/renew-g3-check.mts`) và phát hành portable `dist/AgentFleetSlint-0.6.0` song song với bản legacy để chuyển mặc định có kiểm soát.

## Chạy

Mở trực tiếp `AgentFleetSlint.exe` (tự khởi chạy `agent-fleet-core.exe` ở Mode A nếu cùng thư mục), kết nối core đang chạy ở Mode B (`--detached`), chạy `agent-fleet-core.exe` độc lập, dùng CLI `fleet.exe`, hoặc chạy `--demo` ngoại tuyến. Server `agent-fleet-core.exe` hỗ trợ `--data-dir`, `--port` (cho phép `0`), `--fake-agent-script`, `--print-ready`, `--repair-db`, `--import-profile`, `--backup-profile`, `--verify-profile`, `--rollback-profile`, `--dry-run`, `--json`.

```powershell
.\dist\AgentFleetSlint-0.6.8\agent-fleet-core.exe --data-dir "C:\Fleet data" --port 0 --print-ready
.\dist\AgentFleetSlint-0.6.8\AgentFleetSlint.exe --data-dir "C:\Fleet data"
.\dist\AgentFleetSlint-0.6.8\AgentFleetSlint.exe --detached --server-url "http://127.0.0.1:4500" --token-file "C:\Fleet data\token"
.\dist\AgentFleetSlint-0.6.8\fleet.exe connection --json
.\dist\AgentFleetSlint-0.6.8\fleet.exe profile backup --data-dir "%LOCALAPPDATA%\AgentFleetDesktop" --json
.\dist\AgentFleetSlint-0.6.8\fleet.exe profile import "%LOCALAPPDATA%\AgentFleetDesktop" --to "%LOCALAPPDATA%\AgentFleetNative" --dry-run --json
.\dist\AgentFleetSlint-0.6.8\fleet.exe profile verify "%LOCALAPPDATA%\AgentFleetNative" --json
.\dist\AgentFleetSlint-0.6.8\fleet.exe profile rollback --manifest "%LOCALAPPDATA%\AgentFleetNative\migration-manifest.json" --json
.\dist\AgentFleetSlint-0.6.8\AgentFleetSlint.exe --demo
.\dist\AgentFleetSlint-0.6.8\AgentFleetSlint.exe --demo --page dashboard --width 1440 --height 900
.\dist\AgentFleetSlint-0.6.8\AgentFleetSlint.exe --demo --page terminal --dark --width 375 --height 812
.\dist\AgentFleetSlint-0.6.8\AgentFleetSlint.exe --local-pty-smoke | Out-String
```

Các cờ CLI của `AgentFleetSlint.exe`: `--demo`, `--data-dir <dir>`, `--detached`, `--server-url <url>`, `--token-file <path>`, `--smoke`, `--fixture-terminal-smoke`, `--local-pty-smoke`, `--page dashboard|agents|terminal|jobs|eval|usage|connections|guide|settings`, `--detail-tab logs|diff|review`, `--dark` / `--light`, `--style plain|warm`, `--lang vi|en`, `--width <px>`, `--height <px>`, `--open-agent <id>`, `--terminal`, `--capture <path|->`.

`--demo` hiển thị dữ liệu minh họa ngoại tuyến (`demo://localhost`), không gọi agent thật hay đọc cấu hình server người dùng. `--local-pty-smoke` tự kiểm tra `win_pty::OwnedPty` + `JobGuard` trên ConPTY cục bộ với tiến trình Node giả lập (0 cuộc gọi LLM), xác minh UTF-8 (`Tiếng Việt`), ANSI, `resize` và diệt sạch cây tiến trình cha+con.

## Build và test từ source

Cần Rust stable và MSVC x64 + Windows SDK. Toolchain portable nằm trong `.tmp/rust-portable/toolchain`; `Cargo.lock` được giữ trong repo.

```powershell
$env:CARGO_INCREMENTAL = "0"
$env:CARGO_TARGET_DIR = "C:\TOOL\agent-fleet-upgrade\.tmp\rust-target"
powershell -ExecutionPolicy Bypass -File scripts/slint-preview.ps1 -Action build
powershell -ExecutionPolicy Bypass -File scripts/slint-preview.ps1 -Action test
powershell -ExecutionPolicy Bypass -File scripts/slint-preview.ps1 -Demo
powershell -ExecutionPolicy Bypass -File scripts/package-slint.ps1
```

Lưu ý Windows Low-IL: nếu thư mục repo kế thừa ACL `Mandatory Label\Low Mandatory Level`, chạy trực tiếp `cargo test` vào `native-slint/target` sẽ fail các test ConPTY/process spawn `node.exe` với lỗi `0xC0000142`. Khi trỏ `CARGO_TARGET_DIR` sang `.tmp\rust-target` hoặc chạy bản đóng gói `dist\AgentFleetSlint-0.6.0` (Medium IL), toàn bộ 354 test Rust đều pass (`agent_fleet_core` lib + bin + `agent-fleet-slint` + `fleet`).

## Phạm vi hoàn thiện P2–P6 (`0.6.0`)

- **Shell Calm Workspace 8 trang responsive + Settings Modal (`ui/app.slint`, `ui/tokens.slint`, `ui/widgets.slint`):**
  - Sidebar trái cố định (`Dashboard`, `Agent CLI`, `Terminal`, `Jobs`, `Evaluate`, `Resources & Usage`, `Connected Tools`, `Leader Guide`), khối `Hardware` (`CPU`/`RAM`/`GPU`) + huy hiệu chế độ `ATTACHED`/`DETACHED`/`DEMO`, modal Settings tập trung và drawer khi `< 960px` (`375px` / `768px` / `1440px`).
- **Chính sách đóng UI Mode A/B (`src/backend.rs`, `src/main.rs`):**
  - Mode A (`attached`) gắn Win32 `JobGuard` cho core tự khởi chạy, hỏi xác nhận khi còn job active hoặc terminal rồi gọi `POST /api/shutdown` + dọn cây tiến trình. Mode B (`detached`) giữ core độc lập tiếp tục chạy khi UI đóng, hiển thị rõ `instanceId` và giới hạn `reconnectGraceMs` (5 phút) đối với phiên terminal dashboard.
- **Di trú Profile, Backup, Verify & Rollback (`src/core/migration.rs`, `src/bin/fleet.rs`, `src/bin/agent_fleet_core.rs`):**
  - Di trú qua thư mục staging sau khi kiểm tra lock/PID sống (`core.lock`, `server.pid`, `server.json`), backup WAL-safe (`wal_checkpoint` + `VACUUM INTO`), bảo toàn schema 7 bảng `user_version == 2`, chuyển run/task đang dở sang `interrupted`, loại bỏ token/lockfile khỏi profile mới, giữ nguyên profile nguồn và hỗ trợ rollback có manifest.
- **Dashboard, Agent CLI, Eval & Prices, Usage & Resources, Connected Tools (`connection-history.json`) & Leader Guide:**
  - Theo dõi 5 agent CLI, Model Catalog pin/hide, bảng xếp hạng model + giá + benchmark, đo RAM App/Agent + CPU/GPU, lịch sử Leader kết nối bền vững lưu theo `(instanceId, toolId, cwd)` với `projectName`, `pid`, `requestCount` (`/api/connections/history`).
- **Luồng Jobs & Terminal ConPTY đa tab:**
  - Nhóm Jobs theo đợt, tạo Plan/Job, nhật ký WS, Diff, Review, Retry/Continue/Stop/Takeover/Mark Done/Merge/Discard; ConPTY scrollback 4.000 dòng, 200 KiB replay, màu ANSI 16/256/RGB, kéo chọn vùng, tìm kiếm, `SGR 1006`.

## Kiểm chứng & Gate G3

```powershell
.\dist\AgentFleetSlint-0.6.8\AgentFleetSlint.exe --data-dir "C:\Fleet data" --smoke
.\dist\AgentFleetSlint-0.6.8\AgentFleetSlint.exe --demo --page dashboard --width 1440 --height 900 --capture ".tmp\dashboard.png"
.\dist\AgentFleetSlint-0.6.8\AgentFleetSlint.exe --local-pty-smoke | Out-String
npx tsx scripts/slint-smoke.mts dist/AgentFleetSlint-0.6.8/AgentFleetSlint.exe
npx tsx scripts/renew-g3-check.mts --dist-dir dist/AgentFleetSlint-0.6.8 --write-doc docs/renew/p6-g3-check.json
npx tsx scripts/renew-soak.mts --duration-min 10 --core-exe dist/AgentFleetSlint-0.6.8/agent-fleet-core.exe --cli-exe dist/AgentFleetSlint-0.6.8/fleet.exe --write-doc docs/renew/p6-soak-report.json
npx tsx scripts/renew-benchmark.mts --launches 5 --idle-sec 30 --slint-exe dist/AgentFleetSlint-0.6.8/AgentFleetSlint.exe --core-exe dist/AgentFleetSlint-0.6.8/agent-fleet-core.exe --write-doc docs/renew/p6-benchmark.json
```

## Cutover có kiểm soát

- Gói portable `AgentFleetSlint-0.6.0` đã đạt 6/6 chỉ tiêu §7 và kiểm chứng clean-room/migration/UIA/soak. Giữ thư mục legacy `desktop/`, `server/`, `web/` làm phương án quay lại cho đến khi chốt lệnh cutover và dọn cây legacy.
