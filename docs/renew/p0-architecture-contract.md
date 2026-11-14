# P0-B — Hợp đồng kiến trúc: ownership, protocol/session IDs và DSH bridge

Ngày lập: 14/11/2026. Phạm vi: **một file duy nhất** `docs/renew/p0-architecture-contract.md`.
Baseline đối chiếu: working tree **2.7.40** (`desktop/DesktopWindow.cs:53` khai báo marker `version = "2.7.40"`).

Trạng thái: **hợp đồng để chốt P0-B**, không phải tuyên bố Gate G1/G2/G3 đã đạt và không chứa số đo
hiệu năng. Mục 1.3–1.6, 2.3, 3.3 là ràng buộc cho kiến trúc đích, chưa có code tương ứng.

Ba nhãn dùng xuyên báo cáo:

- **[HT]** — hiện trạng, đọc trực tiếp từ source.
- **[ĐÍCH]** — đặc tả buộc phải giữ/đạt khi Rust core + Slint UI + `fleet` CLI thay bản Node/.NET.
- **[CHX]** — chưa xác minh bằng đọc source; phải đo hoặc chạy thí nghiệm ở P1, không được coi là đã có.

Nguồn đọc trực tiếp trong lượt này (không chạy test, không chạy agent, không đọc token):
`AGENTS.md`, `docs/renew/README.md`, `docs/renew/p0-parity-inventory.md`,
`docs/superpowers/plans/2026-11-14-agent-fleet-renew-rust-slint.md`, `desktop/DesktopWindow.cs`,
`desktop/FleetRuntime.cs`, `desktop/OwnedProcessJob.cs`, `desktop/DesktopPreferences.cs`,
`desktop/Program.cs`, `server/main.ts`, `server/api.ts`, `server/dashboard.ts`, `server/pty.ts`,
`server/service.ts`, `server/store.ts`, `server/paths.ts`, `server/ids.ts`, `server/process.ts`,
`server/dsh-chat.ts`, `server/adapters/dsh.ts`, `server/worktree.ts`, `shared/types.ts`,
`shared/dashboard.ts`, `cli/client.ts`, `plugins/dsh-chat/bin/dsh-chat.mjs`,
`plugins/dsh-chat/src/core.mjs`.

Quy ước: symbol/method, route HTTP, đường dẫn file và cờ CLI giữ nguyên tiếng Anh; diễn giải tiếng Việt.

---

## 1. Ranh giới Ownership & Chính sách Đóng UI (UI Close Policy)

### 1.1 Hiện trạng 2.7.40: một lần đóng UI làm gì

Chuỗi thực thi đọc được, theo đúng thứ tự:

1. `DesktopWindow` đăng ký `FormClosing += OnClosingAsync` (`desktop/DesktopWindow.cs:35`).
2. `OnClosingAsync` (`desktop/DesktopWindow.cs:197–227`): nếu `allowClose` thì thoát ngay; nếu không thì
   `e.Cancel = true`, đặt `closing = true` và **luôn chặn lần đóng đầu** để chạy quy trình bất đồng bộ.
   Cờ `closing` (`:202`) chống tái nhập khi người dùng bấm X lần hai.
3. `await startTask` (`:205`) — đóng UI giữa lúc khởi động vẫn chờ khởi động xong.
4. Nếu `runtime.IsAlive` (`:206`, định nghĩa `desktop/FleetRuntime.cs:21`): gọi
   `runtime.ActiveTaskCountAsync()` (`:210`).
   - `ActiveTaskCountAsync` (`desktop/FleetRuntime.cs:131–143`) gọi **hai** endpoint: `GET /api/tasks`
     rồi đếm task có `status` là `running`/`queued`/`taken_over` (`:135`), sau đó `GET /api/dashboard`
     và **cộng** `terminalSessions.length` (`:138–141`).
   - `count > 0` → `MessageBox` Yes/No với nội dung
     `Có {count} task hoặc phiên CLI đang mở. Đóng ứng dụng sẽ dừng các tiến trình này.` (`:211`);
     chọn No → `closing = false; return;` (UI sống tiếp).
   - Riêng khi **kiểm tra lỗi** (catch tại `:214–218`) hiện một hộp thoại cảnh báo khác
     (`Không kiểm tra được task đang chạy…`) và cũng cho phép hủy đóng.
5. `SaveWindow()` → `healthTimer.Stop()` → `sampler.DisposeAsync()` → `runtime.DisposeAsync()` →
   `view.Dispose()` → `allowClose = true; Close()` (`:220–224`).
6. `FleetRuntime.DisposeAsync` (`desktop/FleetRuntime.cs:152–166`): nếu server còn sống thì
   `POST /api/shutdown` (`:159`) và chờ tiến trình thoát tối đa **12 giây**; mọi lỗi/không thoát thì
   `server.Kill(entireProcessTree: true)` (`:160`); cuối cùng `job?.Dispose()` (`:162`) và `Client.Dispose()`.
7. Phía server: route `POST /api/shutdown` trả **202** rồi mới `setImmediate` gọi `shutdown()`
   (`server/api.ts:242–245`). `shutdown()` → `close()` (`server/main.ts:66–76`, `:55–64`) theo thứ tự:
   `ptyManager?.killAll()` (`:56`) → `service?.close()` (`:58`) → `app?.close()` (`:59`) →
   `store?.close()` (`:61`) → xoá `server.pid` (`:62`) → `process.exit(0)`.
   - `PtyManager.killAll()` (`server/pty.ts:159–163`) clear map rồi `session.kill()` từng PTY đang mở.
   - `TaskService.close()` (`server/service.ts:259–264`) `abort()` mọi attempt đang active và chờ
     `attempt.done`; runner giết cây tiến trình con bằng `killTree` (`server/runner.ts:73`).
   - `app.close()` chạy hook `onClose` đã đăng ký ở `server/dashboard.ts:690` →
     `terminals.closeAll()` → `pty.kill(id)` từng phiên (`server/dashboard.ts:421–428`, `:437–439`).
8. Lưới an toàn cuối: `OwnedProcessJob` được gán cho **tiến trình server** khi spawn
   (`desktop/FleetRuntime.cs:100` tạo, `:107` `job.Assign(server)`), với limit flag `0x2000`
   (`desktop/OwnedProcessJob.cs:14`) — tức `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE` của Win32, đặt qua
   `SetInformationJobObject(handle, 9, …)` (`:15`). Đóng handle job (`Dispose()` tại `:42`, gọi ở
   `desktop/FleetRuntime.cs:39` và `:162`) là kill mọi tiến trình còn trong job.

Kết luận [HT]: **một lần đóng UI = hỏi xác nhận (nếu còn việc) → `POST /api/shutdown` → core dọn PTY
task, attempt đang chạy, terminal dashboard và store → phần còn sót chết theo job close**. Không có
nhánh "đóng UI nhưng giữ agent chạy".

### 1.2 Ranh giới ownership hiện tại

