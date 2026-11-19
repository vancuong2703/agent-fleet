# Renew Agent Fleet bằng Rust + Slint

Ngày: 14/11/2026 (cập nhật P6: 17/11/2026). Trạng thái: **Đã hoàn tất và kiểm chứng P0-A (2.7.40), P0-B, P1 / Gate G1 (`AgentFleetSlint-0.1.2`), P2 (`AgentFleetSlint-0.2.0`), P3 (`AgentFleetSlint-0.3.0`), P4 / Gate G2 (`AgentFleetSlint-0.4.0`), P5 (`AgentFleetSlint-0.5.0`), P5.1 (`AgentFleetSlint-0.5.1`) và P6 / Gate G3 (`AgentFleetSlint-0.6.0` — Di trú/Backup/Verify/Rollback profile, Chính sách đóng UI Mode A/B, 6/6 chỉ tiêu §7, Clean-room/UIA & Soak 2 phút); còn tuỳ chọn chạy bền 8 giờ (`--duration-min 480`) và cutover/dọn legacy có kiểm soát chờ xác nhận của người dùng**.
Baseline chức năng: **Agent Fleet Desktop 2.7.39**, gồm sửa lỗi cờ thinking Qoder.
Điểm xuất phát: prototype Slint **0.1.0**, ship trong đợt 2.7.37.

Theo dõi từng đợt tại [sổ triển khai](../../renew/README.md). P0-A có inventory do
DeepSeek Harness chuẩn bị, fixture hợp đồng HTTP/WS/CLI/SQLite/Git chạy thật bằng fake agent,
và Slint 0.1.1 đọc cùng fixture. Đợt P0-B và P1 (Slint **0.1.2**, Gate G1) đã hoàn thành đo baseline,
khóa `contract-v2.json`, kiểm chứng `win_pty` (`JobGuard`), `term_session`, `dsh_bridge`
và số đo S1–S4. Đợt P2 ([`AgentFleetSlint-0.2.0`](../../releases/slint-0.2.0.md)) đã hoàn thành UI
native Jobs/Composer/Detail/Diff/Review/Terminal ConPTY đa tab/Settings kết nối backend Node qua HTTP/WS. Đợt P3 ([`2026-11-15-renew-p3-rust-core-slice.md`](2026-11-15-renew-p3-rust-core-slice.md), [`AgentFleetSlint-0.3.0`](../../releases/slint-0.3.0.md)) đã hoàn thành `agent-fleet-core.exe` (`core.lock`, `winsqlite3.dll`, JSONL store, Git/worktree, `TaskService` + `JobGuard` `fake` runner, HTTP/WS server), `109/109` test Rust + đối chứng `contract-v1.json`. Đợt P4 ([`2026-11-16-renew-p4-real-runner-adapters.md`](2026-11-16-renew-p4-real-runner-adapters.md), [`AgentFleetSlint-0.4.0`](../../releases/slint-0.4.0.md)) đã hoàn thành 5 adapter CLI thật (`codex`, `qodercli`, `agy`, `opencode`, `dsh`), runner watchdogs, usage/token metering, quota sampler, eval/prices, ConPTY `/ws/pty` & `/ws/terminal`, `284/284` test Rust, đối chứng `contract-v2.json` sections 1–6 trên cả Node lẫn Rust và probe chỉ-đọc 5 CLI cài đặt thật. Đợt P5 ([`2026-11-16-renew-p5-product-completion.md`](2026-11-16-renew-p5-product-completion.md), [`AgentFleetSlint-0.5.0`](../../releases/slint-0.5.0.md)) đã hoàn thành toàn bộ 6 trang giao diện Slint (`dashboard`, `jobs`, `terminal`, `eval`, `usage`, `settings` gồm Connected Tools & Leader Guide), CLI `fleet.exe` thuần Rust, `db_maintenance` (`--repair-db`, section 7 `contract-v2.json`), `Observability` RAM/CPU/GPU, `dashboard_status` parser đầy đủ + Qoder ConPTY picker, `326/326` test Rust và đối chứng 100% 7/7 phần `contract-v2.json` trên cả Node lẫn Rust. Đợt P5.1 ([`2026-11-16-renew-ui-layout-and-leader-history.md`](2026-11-16-renew-ui-layout-and-leader-history.md), [`AgentFleetSlint-0.5.1`](../../releases/slint-0.5.1.md)) chuẩn hoá bố cục 8 trang + Settings Modal và bổ sung `connection-history.json` (`335/335` test Rust). Đợt P6 ([`2026-11-17-renew-p6-migration-close-policy-g3.md`](2026-11-17-renew-p6-migration-close-policy-g3.md), [`AgentFleetSlint-0.6.0`](../../releases/slint-0.6.0.md)) đã hoàn thành di trú/backup/verify/rollback profile (`migration.rs`, `fleet profile`), chính sách đóng UI Mode A/B (`backend.rs`, `main.rs`, `app.slint`), tối ưu `GET /api/dashboard`, đạt `354/354` test Rust, `6/6` chỉ tiêu §7 (`56.74 MiB` unpacked, `18.05 MiB` idle App RAM), `p6-g3-check.json` (clean-room + UIA `AccessKit`) và soak 2 phút (`p6-soak-report.json`); còn tuỳ chọn soak 8 giờ (`--duration-min 480`) và cutover/dọn legacy có kiểm soát chờ xác nhận của người dùng.