| Vùng | Chủ sở hữu thật | Bằng chứng đã đọc |
| --- | --- | --- |
| Vòng đời tiến trình server | Desktop (`FleetRuntime`): spawn, gán job, chờ readiness, `POST /api/shutdown`, fallback `Kill(entireProcessTree)` | `desktop/FleetRuntime.cs:35–44`, `:70–129`, `:152–166` |
| Cổng và token | Desktop chọn cổng loopback ngẫu nhiên, ghi `port` vào `fleet.config.json`, sinh token mới mỗi lần chạy và ghi `<dataDir>\token` | `desktop/FleetRuntime.cs:79–89` |
| Một instance/thư mục dữ liệu | Mutex Windows `Local\AgentFleet-<hash(dataDir)>`; instance thứ hai chỉ bring-to-front cửa sổ cũ | `desktop/Program.cs:20–34` |
| Tiến trình agent | Server: `active` attempts + `AbortController` + `killTree` | `server/service.ts:266–293`, `:259–264`; `server/process.ts:94–115` |
| PTY theo task | `PtyManager` (một PTY/task, buffer replay) | `server/pty.ts:119–142` |
| Terminal dashboard | `DashboardTerminals` (in-memory records, TTL/grace) | `server/dashboard.ts:340–493` |
| Ghi SQLite | Chỉ tiến trình server (`new DatabaseSync`, WAL, `busy_timeout 5000`) | `server/store.ts:97–103` |
| Worktree/branch | Server, tuần tự hoá theo `git-common-dir` của repo gốc | `server/worktree.ts:28–32` |
| Runtime DSH | Bridge JS gọi runtime DSH **đã cài** | `server/dsh-chat.ts`, `server/adapters/dsh.ts`, `plugins/dsh-chat/**` |
| Preferences UI | Web (`localStorage`) + desktop (`desktop-settings.json`) | `desktop/DesktopPreferences.cs:16`, `:72–77` |

Ràng buộc kèm theo, dễ bỏ sót khi port:

- Đổi worktree/task **phải** đóng tài nguyên đang giữ worktree đó: `TaskService` nhận
  `onBeforeWorktreeChange: (taskId) => manager.kill(taskId)` (`server/main.ts:119`) và
  `service.addWorktreeGuard(taskId => dashboardTerminals.closeForTask(taskId))` (`server/api.ts:232`;
  `addWorktreeGuard` tại `server/service.ts:75`, `closeForTask` tại `server/dashboard.ts:431–434`).
- Readiness của server được xác nhận bằng **quyền sở hữu cổng**, không chỉ bằng HTTP 200:
  `NativeMethods.ListenerOwnedBy(port, server.Id)` (`desktop/FleetRuntime.cs:114`) trước khi gửi token.

### 1.3 [ĐÍCH] Single-writer rule theo `FLEET_DATA_DIR`

`dataDir()` đọc `process.env.FLEET_DATA_DIR` **mỗi lần gọi** (không cache) và tạo thư mục nếu thiếu
(`server/paths.ts:9–15`). Mọi artefact nằm dưới nó: `fleet.db`, `logs\<runId>.jsonl`,
`briefs\<runId>.md`, `worktrees\<repoName>\<taskId>`, `token`, `fleet.config.json`
(`server/paths.ts:24–43`).

Quy tắc bắt buộc cho kiến trúc đích:

- **W1 — Một writer cho SQLite.** Chỉ tiến trình "core" được mở `fleet.db` ở chế độ ghi. Slint UI và
  `fleet` CLI **không** mở SQLite; mọi thao tác qua HTTP/WS. Hiện trạng đã đúng hướng này
  (`new DatabaseSync` chỉ trong `Store`, `server/store.ts:101`), nhưng chưa có khoá liên tiến trình ở
  tầng dữ liệu — nó dựa vào mutex desktop (`desktop/Program.cs:20–21`) và việc CLI không tự mở DB.
- **W2 — Một writer cho JSONL.** `appendEvent` cấp `seq` từ cache trong bộ nhớ
  (`nextSeqByRun`, `server/store.ts:95`, `:655–664`) và seed bằng `lastSeqInFile`. Hai tiến trình cùng
  append vào một `runId` sẽ **cấp trùng `seq`**. Vì vậy: chỉ core được append; không có "UI ghi log".
- **W3 — Một chủ sở hữu worktree.** Thao tác Git đi qua `withWorktreeLock` khoá theo `git-common-dir`
  (`server/worktree.ts:28–32`) — đây là khoá **trong một tiến trình** (`withRepoLock`). Khi CLI Rust có
  thể chạy Git trực tiếp, phải thêm khoá liên tiến trình (file lock trong `FLEET_DATA_DIR`) hoặc giữ
  nguyên nguyên tắc "chỉ core chạy Git". Không được để native và bản cũ cùng thao tác một bộ worktree
  (đã ghi trong plan renew §8.6).
- **W4 — Token/port do core sở hữu.** Hiện desktop sinh token mỗi lần chạy và ghi đè `token`
  (`desktop/FleetRuntime.cs:84–86`), nên bất kỳ ai đọc token cũ sẽ nhận 401. [ĐÍCH]: core (không phải
  UI) sở hữu việc sinh/ghi token và cổng; UI đọc lại sau mỗi lần core khởi động.
- **W5 — Phát hiện instance thứ hai.** Giữ mô hình mutex hiện tại nhưng đặt khoá trong
  `FLEET_DATA_DIR` (mutex có tên + file lock) để core Rust và server Node cũ **không** cùng mở một
  profile; UI phải hiện "profile này đang do một core khác sở hữu" thay vì mở DB và hỏng dữ liệu.
- **W6 — CLI không tự sinh core thứ hai khi đã ghim.** `ensureServer()` từ chối khi
  `FLEET_SERVER_URL` được đặt và không healthy (`cli/client.ts:100–104`). Hợp đồng này phải giữ nguyên
  khi CLI chuyển sang Rust.
- **W7 — Sửa DB offline chỉ khi core đã tắt.** `node server/main.js --repair-db` từ chối nếu
  `server.pid` còn trỏ tới tiến trình `node` đang sống (`server/main.ts:29–35`). Bản Rust phải có
  kiểm tra tương đương trước `repair`.

### 1.4 [ĐÍCH] Hai chế độ đóng UI

Chế độ phải là **cấu hình đọc được**, không phải suy đoán từ trạng thái:

**Mode A — `attached` / owned core (mặc định, tương đương 2.7.40).**
UI spawn core khi cần, giữ job object của core, và đóng UI là kết thúc core.

- Điều kiện cảnh báo (giữ nguyên nguồn dữ liệu): có task `running` | `queued` | `taken_over`
  (`desktop/FleetRuntime.cs:135`) **hoặc** `terminalSessions` khác rỗng
  (`server/dashboard.ts:604–608`; kiểu `TerminalSessionInfo` tại `shared/dashboard.ts:67–78`).
- Nội dung cảnh báo phải nói rõ hệ quả: **dừng agent**, **mất phiên terminal**, và task dở sẽ được
  đánh dấu `interrupted` ở lần khởi động sau (mục 1.5).
- Nếu kiểm tra trạng thái lỗi → giữ nguyên hành vi thận trọng như `desktop/DesktopWindow.cs:214–218`
  (cảnh báo + cho phép hủy). **Không** được "im lặng đóng" khi không đọc được trạng thái.
- Đóng phải idempotent và có cờ chống tái nhập (`allowClose`, `closing` tại
  `desktop/DesktopWindow.cs:17–18`, `:199–202`).

**Mode B — `detached` / background core (chỉ khi được cấu hình rõ).**
Core chạy độc lập (ví dụ `fleet server`), UI chỉ là client ghim `FLEET_SERVER_URL` +
`FLEET_SERVER_INSTANCE` + `FLEET_TOKEN_FILE` (`cli/client.ts:17–32`, `:67`).

- Đóng UI **không** được gọi `/api/shutdown`, không `service.close()`, không tắt PTY.
- Cảnh báo phải khác Mode A: nêu `instanceId` của core sẽ tiếp tục chạy, số task đang
  `running`/`queued`/`taken_over`, và cảnh báo rằng phiên terminal dashboard chỉ sống thêm tối đa
  `reconnectGraceMs` nếu không có client nào gắn lại (xem 2.4 — đây là giới hạn **thật** của thiết kế
  hiện tại, không phải suy đoán).
- PTY takeover theo task (`/ws/pty?taskId=`) không có TTL/grace nên vẫn sống trong core; đây là loại
  phiên **an toàn** khi UI đóng, ngược lại với terminal dashboard.
- Nếu core biến mất trong lúc UI đang chạy, UI phải chuyển sang trạng thái "mất kết nối core" chứ
  không tự spawn core mới trên cùng `FLEET_DATA_DIR` (xem W5). Hành vi hiện tại chỉ hiện lỗi và dừng
  health timer (`desktop/DesktopWindow.cs:36`).

Bảng quyết định (dùng cho hộp thoại và cho test):

| Trạng thái | Mode A | Mode B |
| --- | --- | --- |
| Không task, không `terminalSessions` | Đóng ngay, không hỏi | Đóng ngay, hiện "core vẫn chạy" |
| Có task `running`/`queued`/`taken_over` | Hỏi: đóng = dừng agent | Hỏi: đóng = agent vẫn chạy trong core |
| Có `terminalSessions` | Hỏi: đóng = mất phiên | Hỏi: phiên hết hạn sau `reconnectGraceMs` |
| Task `review`/`done`/`merged`/`discarded` | Không hỏi (không có tiến trình) | Không hỏi; nêu worktree vẫn được giữ |
| Không đọc được trạng thái | Cảnh báo + cho hủy | Cảnh báo + cho hủy |

### 1.5 [ĐÍCH] Phục hồi sau crash

Hiện trạng: `TaskService.recover()` (`server/service.ts:247–257`), gọi **sau** khi server listen xong
(`server/main.ts:122–123`):

1. Duyệt `store.listRuns({ status: 'running' })`.
2. Bỏ qua run đang active trong tiến trình hiện tại (`this.active.has(run.id)`).
3. Chỉ kill khi PID còn sống **và** thuộc sở hữu agent: `isAlive(run.pid) && this.ownsPid(run)`
   (`:253`). `ownsPid` (`server/service.ts:525–530`) so tên image (`processImage`, `server/process.ts:74–81`)
   với `basename(bin)`; riêng `dsh` chấp nhận thêm `basename(process.execPath)`.
4. `finish(run, { status: 'interrupted' })` cho **mọi** run còn `running`, kể cả khi PID đã chết.
5. `schedule()` — chỉ chạy các run `queued`, **không** tự chạy lại prompt đã `interrupted`.

Hợp đồng bắt buộc cho Rust core:

- `recover()`-tương-đương phải chạy **trước** khi nhận run `queued` mới (và trước khi phục vụ ghi),
  để trạng thái `interrupted` không bị ghi đè bởi một lần chạy mới.
- Kill **chỉ** tiến trình chứng minh được ownership (image name + thời điểm sinh). Tuyệt đối không
  kill theo tên exe trên toàn máy — chính là quy ước đã có trong `cleanupProcessTree`
  (`server/process.ts:58–71`: chỉ hậu duệ sinh trong lượt đó).
- Không tự chạy lại prompt, không tự `retry`, không gửi lại brief. Người dùng quyết định.
- Task/run sau crash phải phân biệt được "chưa từng chạy" (`queued`) với "đã chạy và bị cắt"
  (`interrupted`), giữ `attempt` và `sessionId` cũ để retry kế thừa đúng.
- File `server.pid` hiện được ghi **sau** `recover()` (`server/main.ts:124`); bản Rust phải có dấu hiệu
  sở hữu profile tương đương để phát hiện "core chết không dọn" và không mở hai writer.

### 1.6 [ĐÍCH] Windows Job Object cho ConPTY và tiến trình agent ở P1

Hiện trạng: chỉ **tiến trình server** được gán job (`desktop/FleetRuntime.cs:107`); PTY và agent do
server tự dọn bằng `killTree`/`killAll`. Job chỉ đặt `KILL_ON_JOB_CLOSE` (`0x2000`,
`desktop/OwnedProcessJob.cs:14`) nên không cấp quyền breakaway.

Quy định P1:

- **J1** Core tạo một job với `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE` và gán **root ConPTY** cùng
  **tiến trình agent** ngay khi spawn, trước khi tiến trình kịp sinh con.
- **J2** Mode A: handle job thuộc core; core chết/đóng UI ⇒ handle đóng ⇒ toàn bộ cây chết, không sót
  helper. Đây là cơ chế thay cho việc "quét và kill theo tên".
- **J3** Mode B: handle job **không** được nằm ở UI. Nếu UI giữ handle, đóng UI sẽ giết agent của core.
- **J4** Không kill tiến trình ngoài quyền sở hữu: giữ kiểm tra kiểu `ownsPid` (`server/service.ts:525–530`)
  và kiểm tra thời điểm sinh kiểu `cleanupProcessTree` (`server/process.ts:60–71`).
- **J5** `AssignProcessToJobObject` thất bại ⇒ **không chạy tác vụ thật** và báo lỗi, đúng tinh thần plan
  renew Gate G1 ("Khi chưa gắn được ownership an toàn, không cho chạy tác vụ thật rồi chỉ ghi cảnh báo").
  Hiện `OwnedProcessJob.Assign` ném `Win32Exception` (`desktop/OwnedProcessJob.cs:18–21`).
- **J6** Nested job / breakaway / detached descendants phải có thí nghiệm Windows riêng trước khi mở
  agent thật (plan renew Gate G1). **[CHX]**: chưa có bằng chứng ConPTY + ConPTY DLL
  (`useConptyDll: true`, `server/pty.ts:54`) chấp nhận bị gán job mà không hỏng cấp phát console.

---

## 2. Hợp đồng Protocol, Instance Pinning & Session IDs

### 2.1 Auth & loopback safety

| Ràng buộc | Bằng chứng |
| --- | --- |
| Server chỉ listen `127.0.0.1` | `server/main.ts:122` (`app.listen({ port, host: '127.0.0.1' })`) |
| Cổng do desktop chọn ngẫu nhiên rồi ghi vào `fleet.config.json` | `desktop/FleetRuntime.cs:79–83`, `:87` |
| `GET /api/health` trả **trước** mọi kiểm tra Host/Origin/token; mọi `/api/**` khác đều bị kiểm | `server/api.ts:134` |
| Kiểm tra `Host`: chỉ `127.0.0.1:<port>` hoặc `localhost:<port>`, sai → **403** | `server/api.ts:135–138` |
| Kiểm tra `Origin`: nếu có thì phải `http://127.0.0.1:<port>` hoặc `http://localhost:<port>`, sai → **403** | `server/api.ts:139–142` |
| Đường dẫn được bảo vệ: `/api`, `/api/**`, `/ws`, `/ws/**` | `server/api.ts:127` |
| Credential hợp lệ: header `x-fleet-token`, cookie `fleet_token`, **hoặc** `?token=` chỉ cho `/ws*` | `server/api.ts:144–148` |
| So token bằng `timingSafeEqual`, sai → **401** `{ error:'unauthorized' }` | `server/api.ts:121–126`, `:148` |
| Mutation bằng **cookie** phải có `content-type: application/json`, nếu không → **415** | `server/api.ts:152–155` |
| `/auth?token=` set cookie `fleet_token=…; Path=/; HttpOnly; SameSite=Strict` rồi **302** về `/` | `server/api.ts:346–349` |
| Cookie được parse từ chuỗi `Cookie` | `server/api.ts:103–108` |
| Client nội bộ (desktop) gửi `x-fleet-token` qua `HttpClient.DefaultRequestHeaders` | `desktop/FleetRuntime.cs:88–89` |
| `instanceId` mới mỗi lần `buildServer` | `server/api.ts:115` (`randomUUID()`) |
| Vỏ SPA tĩnh (`web/dist`) được phục vụ **không** cần token; chỉ route `/api/**` và `/ws*` mới bảo vệ | `server/api.ts:417–426`, `:127` |
| `/auth` nằm ngoài hook 401 và tự kiểm token trong query rồi mới set cookie | `server/api.ts:346–349` |