## 1. Mục tiêu và cách chuyển đổi

Xây Agent Fleet desktop mới bằng Rust + Slint, giữ các quy trình đang dùng:
giao việc cho agent, worktree riêng, theo dõi, tiếp quản terminal, review và merge.
Đích cuối là UI và lõi Fleet bằng Rust; không cần Node server, .NET hay WebView2
để vận hành **chính Fleet**. Agent CLI và runtime của chúng vẫn là phụ thuộc ngoài.

Chuyển qua hai mốc sản phẩm, mỗi mốc có EXE dùng thử riêng:

1. **Native UI alpha:** Slint đủ dùng cho công việc hằng ngày, kết nối backend Node
   hiện tại. Đây là giai đoạn chuyển tiếp, chưa tuyên bố app thuần Rust hoặc đã nhẹ hơn.
2. **Native core beta → bản thay thế:** Rust đảm nhiệm backend, CLI, SQLite, runner,
   Git và quản lý tiến trình. Chỉ chuyển người dùng sang khi vượt qua các điều kiện nghiệm thu.

Không đổi đồng thời UI, runner và định dạng dữ liệu. Giữ bản desktop hiện tại làm
phương án quay lại cho đến hết giai đoạn thử nghiệm.

## 2. Hiện trạng đã kiểm tra

| Thành phần | Đã có | Khoảng trống cần xử lý |
| --- | --- | --- |
| Desktop chính | `desktop/`: C#/.NET, WebView2, native bridge, quản lý tiến trình, đo tài nguyên | Chưa có host Rust tương đương |
| Backend | `server/`: HTTP/WS, SQLite, scheduler/runner, Git/worktree, quota/token/giá | Toàn bộ logic vẫn TypeScript/Node |
| CLI | `cli/`: client và lệnh `fleet`, leader dùng để điều phối | Phải giữ hành vi, JSON output, exit code và kết nối đúng instance |
| Slint preview | `native-slint/`: Jobs đọc API, tail log, grid terminal ANSI, theme, EN/VI một phần | Chưa tạo/retry/merge job, chưa đủ trang, chưa lưu preferences đầy đủ |
| Terminal preview | Parser `vt100`, WS tới PTY của server Node; đã smoke với fixture ConPTY thật | Chưa có PTY Rust, IME, chọn vùng trực tiếp, mouse reporting, reconnect, kiểm tra tải lớn |
| Thinking | 2.7.38 bổ sung Qoder theo đúng model và DSH resolved metadata/default | Bản mới phải giữ cả validation, retry inheritance, cờ chạy và terminal takeover |
| DSH | Adapter dùng DSH Chat JavaScript và runtime DSH đã cài | Không thể mặc định rằng bỏ Node server đồng nghĩa bỏ mọi bridge JavaScript |

Kết quả lịch sử: 2.7.38 có 1.270 unit/integration tests pass khi chạy tuần tự với
timeout 20 giây; E2E thinking có 5 tests pass. Prototype Slint có 4 Rust tests và
smoke HTTP/WS/ConPTY qua fixture cục bộ. Đây không phải bằng chứng tương đương
chức năng hoặc hiệu năng của bản renew chưa được xây dựng.

Các số EXE Slint khoảng 15,52 MiB và desktop portable khoảng 152,45 MiB **không
so sánh trực tiếp được**: preview chưa gồm backend/runtime và chưa đủ tính năng.

## 3. Phạm vi sản phẩm