Ánh xạ lỗi phải giữ nguyên khi port (`server/api.ts:159–172`): `FleetError` → `not_found` 404,
`bad_request` 400, `agent_unavailable`/`conflict`/`invalid_state` 409; lỗi AJV 400; lỗi CSDL → 503
`{ error:'db_corrupt' }` kèm gợi ý `node server/main.js --repair-db`; còn lại 500 `internal_error`.

[ĐÍCH] Bắt buộc khi Rust core thay backend:

- Không nới bất kỳ kiểm tra nào ở trên; test âm (`Host: evil.test` → 403, thiếu token → 401,
  cookie + `text/plain` → 415, `?token=` trên `/api/*` → 401) phải pass với **cả hai** backend.
- Token chỉ được rời khỏi core qua: header, cookie `HttpOnly`, hoặc `?token=` trên `/ws*`. Không đưa
  token vào log, telemetry, hay URL hiển thị (plan renew §4).
- Slint UI nên lấy cookie qua `/auth?token=` giống desktop (`desktop/DesktopWindow.cs:81` navigate tới
  `/auth?token=…`) thay vì nhét token vào từng request hiển thị được.
- Vỏ SPA tĩnh hiện phục vụ không token (`server/api.ts:417–426`) vì nó không chứa dữ liệu. UI native
  **không** được dựa vào đặc điểm đó để nới lỏng auth cho route dữ liệu; cũng không được tạo thêm
  giao thức UI riêng (plan renew §4: giữ hợp đồng API/WS để test CLI Node cũ với core Rust).

### 2.2 Instance pinning

- `instanceId` trả trong `GET /api/health` cùng `service:'agent-fleet'` (`server/api.ts:234`).
- CLI ghim server bằng `FLEET_SERVER_URL` — **chỉ** chấp nhận origin `http://127.0.0.1:<port>/`,
  không username/password/path/query/hash (`cli/client.ts:17–27`).
- Ghim instance bằng `FLEET_SERVER_INSTANCE` (`cli/client.ts:30–32`); `probeHealth` chỉ coi là "server
  của mình" khi `ok === true && service === 'agent-fleet'` (`:37–47`); `assertInstance` ném
  `instanceMismatchMessage` khi lệch (`:49–58`).
- `FLEET_TOKEN_FILE` hoặc `<dataDir>\token` (`cli/client.ts:67`).
- Không có pin thì fallback `http://127.0.0.1:${loadConfig().port}` (`cli/client.ts:70–72`).
- MSIX AppData mismatch: `detectTokenMismatch` chỉ **dùng đường dẫn**, không đọc nội dung token
  (`cli/client.ts:165–189`), phát hiện bản sao bị ảo hoá ở
  `%LOCALAPPDATA%\Packages\<pfn>\LocalCache\Local\<relative>\token`, và trả về `realTokenPath`,
  `uncTokenPath`, `powershell` để người dùng tự đặt `FLEET_TOKEN_FILE`. `TokenMismatchError`
  (`:191–200`) là 401 kèm chẩn đoán.
- `connectionInfo()` trả `{ url, instanceId, pinned, instancePinned, tokenSource }` (`cli/client.ts:74–86`)
  — đây là JSON mà `fleet connection` in ra; hợp đồng CLI phải giữ đúng bộ field này.

[ĐÍCH] `instanceId` phải: (a) đổi mỗi lần core khởi động, (b) ổn định trong vòng đời một core,
(c) không tái sử dụng giữa hai profile. Nhờ (a), UI/CLI phát hiện "đã nối nhầm core" mà không cần
so sánh PID. Khi chuỗi thay đổi (core restart), UI phải reset trạng thái phiên và hiện rõ
"instance đã đổi".

### 2.3 Session & Event ordering IDs

| Định danh | Định dạng / quy tắc | Bằng chứng |
| --- | --- | --- |
| `Plan.id` | `p-` + 6 ký tự base36 | `server/ids.ts:8–16`; `server/store.ts:260` |
| `Task.id` | `t-` + 6 base36; retry vòng để bảo đảm duy nhất | `server/store.ts:298`; `server/service.ts:112–115` |
| `Run.id` | `r-` + 6 base36 | `server/store.ts:366` |
| `Run.attempt` | `MAX(attempt)+1` theo `taskId` | `server/store.ts:359–363`; retry: `server/service.ts:153` |
| `StoredEvent` | `{ runId, seq, ts, event }` | `shared/types.ts:20` |
| `seq` | Tăng đơn điệu **theo `runId`**, không phải toàn cục | `server/store.ts:599–604`, `:655–664` |
| Dòng JSONL | `JSON.stringify(stored) + "\n"`, một event/dòng | `server/store.ts:602` |
| Catch-up | `GET /api/runs/:id/events?afterSeq=` lọc `seq > afterSeq` | `server/api.ts:294–299`; `server/store.ts:646–648` |
| `tail` | Đọc ngược theo block 64 KiB | `server/store.ts:634`, `:667–673` |
| Dòng bị cắt | **Bỏ qua**, không throw | `server/store.ts:641–643` |
| `FleetEvent` | union: `message | command | file_edit | tool | usage | model | session | error | raw | status | check` | `shared/types.ts:8–19` |
| `BusMsg` | `event` (chứa `stored`), `modelUsage`, `task`, `run`, `plan` | `shared/types.ts:32–37` |
| `RunStatus` | `queued | running | done | failed | timeout | interrupted | taken_over` | `shared/types.ts:4` |
| `TaskStatus` | `RunStatus | review | merged | discarded` | `shared/types.ts:5` |

Hệ quả bắt buộc cho Rust:

- **`seq` là per-run.** Không được dùng `seq` để so sánh giữa hai run; thứ tự run dùng `attempt`.
- **Dedupe theo `(runId, seq)`.** Một frame `BusMsg` loại `event` mang đúng object `StoredEvent`
  (`shared/types.ts:33`), nên UI có thể dedupe với event đọc bù từ REST.
- **WS không có replay/ack.** `/ws` chỉ fan-out message từ bus (`server/api.ts:350–356`); không có
  `seq` trên socket và không có cơ chế "gửi lại từ seq X". Vì vậy khi mất kết nối, client **phải**
  đọc bù bằng `afterSeq`/`tail`. Slint UI đang dùng `tail=250` (theo inventory §11.5) — con số này là
  hiện trạng preview, không phải hợp đồng; hợp đồng chỉ là "phải có đường đọc bù".
- **Frame lạ phải bị bỏ qua, không làm sập parser.** Union `BusMsg` có thể mở rộng; Rust dùng
  `serde` với nhánh unknown thay vì lỗi cứng.
- **`null` khác `0`.** Numeric trong `Run`/usage đều nullable (`shared/types.ts:23`); không được
  coalesce về 0 khi port (đã có quy tắc tương ứng trong `shared/model-data.ts` theo inventory §4.5).

### 2.4 Terminal session lifecycle (`/api/terminal-sessions`, `DashboardTerminals`)

Hằng số (đọc trực tiếp `server/dashboard.ts:41–43`):

| Hằng | Giá trị | Ý nghĩa |
| --- | --- | --- |
| `DEFAULT_MAX_SESSIONS` | `8` | Trần số phiên đồng thời |
| `DEFAULT_UNCLAIMED_TTL_MS` | `60_000` | Phiên chưa có client gắn sẽ bị đóng sau **60 s** |
| `DEFAULT_RECONNECT_GRACE_MS` | `5 * 60_000` | Phiên mất client được giữ thêm **5 phút** |
| `MAX_BUFFER` (PTY) | `200 * 1024` | Byte output replay cho client gắn lại (`server/pty.ts:29`) |

Vòng đời:

1. `POST /api/terminal-sessions` (`server/dashboard.ts:625–641`), body `{ agent, planId?, taskId? }`;
   key lạ bị từ chối **400** (`rejectUnknownKeys`, `:506–515`).
2. `DashboardTerminals.create` (`:363–394`): vượt `maxSessions` → **409** `conflict` (`:364–366`);
   agent không có binary → **409** `agent_unavailable` (`:369–372`); `resolve()` suy ra `cwd`/`title`
   từ store, không nhận từ client (`:441–463`) — task phải tồn tại, **không** ở `queued`/`running`
   (`:448–450`), worktree phải còn (`:451`), repo của plan phải còn (`:457`), nếu không có
   plan/task thì dùng `<dataDir>\terminal-workspaces\<agent>` (`:460–462`).
3. `sessionId` dạng `term-<24 hex>` (`terminalId()`, `:326–328`).
4. PTY mở 80×24 (`:384`) và **`ttlTimer` = `unclaimedTtlMs`** (`:391`) — không ai gắn trong 60 s ⇒ `close()`.
5. `WS /ws/terminal?sessionId=&cols=&rows=` (`:649–688`): `attach()` trả `null` (id lạ/hết hạn) ⇒
   gửi `{ t:'exit', code:1 }` rồi `close(1008, 'Phiên terminal không hợp lệ')` (`:654–658`) —
   **không bao giờ hồi sinh** phiên đã mất. Attach thành công ⇒ `claimed = true`, clear cả `ttlTimer`
   và `graceTimer` (`:397–406`).
6. Đóng socket (chuyển tab, reload, mất mạng) ⇒ `cleanup()` → `terminals.detach(record.id)`
   (`:677–686`) → chỉ đặt `graceTimer = reconnectGraceMs` (**:409–418**). PTY **không** bị giết:
   đây là cơ chế "chuyển tab không mất PTY".
7. `DELETE /api/terminal-sessions/:id` (`:643–647`) → `close()` = release + `pty.kill(id)` (`:421–428`)
   → **204**; id lạ → **404**.
8. `closeForTask(taskId)` (`:431–434`) khi worktree của task bị thay/xoá — qua
   `service.addWorktreeGuard` (`server/api.ts:232`).
9. `closeAll()` khi server đóng (`:690`, `:437–439`).
10. Replay: mọi listener mới nhận buffer hiện tại trước, đã trim còn `MAX_BUFFER`
    (`server/pty.ts:59–65`, `:74–80`).

Ba hành vi phải phân biệt rõ trong UI Slint:

| Hành vi | Hệ quả | Bằng chứng |
| --- | --- | --- |
| Chuyển tab / ẩn view / WS rớt rồi gắn lại trong `reconnectGraceMs` | PTY **sống**, buffer replay | `server/dashboard.ts:409–418`; `server/pty.ts:129–142` |
| `DELETE /api/terminal-sessions/:id` | PTY **chết ngay**, record bị xoá | `server/dashboard.ts:421–428` |
| Đổi `instanceId` / core restart | Record và PTY nằm trong `Map` bộ nhớ (`server/dashboard.ts:341`; `server/pty.ts:120`) ⇒ `attach` trả `null` ⇒ `{t:'exit',code:1}` + close 1008 | `server/dashboard.ts:654–658`; `server/api.ts:115` |

[ĐÍCH] Vì phiên terminal **không được persist**, UI phải hiển thị "phiên cũ đã mất" khi `instanceId`
đổi (so sánh với instance đã ghim) và không được tái sử dụng `sessionId` cũ. Đây cũng là giới hạn
phải nêu trong Mode B: đóng UI ở Mode B vẫn làm phiên dashboard hết hạn sau `reconnectGraceMs`.

### 2.5 Task takeover PTY (`/ws/pty?taskId=`) khác `/ws/terminal` ở đâu

| Khía cạnh | `/ws/pty?taskId=` | `/ws/terminal?sessionId=` |
| --- | --- | --- |
| Handler | `server/api.ts:360–414` | `server/dashboard.ts:649–688` |
| Chủ sở hữu | `PtyManager` — một PTY/task (`server/pty.ts:119–142`) | `DashboardTerminals` records + cùng `PtyManager` interface |
| Khoá phiên | `taskId` | `sessionId` (`term-…`) |
| Cổng trạng thái | Task phải ở `taken_over`/`review`/`done`/`failed`/`timeout`/`interrupted`, ngược lại `close(1008, "Task <id> is <status>")` (`:373–376`); thiếu `taskId`/manager → 1008 (`:366–369`) | Không có cổng trạng thái; chỉ phụ thuộc record còn sống |
| Lệnh chạy | Server tự resolve qua `createPtyResolver` (`server/api.ts:77–96`): adapter `interactive()` + `applyModelArg`/`applyReasoningArg` + `agyCommandArgs`; client **không** gửi argv | Server tự resolve từ `agent/planId/taskId` (`server/dashboard.ts:441–463`); client **không** gửi argv |
| Resume session | Có: lấy `run.sessionId` (`server/api.ts:89`) | Không: luôn `sessionId: null` (`server/dashboard.ts:373`) |
| Vòng đời | Không TTL/grace; chỉ chết khi process thoát (record tự xoá, `server/pty.ts:136–139`), khi worktree đổi (`server/main.ts:119`), hoặc `killAll()` khi core đóng | Có `unclaimedTtlMs`, `reconnectGraceMs`, `maxSessions`, `closeForTask`, `closeAll` |
| Gắn lại | `openTarget` trả lại session đang sống + replay buffer (`server/pty.ts:129–142`) | `attach` trả record; hết hạn thì `null` |
| `?token=` | Được phép (`server/api.ts:147` phủ `/ws*`) | Được phép (cùng điều kiện) |
| Frame | `{t:'in',d}`, `{t:'resize',cols,rows}`, `{t:'out',d}`, `{t:'exit',code}` (`server/api.ts:388–406`) | Cùng bộ frame (`server/dashboard.ts:662–675`) |

[ĐÍCH] Hai kênh này **không** được gộp: takeover gắn với một task và một session agent cụ thể; terminal
dashboard là phiên CLI tự do có TTL. Khi port, phải giữ cả hai hợp đồng frame và giữ nguyên việc
server là bên quyết định executable/argv/cwd.