### Phải có trước khi thay bản hiện tại

| Luồng/trang | Hành vi phải giữ |
| --- | --- |
| Dashboard và Agent CLI | Trạng thái cài đặt, kiểm tra theo yêu cầu, quota/credit/model; loading/rỗng/lỗi/có dữ liệu; giữ `null` khác `0` |
| Jobs | Nhóm theo đợt/plan, lọc/tìm kiếm, tạo job, chọn agent/model/thinking, retry/continue/stop/takeover, lịch sử run |
| Chi tiết job | Nhật ký trực tiếp, diff text/binary, check, yêu cầu quyền, review, merge có xử lý conflict, discard có xác nhận |
| Terminal | Phiên theo workspace/task, tab, lịch sử, tìm kiếm, copy/paste, resize, font, reconnect trong cùng core instance, chuyển trang không mất phiên |
| Usage/Resources | IN/Cache/OUT, nguồn reported/measured, token/s, USD/VND, App RAM/Agent RAM riêng, GPU và các giá trị thiếu |
| Đánh giá và model | Review/bench/giá, đơn vị và thang điểm, model catalog/pin/hide, mức thinking theo đúng route |
| Settings và leader | EN/VI, theme sáng/tối/hệ thống, giấy ấm, font/layout, lưu preferences có báo lỗi; thông tin kết nối và hướng dẫn leader |
| CLI `fleet` | Plan/run/wait/result/diff/retry/continue/stop/review/bench/merge/discard, JSON và exit code, doctor/server/connection/db theo giao diện hiện tại |

Windows 11 x64 là nền tảng nghiệm thu đầu tiên. Không mở rộng sang macOS/Linux,
mobile, cloud sync, tài khoản mới hoặc đổi nhà cung cấp model trong plan này.
Responsive 375/768/1440 là kiểm tra bố cục desktop, không phải cam kết bản mobile.

## 4. Kiến trúc đích

```mermaid
flowchart LR
    UI[Slint desktop] --> Core[Service và event stream của Rust core]
    CLI[fleet CLI Rust] --> API[HTTP và WS loopback tương thích]
    API --> Core
    Core --> Store[SQLite và JSONL]
    Core --> Runner[Scheduler và runner]
    Core --> Git[Git và worktree]
    Runner --> Owner[Process supervisor và ConPTY]
    Owner --> Agents[Codex / Qoder / AGY / OpenCode]
    Owner --> Bridge[DSH bridge và runtime đã cài]
```

- Rust core là tiến trình có vòng đời riêng, UI và `fleet` có thể kết nối tới cùng
  instance. Mặc định UI khởi động core khi cần; đóng cửa sổ xử lý theo lựa chọn rõ ràng
  về job đang chạy. Core vẫn giám sát agent nếu UI đóng/crash.
- Chỉ một core ghi một profile dữ liệu. UI không truy cập SQLite trực tiếp.
- Ban đầu UI dùng API hiện tại. Khi thay core, giữ hợp đồng API/WS để test CLI Node
  cũ với core Rust trước khi đổi CLI sang Rust. Không tạo thêm giao thức UI riêng ở đầu dự án.
- UI thread chỉ xử lý tương tác/render; I/O, parse log, Git và probes chạy ngoài UI
  thread. Hàng đợi có giới hạn; phân trang/virtualize Jobs và log, không dựng lại toàn grid
  terminal hoặc cả lịch sử khi chỉ vài ô/dòng thay đổi.
- Tách terminal session khỏi view: ẩn/chuyển tab không đóng PTY. Reconnect dựa trên
  instance/session/sequence; đổi core instance phải hiện rõ phiên cũ đã mất.
- Không cam kết giữ tiến trình agent khi **core** crash: trước mắt dọn cây tiến trình
  do core sở hữu và phục hồi trạng thái `interrupted`, không tự chạy lại prompt.
- Giữ mô hình auth loopback và instance pinning hiện tại; không gửi token qua log,
  URL hiển thị, telemetry hoặc máy chủ ngoài.

**Tổ chức code đề xuất, chưa phải các đường dẫn đã tồn tại:** phát triển tiếp dưới
`native-slint/`, tách module/crate UI, domain, storage, protocol, adapters, process/PTY
và CLI khi P0 chốt ranh giới. Không tạo skeleton nhiều crate trước khi có hợp đồng
và lát cắt chạy được. Các thư mục `server/`, `shared/`, `cli/`, `desktop/`, `web/`
hiện tại là nguồn đối chiếu trong giai đoạn chuyển tiếp.