---

## 3. Đặc tả DSH Bridge Contract cho P1

### 3.1 Cách khởi chạy hiện tại

Chuỗi phụ thuộc, đọc trực tiếp:

1. `dshChatLaunch(bin)` (`server/dsh-chat.ts:15–17`):
   `{ cmd: process.execPath, args: [dshChatEntry(), '--install', path.win32.dirname(bin)] }`.
   `dshChatEntry()` (`:6–12`) tìm `plugins/dsh-chat/bin/dsh-chat.mjs` ở hai vị trí tương đối, thiếu thì
   throw — nghĩa là **bridge luôn được chạy bằng Node do Fleet đóng gói**, không phải bằng shim `.cmd`.
2. `dshAdapter.headless` (`server/adapters/dsh.ts:178–193`) — thứ tự argv chính xác:
   `[<dsh-chat.mjs>, 'run', '--install', <dir>, ...extraArgs, '--json', '--permission',
   'workspace-write', '--cwd', <cwd>, ('--session', <sessionId>)?, '-']`;
   `env = { DSH_CHAT_FLEET: '1' }`; brief đi qua **stdin**.
   Adapter **không** truyền `--timeout`, **không** truyền `--effort`; model/effort vào qua `extraArgs`
   sau `applyModelArg`/`applyReasoningArg`.
3. `dshAdapter.interactive` (`:201–205`):
   `[<dsh-chat.mjs>, '--install', <dir>, '--cwd', <cwd>, ('--session', …)?, ('--model', …)?]` —
   dùng cho terminal takeover và dashboard session.
4. `detect` (`:174–176`) dùng `dshCliArgs(bin)` (`:46–52`) =
   `['--expose-internals', <dir>\resources\app.asar\dsh\node_modules\@deepseek-ai\dsh-desktop-host\lib\cli.js']`
   với env `ELECTRON_RUN_AS_NODE=1` (`:13`) — tức gọi runtime DSH như Node.
5. Trong bridge (`plugins/dsh-chat/bin/dsh-chat.mjs`):
   - `VERSION` đọc từ `../package.json` (`:11`).
   - `resolveLaunch({ install })` (`plugins/dsh-chat/src/core.mjs:18–30`) tìm theo thứ tự:
     `--install`, `DSH_CHAT_INSTALL`, `%USERPROFILE%\AppData\Local\Programs\DeepSeek Harness`,
     `%LOCALAPPDATA%\Programs\DeepSeek Harness`; yêu cầu tồn tại `DeepSeek Harness.exe`; trả
     `{ bin, modules, args: ['--expose-internals', <...>\dsh-desktop-host\lib\cli.js] }`.
   - Đọc version runtime: `spawnSync(launch.bin, [...launch.args, '-V'],
     { env: { ELECTRON_RUN_AS_NODE: '1' }, timeout: 20000 })` (`dsh-chat.mjs:67–69`); lỗi/khác 0 ⇒
     throw `Cannot read DSH runtime version…`.
   - **Chặn version**: chỉ `0.2.2-rc.1` và `0.2.2-rc.2` (`:72`), ngược lại throw
     `… is not verified with this frontend`.
   - Overlay: `mkdtempSync('dsh-chat-')` + ghi `terminal.patch.yml` mode `0o600`, xoá khi exit
     (`:81–84`). Nội dung (`core.mjs:33–63`) tắt `headless-startup`, `headless-runner`,
     `sdk-app-startup`, `sdk-jsonrpc-server`, `hmr`; đặt `sandbox-policy.inject: []` với
     `mode: process.env.DSH_PERMISSION_MODE ?? 'workspace-write'`, `workspaceRoot: process.cwd()`;
     giữ `credentials`/`authorization`/`deepseek-account`; chèn `fleet-terminal-ask-user`,
     `fleet-terminal-time-context`, `fleet-terminal-chat`.
   - Spawn runtime (`:86–89`):
     `[launch.bin, ...launch.args, '--profile', <profile>, ...('--patch', f)…, '--patch', <overlay>]`,
     `cwd` = `--cwd`, `env = { ...ELECTRON_RUN_AS_NODE:'1', DSH_CHAT_OPTIONS: JSON.stringify(runtimeOptions) }`,
     `stdio: ['pipe','pipe','pipe','ipc']` (riêng `--doctor` dùng `'inherit'`), `shell: false`.
   - `runtimeOptions` (`:85`) gồm: `profile`, `resume`, `continue`, `theme`, `doctor`, `model`,
     `effort`, `mode`, `permission`, `operation`, `noninteractive`, `fleet` (=
     `process.env.DSH_CHAT_FLEET === '1'`), `version`.
   - Timer: startup **45 s** (`:97`), job **`options.timeoutMs ?? 3600000`** (`:130`),
     shutdown **12 s** (`:95`).

### 3.2 Giao thức Node IPC và JSONL stdout

**Runtime → bridge** (xử lý trong `child.on('message')`, `dsh-chat.mjs:114–153`):

| `type` | Bridge làm gì | Dòng |
| --- | --- | --- |
| `state` | Lưu `lastState`; interactive: `ui.setState`. Non-interactive `run`: đổi `state.sessionId` ⇒ in `{type:'session'}`; đổi `state.selection` ⇒ in `{type:'model', model:'<provider>/<model>', effort?}` | `:115–127` |
| `ready` | `ready = true`; clear `startupTimer`; chạy: mở `jobTimer`; gửi `bootstrap { prompt, files }` | `:128–132` |
| `event` | Non-interactive: `printEvent(message.event)` → `--json` in nguyên văn một dòng JSON | `:133`, `:99–103` |
| `listing` | `listed = true`; clear `startupTimer`; in JSON hoặc bảng người đọc | `:134–143` |
| `final` | `finalSeen = true`; clear `jobTimer`; `--json` in `{ type:'final', ...result }` | `:144–151` |
| `fatal` | Interactive: notice; non-interactive: stderr `DSH: <message>` | `:152` |

**Bridge → runtime**: `shutdown` (`:93`), `bootstrap` (`:131`), `submit {text, delivery}` (`:107`),
`answer {text}` (`:109`), `stop` (`:109`), `action {action}` (`:110`), `select {…choice}` (`:111`),
`favorite {id}` (`:111`). Mọi lần gửi đều qua `send()` có kiểm `child.connected` (`:91`).

**JSONL stdout (`dsh-chat run --json`)** — một object JSON mỗi dòng:

| Dòng | Nguồn |
| --- | --- |
| `{type:'session', sessionId}` | `dsh-chat.mjs:118–120` |
| `{type:'model', model:'provider/model', effort?}` | `dsh-chat.mjs:121–125` |
| `{type:'text', text}` | event plugin `type:'text'` (`core.mjs:401`) |
| `{type:'step_end', stepId, model, usage}` | `core.mjs:403–406` |
| `{type:'tool_call', tool, callId, arguments}` | `core.mjs:410` |
| `{type:'tool_result', callId, text, isError}` | `core.mjs:411` |
| `{type:'usage', usage}` / `{type:'text_delta'}` / `{type:'thinking_delta'}` | `core.mjs:142–144` |
| `{type:'interaction_required', kind}` | `core.mjs:445` (approval), `core.mjs:452` (question) |
| `{type:'final', ...result}` | `dsh-chat.mjs:146` |
| `{type:'final', sessionId, finishReason:'error', error:'Runtime ended before returning a complete result.'}` | Tự sinh khi runtime thoát mà chưa có `final` (`:160–163`) |