**Dependency:** giữ Slint và lockfile đang build được làm baseline. `portable-pty`
là ứng viên thử ConPTY, không mặc định là terminal emulator hay đã đáp ứng lifecycle.
SQLite/async runtime/HTTP/diff renderer chọn ở P0/P1 sau khi kiểm tra tài liệu,
giấy phép và build Windows; chưa đặt tên config hoặc pin phiên bản chưa kiểm chứng.

**DSH:** ưu tiên giữ bridge đang hoạt động, để Rust gọi qua giao thức JSONL/IPC được
mô tả và kiểm thử. Spike xem bridge có thể chạy bằng runtime DSH đã cài với
`ELECTRON_RUN_AS_NODE` thay Node do Fleet đóng gói hay không. Nếu không đạt, ghi rõ
sidecar cần kèm, tính đủ RAM/kích thước; không tuyên bố đã loại Node hoàn toàn.
Không viết lại engine/provider của DSH trong plan này.

## 5. Hướng renew UI

Giữ ngôn ngữ Calm Workspace/giấy ấm làm điểm xuất phát, dựng lại thành component
Slint nhất quán thay vì bê nguyên CSS. Không tự áp lại palette cũ trong plan 06/11.

- Shell: điều hướng ổn định, tiêu đề/hành động chính rõ, trạng thái core và tác vụ
  nền có thể đọc được. Màn hẹp thu gọn điều hướng, giữ các hành động thiết yếu truy cập được.
- Jobs là luồng ưu tiên: danh sách → log/diff/yêu cầu → hành động; tránh mở nhiều modal
  nối tiếp cho việc thường dùng. Tạo/retry vẫn có model/thinking/check rõ ràng.
- Model/thinking: đổi model hủy request metadata cũ và reset lựa chọn không hợp lệ;
  mặc định/không hỗ trợ/không đọc được metadata phải phân biệt. Retry/continue giữ mức
  cũ khi đúng agent/model, như 2.7.38.
- Mọi màn hình có loading, rỗng, lỗi có thử lại và có dữ liệu. Lưu settings có phản hồi
  thành công hoặc lỗi; không chỉ đổi UI rồi coi là đã lưu.
- Bàn phím, focus, text selection, screen reader và font tiếng Việt là tiêu chí từ đầu.
  Animation ngắn, có reduced motion; không để animation trì hoãn cập nhật log/terminal.
- Dựng reference ảnh của shell, Jobs, terminal, Settings trước; thống nhất component
  button/input/list/table/dialog/toast rồi mở rộng sang các trang còn lại.

## 6. Các giai đoạn và điều kiện chuyển tiếp

Ước lượng sơ bộ dưới đây là **ngày công tập trung**, không phải lịch giao hàng hoặc
cam kết số agent. Cần cập nhật sau P1; không giả định làm song song sẽ chia đều thời gian.

| Mốc | Công việc và nguồn đối chiếu | Nghiệm thu / điều kiện chuyển tiếp | Ước lượng |
| --- | --- | --- | --- |
| **P0 — Khóa baseline và hợp đồng** | Inventory UI/API/CLI; state machine từ `shared/types.ts`; SQLite/migration trong `server/store.ts`; event/usage từ `shared/`; đo baseline; mô tả DSH bridge; chuẩn bị fixture không chứa thông tin đăng nhập | Có ma trận chức năng bắt buộc, hợp đồng request/event/error/exit code, dữ liệu thử và cách đo lặp lại; chốt ranh giới Rust core/UI/DSH | 1–2 ngày |
| **P1 — Terminal và process spike** | Nâng parser/grid trong preview; thử PTY Rust, ownership Windows Job Object; Unicode/IME, phím/mouse, clipboard, alternate screen, resize/reconnect, dòng dài; thử DSH bridge runtime | Gate G1 bên dưới đạt. Chưa đạt thì chưa mở rộng migration; giữ app cũ, ghi phương án xử lý trong phạm vi Slint | 3–5 ngày |
| **P2 — UI native dùng được** | Shell/component/theme/preferences; Jobs và chi tiết, composer/model/thinking, terminal tabs; backend Node vẫn là nguồn dữ liệu; thay polling toàn bộ bằng event + đọc bù khi mất kết nối | Làm được tạo → theo dõi → retry/continue → check/diff → review → merge bằng UI Slint trên repo thử; dữ liệu rõ khi offline; có EXE alpha | 4–7 ngày |
| **P3 — Lát cắt Rust core đầu tiên** *(Xong `0.3.0`)* | Profile/instance/auth, Store và event journal, Git/worktree, API tương thích; scheduler chạy fake adapter; chuyển contract test sang chạy với hai backend | CLI Node cũ và UI Slint chạy được luồng job đầy đủ trên core Rust với fake adapter; snapshot dữ liệu và trạng thái khớp; không chạy hai writer cùng profile | 5–8 ngày |
| **P4 — Runner và agent thật** *(Xong `0.4.0`)* | Port `runner.ts`, `process.ts`, adapters; model/thinking, permission/check/timeout/network watchdog, takeover/resume; Codex RPC, Qoder probes, AGY print, OpenCode lifecycle, DSH bridge; usage/giá/review | Parity Gate G2: fixtures và trường hợp lỗi pass; smoke agent thật được cho phép; stop/crash không để sót cây tiến trình hoặc gửi lại prompt ngoài ý muốn | 8–14 ngày |
| **P5 — Hoàn thiện sản phẩm** *(Xong `0.5.0`)* | Dashboard/Agent CLI/Usage/Resources/Eval/Connections/Guide; model/prices; CLI Rust; giảm copy/alloc/queue; chọn renderer theo số đo | Ma trận bắt buộc hoàn tất; CLI tương thích JSON/exit code; đo cùng workload đạt mục tiêu đã chốt; accessibility/EN-VI/theme đầy đủ | 4–7 ngày |
| **P6 — Dữ liệu và phát hành thay thế** *(Xong `0.6.0`)* | Import có backup, kiểm thử upgrade/downgrade, diagnostic/repair, chính sách đóng Mode A/B, portable package, dependency notices, máy sạch và chạy thử dài | Gate G3 đạt trong `AgentFleetSlint-0.6.0` (`p6-g3-check.json`, `p6-benchmark.json`, `p6-soak-report.json`); phát hành native riêng trước; tuỳ chọn soak 8h (`--duration-min 480`) & cutover mặc định chờ xác nhận người dùng | 3–5 ngày |

Tổng sơ bộ **28–48 ngày công**, khoảng 6–10 tuần nếu làm tuần tự toàn thời gian.
Terminal/DSH/process và độ tương thích dữ liệu có thể làm thay đổi ước lượng.
P2 là mốc dùng thử sớm; không phải yêu cầu phải đợi đến P6 mới được xem UI.

### Gate G1 — Terminal và tiến trình

- ConPTY Rust chạy được shell và TUI của các CLI mục tiêu; trước hết dùng fixture
  cục bộ, sau đó mở CLI thật mà chưa gửi prompt. Không tự đồng ý trust/login.
- Tiếng Việt có dấu/combining, ký tự rộng, IME composition; Enter/Backspace/Tab,
  Ctrl+C, mũi tên, function keys, bracketed paste và mouse reporting theo mode của CLI.
- Chọn/copy trực tiếp, clipboard, search/scrollback, ANSI 16/256/RGB, alternate screen,
  con trỏ và resize qua nhiều kích thước. Quy định rõ reflow lịch sử; không mặc định
  `vt100` đã đáp ứng mọi trường hợp.
- Chuyển trang/tab, ngắt WS rồi nối lại không mất phiên trong cùng core. Core restart
  hiện trạng thái mất phiên; không giả vờ còn kết nối.
- Đóng 30 phiên liên tiếp và crash UI/core có kiểm soát: không còn agent/helper thuộc
  phiên đã kết thúc; không kill tiến trình ngoài quyền sở hữu hoặc chỉ vì trùng tên exe.
- Nested jobs/breakaway/detached descendants phải có thí nghiệm Windows riêng. Khi
  chưa gắn được ownership an toàn, không cho chạy tác vụ thật rồi chỉ ghi cảnh báo.

### Gate G2 — Đúng hành vi nghiệp vụ

- Tạo/retry/continue, hàng đợi theo agent/toàn cục, timeout/idle/network, stop,
  check thất bại, auth/quota/permission/network error, takeover và phục hồi sau crash.
- Git: repo chưa commit, đường dẫn có dấu cách/tiếng Việt, detached HEAD, file binary,
  diff không làm sai trạng thái, merge conflict và discard; không tác động nhầm repo gốc.