Các event khác từ runtime đi qua `printEvent` nguyên văn khi `format === 'json'` (`:100`).

**Exit code**: `process.exitCode = code === 0 && (interactive || doctor || finalSeen || listed) ? 0 : code || 1`
(`:166`); `child.once('error')` ⇒ 1 (`:157`); catch ngoài cùng ⇒ stderr `DSH: <message>` + exit 1
(`:168–169`). stderr được che `sk-…`/`eyJ…` khi exit khác 0 (`:164`). Vì bridge **chặn version trước khi
spawn**, một runtime lạ cho ra: stderr `DSH: …`, exit ≠ 0, và **không có** dòng `final` — Rust phải hiện
đây là lỗi cấu hình runtime/agent, không phải lỗi model.

**Parser phía Fleet** (`server/adapters/dsh.ts:70–167`) — những gì Rust phải tái tạo:

| Input | Event |
| --- | --- |
| `record.sessionId` mới | `{kind:'session', id}` (dedupe bằng `seenSessions`) |
| `tool_call` với `tool ∈ {write, edit}` và `input.file_path`/`filePath` | `{kind:'file_edit', path}` |
| `tool_call` khác | `{kind:'tool', name, detail?}` với `detail` = `input.command` ?? `input.description` ?? path |
| `text` | `{kind:'message', text}`, nhớ `lastText` |
| `status` + `phase:'step_end'` + `usage` | usage delta, `usageId = step-<turn>-<step>`, `model` = model profile |
| `step_end` + `usage` + `stepId` | usage delta, dedupe theo `stepId`, `model = record.model ?? profile model` |
| `interaction_required` | `{kind:'error', category:'agent', text:'DSH requires an interactive …'}` |
| `final` với `finishReason !== 'completed'` | `{kind:'error', text, category: errorCategory(...)}` |
| `final` với `reason.kind === 'error'` | `{kind:'error', text: reason.error.message}` |
| `final` khác | `{kind:'message', text}` nếu khác `lastText` |
| khác | `raw` |

- `errorCategory` (`:55–60`): `code === 'SERVER'`, `/\b(?:503|429)\b/`, hoặc
  `network|socket hang up|ECONNRESET|ETIMEDOUT|fetch failed` ⇒ `'system'`, còn lại `'agent'`.
- Usage của DSH **không** được đánh `attributionOnly` (comment `:120–121`): đây là token thật, phải
  cộng vào tổng run.
- Model mặc định: `readHeadlessModel()` (`:33–40`) đọc
  `<DSH_HOME|~/.dsh>/profiles/headless/cordis.patch.yml`, entry `agent-default-model`, ghép
  `provider/model`; không đọc được ⇒ hằng `DSH_UNKNOWN_MODEL = 'dsh-profile'` (`:16`).
- **Lưu ý quan trọng**: parser **không có** nhánh cho `{type:'model'}`; dòng đó rơi vào `default`
  thành `raw`, và model lấy từ profile. Bridge có in `effort` (`dsh-chat.mjs:124`) nhưng parser
  không dùng. [ĐÍCH] Rust phải chọn **một** nguồn sự thật cho model khi chạy DSH (profile hay dòng
  `model`) và ghi rõ trong hợp đồng, không để hai nguồn lệch nhau.

### 3.3 [ĐÍCH] Chiến lược P1 spike và tiêu chí quyết định

Điều kiện **tối thiểu** để Rust spawn được bridge (mỗi điều kiện là một câu hỏi phải trả lời bằng thí nghiệm):

1. **Có runtime chạy được `dsh-chat.mjs`.** Hiện là `process.execPath` (`server/dsh-chat.ts:16`).
   Ứng viên thay thế: chính `DeepSeek Harness.exe` với `ELECTRON_RUN_AS_NODE=1` — cách này đã được
   dùng để chạy `cli.js` (`core.mjs:27`) và để đọc `-V` (`dsh-chat.mjs:67`). **[CHX]** chưa có bằng
   chứng Electron-as-Node chạy được một `.mjs` frontend đầy đủ (bridge import `../src/terminal.mjs`,
   `cli-options.mjs`, `plugin.mjs`).
2. **Kênh IPC.** Bridge mở `stdio: [..., 'ipc']` (`dsh-chat.mjs:88`) — đây là kênh IPC riêng của
   Node (fd + biến môi trường kênh), **không** phải pipe văn bản thường. `std::process` của Rust
   không tạo được kênh này. Ba lựa chọn phải cân nhắc, và lựa chọn nào cũng phải chứng minh bằng spike:
   (a) giữ `dsh-chat.mjs` chạy trên Node/Electron đã cài (sidecar mỏng), (b) Rust khởi động một
   launcher Node tối thiểu, (c) Rust tái tạo kênh + giao thức. **[CHX]** với (c).
3. **Tái tạo phần chuẩn bị môi trường**: `resolveLaunch` (`core.mjs:18–30`) và overlay
   `terminal.patch.yml` (`core.mjs:33–63`) phải có tương đương ở Rust nếu không dùng bridge — kể cả
   `mode: DSH_PERMISSION_MODE ?? 'workspace-write'` và `workspaceRoot: process.cwd()`.
4. **Giữ kiểm tra version**: probe `-V` với timeout 20 s và whitelist `0.2.2-rc.1`/`0.2.2-rc.2`
   (`dsh-chat.mjs:67–72`). Nếu Rust bỏ bridge thì phải tự làm bước này, không được "chạy thử rồi biết".
5. **Giữ đúng env/argv**: `ELECTRON_RUN_AS_NODE=1`, `DSH_CHAT_FLEET=1`,
   `DSH_CHAT_OPTIONS=<JSON>`, `--install <dir>`, `--permission workspace-write`, `--cwd`,
   `--session`, `-` cho stdin (`server/adapters/dsh.ts:178–193`).
6. **Không viết lại engine/provider DSH** (plan renew §4) — đây là ràng buộc cứng, không phải lựa chọn.

Sản phẩm của spike (điều kiện tự nghiệm thu, không phải Gate G1):

- **S1**: chạy được một lệnh **không gửi prompt** (ví dụ nhánh listing/`--doctor` của bridge) và thu
  được JSONL thật, để thay thế phần "suy luận từ code" trong inventory §11.3.
- **S2**: ghi lại **frame IPC thật** (`state`, `ready`, `bootstrap`, `event`, `final`) và đối chiếu với
  bảng 3.2; sai khác phải ghi thành finding, không được sửa bảng cho khớp code.
- **S3**: dựng lại đúng 4 nhóm event parser đã đọc (`session`, `tool_call`, `text`, `step_end`/`usage`,
  `final`) từ JSONL đã thu.
- **S4**: chạy một vòng crash/cleanup có kiểm soát để chứng minh không sót tiến trình runtime
  (liên kết mục 1.6 J2/J4).

Tiêu chí quyết định "bỏ Node hoàn toàn" hay "giữ sidecar nhẹ" — dùng **đúng** các ngưỡng đã đề xuất
trong plan renew §7 (đây là mục tiêu, **chưa** phải kết quả đo):

| Tiêu chí | Ngưỡng đề xuất (plan §7) | Cách áp cho quyết định DSH |
| --- | --- | --- |
| RAM App nhàn rỗi | ≤ 200 MiB tổng Private Bytes của UI/core/sidecar thuộc Fleet, sau 60 s | Cộng **toàn bộ** sidecar vào App RAM, không tách ra ngoài |
| Kích thước portable | ≤ 80 MiB unpacked, gồm core/bridge/DLL/license; runtime agent cài ngoài nêu riêng | Nếu sidecar đẩy vượt ngưỡng, phải báo số thật |
| Startup | cold p95 ≤ 3 s, không chờ quota/login để hiện shell | Sidecar khởi động **sau** shell hoặc theo nhu cầu |
| Vòng đời | mở/đóng 30 phiên, đối chiếu ownership sau 30 s | Không sót tiến trình runtime/bridge |
| RAM/CPU nhàn rỗi | CPU trung bình ≤ 1 % trong 60 s | Bridge idle không được poll runtime |

Quy tắc ra quyết định:

- Nếu sidecar vượt ngưỡng RAM hoặc kích thước ⇒ **hoặc** chứng minh được phương án không sidecar
  (điều kiện 2 ở trên) **hoặc** ghi rõ số thật và lý do chấp nhận, đúng câu chữ plan §7
  ("nếu cần đổi phải ghi lý do") và Gate G3 ("Nếu còn DSH sidecar thì liệt kê và tính đủ").
- Không được tuyên bố "đã loại bỏ Node" khi bridge hoặc runtime DSH vẫn là JavaScript
  (plan renew §4). Câu đúng là: "core Fleet bằng Rust; DSH bridge vẫn cần Node/Electron runtime đã cài".
- Bất kỳ lựa chọn nào cũng phải giữ: (i) không sửa profile người dùng (overlay nằm trong
  `mkdtempSync` và bị xoá — `dsh-chat.mjs:81–84`), (ii) không đọc/ghi credential DSH, (iii) `KILL`
  ownership theo mục 1.6, (iv) lỗi cấu hình runtime hiện thành lỗi cấu hình, không phải lỗi agent.

---

## 4. Chưa xác minh — không kết luận

1. **[CHX]** Tập frame IPC thật giữa bridge và runtime DSH: mục 3.2 dựng từ `child.on('message')`
   trong `dsh-chat.mjs`; chưa có một lần chạy thật nào trong lượt này (inventory §11.3 cũng ghi
   tương tự).
2. **[CHX]** `DeepSeek Harness.exe` + `ELECTRON_RUN_AS_NODE=1` có chạy được `dsh-chat.mjs` đầy đủ
   (UI terminal, plugin, IPC) hay không.
3. **[CHX]** Rust có tái tạo được kênh IPC `stdio: 'ipc'` của Node hay không; đây là điều kiện
   quyết định "bỏ sidecar" và phải được trả lời bằng spike, không bằng suy luận.
4. **[CHX]** Gán ConPTY (với `useConptyDll: true`, `server/pty.ts:54`) vào Job Object có phá cấp phát
   console hay không; hành vi nested job/breakaway trên Windows của các CLI mục tiêu.
5. **[CHX]** Số đo startup/RAM/CPU/kích thước của cả bản hiện tại và bản thử: mọi ngưỡng ở 3.3 là
   mục tiêu đề xuất của plan §7.
6. **[CHX]** Tác động thực tế của việc parser bỏ dòng `{type:'model'}` của bridge: hiện model lấy từ
   profile (`readHeadlessModel`); chưa rõ đây là chủ ý hay thiếu sót.
7. **[CHX]** Ngữ nghĩa breakaway của các tiến trình con do các CLI agent sinh ra (helper, daemon,
   updater) khi bị gán job — chưa có thí nghiệm.
8. Không đoán định route/field nào không đọc được trong source; các chỗ như vậy đã ghi rõ ở trên.

## 5. Việc phải chốt trước khi mở P1

1. Mode đóng UI **mặc định** là `attached` (đề xuất, khớp hành vi 2.7.40) hay `detached`; ai được bật
   `detached` và UI hiển thị nó ở đâu.
2. Có giữ nguyên giới hạn `reconnectGraceMs` cho terminal dashboard ở Mode B hay thiết kế lại để phiên
   sống theo core (thay đổi hành vi hiện tại ⇒ phải ghi release note).
3. `/ws` có bổ sung `seq`/`ack`/replay hay giữ nguyên "read bù bằng `afterSeq`" (khuyến nghị: giữ,
   để CLI Node cũ vẫn chạy với core Rust — plan §4).
4. Chủ sở hữu token/cổng/`instanceId` khi có cả `fleet server` và UI: core, không phải UI (W4).
5. Phạm vi Job Object ở P1: một job cho cả core, hay một job cho mỗi terminal/task; cách xử lý
   `AssignProcessToJobObject` thất bại (J5).
6. Quyết định sidecar DSH sau S1–S4, kèm số RAM/kích thước thật và lý do nếu vượt ngưỡng.
7. Nguồn sự thật cho model/effort của DSH khi port (profile hay dòng `model` của bridge) — phải chọn
   một và có test contract cho lựa chọn đó.

---

## 6. Quyết định chốt bởi Leader trước P1

Các mục trong phần 5 được chốt như sau để mở đường cho P1 và P2:

1. **Mode đóng UI mặc định là `attached`.** Chế độ `detached` chỉ kích hoạt tường minh khi UI nối vào một core độc lập qua `FLEET_SERVER_URL` / tham số CLI; khi đó thanh trạng thái phải hiển thị rõ chế độ kết nối và hộp thoại đóng dùng bảng Mode B (mục 1.4).
2. **`reconnectGraceMs` ở P2 giữ nguyên 5 phút** như `DashboardTerminals` (vì P2 dùng lại Node backend). Mọi thay đổi để phiên dashboard sống vô thời hạn trên daemon Mode B sẽ được cân nhắc riêng ở P3/P4 và bắt buộc ghi release note.
3. **Giữ nguyên hợp đồng `/ws` + REST catch-up `?afterSeq=`** để `fleet` CLI cũ và test contract v1/v2 giữ nguyên tính tương thích; UI Rust deduplicate theo `(runId, seq)`.
4. **Chuyển quyền sở hữu port/`token`/`instanceId` về Core kể từ P3** (quy tắc W4); trong P2 UI Alpha tiếp tục đọc từ `<dataDir>/fleet.config.json` + `<dataDir>/token` và tôn trọng instance pinning.
5. **Phạm vi Job Object ở P1:** dùng `JobGuard` riêng cho từng tiến trình PTY/agent (`CreateProcessW` `CREATE_SUSPENDED` → `AssignProcessToJobObject` → `ResumeThread`) kết hợp job gốc của app (chế độ `attached`), tuân thủ **J5** (thất bại khi gán job ⇒ fail closed, không thả tiến trình mồ côi).
6. **Quyết định DSH sidecar giữ mở tới khi có kết quả spike S1–S4** trong `docs/renew/p1-dsh-spike.md`; bất kỳ sidecar JS nào còn giữ đều phải cộng đủ vào App RAM và kích thước unpacked trong đo kiểm §7.
7. **Nguồn model/effort DSH:** ưu tiên `model`/`reasoningEffort` được người dùng chọn trên `run` (và ghi `{kind:'model', source:'selected'}`), nếu không chọn mới fallback sang cấu hình profile `cordis.patch.yml` / `DSH_UNKNOWN_MODEL`, đồng thời parser Rust chuẩn hoá cả dòng `{type:'model'}` lẫn `step_end` để không mất danh tính model.