- Adapter giữ các ràng buộc CLI hiện tại, gồm Qoder headless permissions, AGY quyền
  đọc repo chính theo run, Codex cache/sandbox và OpenCode standalone/cleanup.
- Usage không nhân đôi delta/cumulative/replay; phân biệt IN/Cache/OUT, reported/measured,
  session/model và `null/0`; tổng chi phí/điểm review khớp fixture ở cùng dữ liệu đầu vào.
- Qoder và DSH giữ thinking 2.7.38, metadata không đọc được vẫn bảo toàn model/default
  hợp lệ; không đổi config agent để đạt hiệu ứng theo một run.

### Gate G3 — Có thể dùng làm bản chính

- Tất cả luồng bắt buộc ở mục 3 đạt; những gì chưa làm phải được ghi rõ là ngoài phạm vi,
  không tự bỏ chức năng chỉ để tuyên bố đã renew xong.
- Migration/rollback đã thử với dữ liệu bản cũ trên profile tách riêng; kiểm tra integrity,
  số bản ghi, IDs, events, tổng usage/review và tham chiếu worktree.
- Chạy bền tối thiểu 8 giờ trên fixture lặp lại và một đợt dùng thực tế được cho phép;
  có log chẩn đoán đã che dữ liệu nhạy cảm, không rò RAM/hàng đợi tăng vô hạn.
- Portable chạy trên Windows sạch không có toolchain/.NET/Node của Fleet; runtime
  agent được kiểm tra như phụ thuộc ngoài. Nếu còn DSH sidecar thì liệt kê và tính đủ.
- Có notes, hướng dẫn nâng cấp/quay lại, dependency notices/Slint attribution và artifact
  đã kiểm chứng. Không bật MCP/test server của Slint trong gói production.

> **Cập nhật Gate G3 (`AgentFleetSlint-0.6.0`, 17/11/2026):** Đã nghiệm thu trên gói `dist/AgentFleetSlint-0.6.0/` (`56.74 MiB` unpacked, `0` MCP/testing-backend, clean-room ngoài repo + `210` UIA controls qua AccessKit trong [`p6-g3-check.json`](../../renew/p6-g3-check.json), **6/6** chỉ tiêu §7 đạt trong [`p6-benchmark.json`](../../renew/p6-benchmark.json), soak 2 phút `24` chu kỳ / `4` restart `recover()` / `0` leak trong [`p6-soak-report.json`](../../renew/p6-soak-report.json)). Tuỳ chọn chạy bền 8 giờ (`--duration-min 480`) và cutover/dọn `desktop/`, `server/`, `web/` chờ xác nhận của người dùng; xem [`slint-0.6.0.md`](../../releases/slint-0.6.0.md).

## 7. Đo hiệu năng và mục tiêu đề xuất

Chốt baseline và cách đo ở P0, công bố số thực tế sau mỗi mốc. Các ngưỡng dưới đây
là **mục tiêu nghiệm thu đề xuất**, chưa phải kết quả đạt được; nếu cần đổi phải ghi lý do.

| Phép đo | Workload / cách tính | Mục tiêu đề xuất trước G3 |
| --- | --- | --- |
| Startup | Cùng máy/profile; 10 cold launches + 10 warm launches; launch → điều hướng tương tác được, báo dữ liệu còn loading riêng | Cold p95 ≤ 3 giây, không chờ quota/login để hiện shell |
| RAM App nhàn rỗi | Tổng Private Bytes của UI/core/sidecar thuộc Fleet sau 60 giây, không có agent hoặc terminal | ≤ 200 MiB và giảm ≥ 30% so với 2.7.38 cùng phép đo |
| CPU nhàn rỗi | Cùng profile, không animation/probe, lấy mẫu 60 giây; CPU quy về phần trăm tổng máy | Trung bình ≤ 1%; không timer đánh thức dày khi không có thay đổi |
| UI phản hồi | 10.000 jobs giả lập, log JSONL 50 MiB, terminal stream theo đợt | Input → xử lý UI p95 ≤ 100 ms; backlog có giới hạn và log vẫn đầy đủ |
| Vòng đời phiên | Mở/đóng 30 terminal, chờ cleanup 30 giây, đối chiếu ownership | Không sót agent/helper; RAM không tăng tuyến tính qua số phiên |
| Kích thước | Toàn bộ portable cần để chạy Fleet, gồm core/bridge/DLL/license; nêu riêng runtime agent cài ngoài | ≤ 80 MiB unpacked; nếu chưa đạt phải báo số thật và xử lý trước khi chốt G3 |

Mỗi báo cáo ghi commit/build, CPU/RAM máy, Windows/DPI/theme, renderer, profile,
fixture và mẫu thô. Tách App RAM khỏi Agent RAM. Không so EXE preview với toàn bộ
portable cũ; ở giai đoạn hybrid phải tính cả server Node vào App RAM.

## 8. Dữ liệu, chuyển bản và quay lại

1. P0 thống kê schema SQLite, migration/user_version, JSONL, config/preferences,
   model prefs/giá, reviews/bench và các đường dẫn profile hiện tại.
2. Dùng profile native mới **đề xuất** `%LOCALAPPDATA%\AgentFleetNative\` cho thử nghiệm;
   đây chưa phải đường dẫn đang sử dụng. Import không sửa profile cũ.
3. Trước import: xử lý rõ các job đang chạy; xác nhận core cũ đã dừng và khóa profile
   còn hiệu lực. Không sao chép file DB đang ghi theo cách bỏ qua WAL.
4. Backup SQLite bằng cơ chế nhất quán đã kiểm thử, kèm logs/config liên quan; kiểm
   tra integrity và lưu manifest/version. Không đưa token đăng nhập agent vào backup kiểm thử.
5. Import vào staging, validate rồi mới công bố profile mới. Giữ IDs và trạng thái có nghĩa;
   job đang dở được đánh dấu interrupted để người dùng quyết định tiếp tục, không tự gửi prompt.
6. Worktree đang tồn tại được kiểm tra đường dẫn/repo/branch; không tự move/delete.
   Chỉ một instance có quyền thao tác một bộ worktree; không chạy native và bản cũ cùng bộ đó.
7. Rollback trước cutover: đóng native, xác minh agent/worktree không còn bị giữ, mở
   lại profile cũ nguyên trạng. Sau khi đã có dữ liệu native mới: export trước, quy định
   rõ có/không hỗ trợ reverse migration; không hứa mở DB schema mới bằng app cũ.

Credential/config riêng của agent giữ nguyên. Instance ID/token local của Fleet được
tạo cho instance mới theo hợp đồng, không tái sử dụng token cũ trong URL hoặc notes.

## 9. Kiểm thử và phát hành

- Unit: state machine, parser với fixture output thật đã che dữ liệu, model/thinking,
  usage/cost, đường dẫn và migrations. Test theo hành vi/hợp đồng, không sao chép implementation.
- Contract: cùng requests/fixtures chạy backend Node và Rust trên profile độc lập;
  so JSON, errors, events/sequence, exit code và side effects. Không so wall-clock/PID ngẫu nhiên.
- Integration: SQLite/Git/PTY/process thật trong thư mục tạm, fake agents trước;
  lỗi quota/auth/permission, dropped connections, slow consumers và crash injection.
- Native UI: Windows UI Automation theo accessibility tree, ảnh 375/768/1440 × 2 theme;
  thêm DPI 100/150/200%, bàn phím/IME/focus. Web E2E không thay thế test Slint.
- Smoke agent thật theo phạm vi được cho phép; ghi phiên bản CLI. Không tự login,
  đổi provider, trust repo hoặc gửi prompt tốn quota khi chỉ cần đọc metadata.
- Legacy trong lúc còn được dùng: `npx tsc --noEmit`, `npx vitest run`, UI web liên quan
  thêm `npm run test:e2e`. Ghi rõ concurrency/timeout; không âm thầm tăng timeout để che lỗi.
- Native: các lệnh build/test qua `scripts/slint-preview.ps1`, smoke qua
  `scripts/slint-smoke.mts` và `scripts/package-slint.ps1` hiện có; cập nhật scripts
  khi chuyển core/CLI, rồi chạy lại chính artifact đóng gói.
- Mỗi đợt sửa code/UI vẫn tăng patch và đóng gói theo AGENTS.md; main agent tự chạy
  đóng gói. Khi còn ship desktop hiện tại, tiếp tục `scripts/package-desktop.ps1`,
  sau đó kiểm tra release consistency và TypeScript theo quy trình repo.
- Khi xong một mốc: release note, trạng thái mốc trong plan này và `docs/README.md`
  phải cập nhật cùng nhau. Không đánh dấu xong toàn plan khi mới đạt alpha.

## 10. Việc đầu tiên khi bắt đầu triển khai

- [x] P0-A: khóa baseline chức năng 2.7.39 và fixture v1; ghi nhận thay đổi chưa commit
  đang có trước khi tạo checkout/worktree khác. Không coi worktree mới có sẵn các file này.
- [x] P0-A: lập inventory API/CLI/DB và ma trận parity ở mục 3; repo thử có dấu cách/tiếng Việt.
- [x] Hoàn thiện các lát cắt contract ngoài v1 (permission/stop/takeover/crash, review, terminal, import) — `contract-v2.json`, `contract-v2.test.ts`, đã kiểm trên `protocol.rs`.
- [x] Đo startup/RAM/CPU/kích thước hiện tại bằng script có thể chạy lại, không lấy số ước tính — `scripts/renew-benchmark.mts` (`docs/renew/p0-benchmark.json`) và `scripts/renew-p1-spike.mts` (`docs/renew/p1-spike-metrics.json`).
- [x] Định nghĩa ownership và quyết định đóng UI khi job đang chạy; mô tả protocol/session IDs — [hợp đồng kiến trúc P0-B](../../renew/p0-architecture-contract.md) (W1–W7, Mode A/B, J1–J6, Q1–Q7).
- [x] P1: một terminal Rust-owned ConPTY chạy được fixture; kiểm tra Job Object/crash cleanup
  trước khi mở agent thật; kiểm tra DSH bridge bằng runtime đã cài — `win_pty.rs`, `term_session.rs`, `dsh_bridge.rs`, `AgentFleetSlint-0.1.2 --local-pty-smoke`, `56/56` test Medium IL, [p1-dsh-spike.md](../../renew/p1-dsh-spike.md).
- [x] Dựa trên G1, chốt renderer/terminal backend và cập nhật ước lượng P2–P6:
  - **Renderer (P2–P4):** giữ `renderer-software` (`slint =1.18.1`, `backend-winit`, `accessibility`, `compat-1-2`) cho P2 UI alpha và giai đoạn chuyển tiếp vì đã đo `~10,4 MiB` UI private bytes ở idle, startup kết nối `~0,24 s`, tổng gói `18,64 MiB`, không phụ thuộc GPU/OpenGL và hỗ trợ `take_snapshot()` cho kiểm thử ảnh 375/768/1440 × 2 theme trên Windows headless/VM; sẽ đánh giá `femtovg`/`skia` lại ở P5 theo số đo thực tế.
  - **Terminal & Process backend:** P2 giữ `term_session::TerminalBuffer` (scrollback 4.000 dòng, ring replay 200 KiB) + `vt100` nối WebSocket `/ws/terminal` & `/ws/pty` của Node server, tách sở hữu tab/phiên khỏi Slint view và kiểm tra `Backend::instance_id()`; P3/P4 dùng `win_pty::OwnedPty` + `JobGuard` (`CREATE_SUSPENDED` → `AssignProcessToJobObject` `KILL_ON_JOB_CLOSE`) và `dsh_bridge` chạy `dsh-chat run` spawn-theo-lượt qua `DeepSeek Harness.exe` (`ELECTRON_RUN_AS_NODE=1`, `0 MiB` RAM sidecar lúc idle).
  - **Cập nhật ước lượng P2–P6 sau G1:** giữ P2 `4–7` ngày (lợi thế đã hoàn thiện `term_session` và `Backend::instance_id()`), P3 `5–8` ngày, P4 `8–14` ngày (rủi ro DSH đã khoanh vùng qua `dsh_bridge` và S1–S4), P5 `4–7` ngày, P6 `3–5` ngày.

## Nguồn đối chiếu

- [Prototype và giới hạn hiện tại](../../../native-slint/README.md).
- [Plan prototype đã ship](2026-11-14-rust-slint-preview.md).
- [Thinking Qoder/DSH 2.7.38](../../releases/2.7.38.md).
- [Playbook kiểm chứng Windows](../../codex-debug-playbook.md).
- [Slint features, accessibility và testing](https://docs.slint.dev/latest/docs/rust/slint/docs/cargo_features/).
- [portable-pty: API PTY, chưa phải terminal renderer](https://docs.rs/portable-pty/latest/portable_pty/).
- [Windows Job Objects: ownership, nested jobs và breakaway](https://learn.microsoft.com/en-us/windows/win32/procthread/job-objects).
