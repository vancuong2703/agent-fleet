# Agent Fleet Slint 0.6.6 — Đạt độ tương đồng 90%–100% bố cục Desktop 2.7.45 (18/11/2026)

Bản phát hành **`AgentFleetSlint-0.6.6`** hoàn thành mục tiêu tái thiết kế toàn bộ 8 màn hình và hộp thoại Cài đặt của bản Rust + Slint để đạt độ tương đồng 90%–100% về bố cục, tỷ lệ và trải nghiệm so với bản Desktop 2.7.45 theo yêu cầu của người dùng, đóng gói hoàn chỉnh tại `dist/AgentFleetSlint-0.6.6/` và `dist/AgentFleetSlint-0.6.6-win-x64.zip`.

## 1. Các cải tiến và chuẩn hóa giao diện

- **Hộp thoại Cài đặt không cuộn (`SettingsPanel` — zero-scroll ~452px):**
  - Tinh chỉnh chính xác theo ảnh tham chiếu `media_1794979405634_3699e90d.png`: bề rộng cố định ~452px, chiều cao vừa khít ~610px không xuất hiện thanh cuộn trên mọi độ phân giải tiêu chuẩn.
  - Tổ chức thành 6 thẻ cấu hình `surface-2` bo góc chuẩn: `LANGUAGE` (EN / VI), `HARDWARE` (toggle icon chip), `THEME` (System / Light / Dark / System), `LIGHT SURFACE` (White default / Warm paper với icon preview thu nhỏ), `FONT` (Segoe UI / Inter / Bricolage kèm ô mẫu chữ tiếng Việt rõ dấu), `TEXT SIZE` (Standard 15px / Comfortable 16px), `MOTION` (System / Reduced / Off).
  - Thẻ chân trang độc lập `Reset to default` với icon vector khôi phục cài đặt mặc định một chạm.

- **Màn hình Agent CLI (`AgentsPanel` — 5 thẻ đồng đều, DonutGauge & SVG thật):**
  - Khớp ảnh tham chiếu `media_1794979446325_66107892.jpg`: 5 thẻ công cụ (`Codex`, `Qoder`, `Antigravity CLI`, `OpenCode`, `DeepSeek Harness`) chia đều bề ngang, đồng nhất chiều cao.
  - Sử dụng 9 asset logo vector SVG thật trong `ui/assets/agents/`, tự động đảo màu theo theme Sáng/Tối.
  - **Codex:** Cặp đồng hồ tròn `DonutGauge` (5h và tuần) hiển thị % còn lại kèm mốc reset giờ/ngày (`17-11`, `21-11`).
  - **Antigravity CLI:** Ma trận hạn mức đa model (`Multi-Model Quota Matrix`) với vòng tròn donut thu nhỏ cho từng nhóm Gemini, Claude & GPT, Argon.
  - **Qoder & OpenCode:** Thanh phân đoạn `SegmentedBar` (20 vạch năng lượng / 16 vạch harbour pool) kèm bảng giá và hệ số tiêu thụ.

- **Màn hình Chi tiết Công cụ (`ToolDetail` — 2 cột 65/35):**
  - Khớp ảnh tham chiếu `media_1794979496355_c98cc174.png`: Bố cục 2 cột toàn trang với tỷ lệ 65% bên trái / 35% bên phải.
  - Cột trái: Khối đồng hồ donut lớn `Quota by Window / Model` và bảng `Models & Multipliers` kèm ô tìm kiếm, bộ lọc trạng thái (Đang dùng, Ẩn, Tất cả) và danh sách model chi tiết.
  - Cột phải: Thẻ `Plan & Account` hiển thị gói tài khoản, thẻ `Actions` với nút mở CLI và sao chép đường dẫn, cùng thẻ `Latest Check` hiển thị kết quả kiểm tra gần nhất.
  - Hỗ trợ cờ `--detail-agent <id>` để mở thẳng trang chi tiết công cụ từ dòng lệnh.

- **Màn hình Terminal tương tác (`TerminalPanel` — Launcher thẻ phóng 5 agent):**
  - Khớp ảnh tham chiếu `media_1794979499684_a334c772.png`: Huy hiệu thông báo trạng thái `READY · PICK AN AGENT BELOW TO LAUNCH`.
  - Thẻ `START A CLI SESSION` trang bị 5 nút phóng phiên với logo SVG thật, không để lại khoảng trống màu đen thô ráp khi chưa có phiên nào chạy.
  - Cột bên phải hiển thị bảng thông số `SESSION` chi tiết (agent, working dir, model, thời gian bắt đầu, trạng thái) và danh mục `COMMANDS`.

- **Màn hình Công việc (`JobsPanel` & `JobDetailPanel` — Nhóm theo đợt & Nhật ký 3 cột):**
  - Khớp ảnh tham chiếu `media_1794979505847_594e25cf.jpg`: Thanh công cụ bộ lọc đầy đủ bề rộng với các nút trạng thái (`ALL`, `REVIEW`, `RUNNING`, `WAITING`, `QUEUED`, `DONE`, `FAILED`), nút `Group by Batch` và ô tìm kiếm việc.
  - Danh sách công việc phân nhóm theo đợt có vạch màu đứng 3px nổi bật, nhãn đợt và thời gian chạy.
  - Khung chi tiết công việc bên phải hiển thị thanh tab gạch chân (`Log`, `Changes`, `Request`, `Tokens`) và khung nhật ký thời gian chia 3 cột (thời gian, loại hành động, nội dung chi tiết).

- **Màn hình Đánh giá (`EvalPanel` — Bảng 9 cột & Biểu đồ Speed tok/s):**
  - Khớp ảnh tham chiếu `media_1794979507471_87b5fe30.jpg`: Bảng xếp hạng 9 cột với đường kẻ tóc mảnh, huy chương thứ hạng số 1 tròn, các nhãn `PROVISIONAL` màu cam dịu.
  - Cột bên phải gồm thẻ `BENCHMARKS` và biểu đồ ngang phân đoạn đo tốc độ sinh token `SPEED (TOK/S)`.

- **Màn hình Tổng quan (`DashboardPanel`):**
  - 5 ô chỉ số trên cùng phân rã chi tiết thời gian 5 giờ và tuần, bố cục tỷ lệ chia hàng 1.6:1:1 chuẩn xác.

- **Thanh tiện ích Topbar & Sidebar:**
  - Thanh topbar thu gọn còn 34px không đường viền kẻ ngang, chỉ giữ nút Cài đặt `⚙ Settings` tinh gọn trên desktop.
  - Sidebar chữ in hoa chuẩn mực, hiển thị thanh phân đoạn đo phần cứng (`Hardware`) kèm phân rã bộ nhớ `App X MB · Agent Y MB`.

## 2. Đóng gói & Kiểm chứng trên `0.6.6`

| Thành phần đóng gói (`dist/AgentFleetSlint-0.6.6`) | Kích thước (bytes) |
| --- | ---: |
| `dist/AgentFleetSlint-0.6.6/AgentFleetSlint.exe` | `60,890,112` |
| `dist/AgentFleetSlint-0.6.6/agent-fleet-core.exe` | `7,393,280` |
| `dist/AgentFleetSlint-0.6.6/fleet.exe` | `3,525,120` |
| `dist/AgentFleetSlint-0.6.6-win-x64.zip` | `23,901,891` |

- **Rust workspace tests (`scripts/slint-preview.ps1 -Action test -Workspace -UseLld`, `CARGO_TARGET_DIR=.tmp\rust-target`):** **`335 passed, 0 failed, 0 ignored`** (`agent_fleet_core` lib `221` + bin `2`, `agent-fleet-slint` bin `99`, `fleet-cli` bin `13`, `fleet-slint-ui` `0`).
- **Local ConPTY smoke (`.\dist\AgentFleetSlint-0.6.6\AgentFleetSlint.exe --local-pty-smoke | Out-String`):** `LOCAL CONPTY SMOKE OK: child+grandchild killed, UTF-8/ANSI/resize verified`.
- **Gate G3 Audit (`npx tsx scripts/renew-g3-check.mts --dist-dir dist/AgentFleetSlint-0.6.6`):** **PASSED** (`cargoAudit: passed`, `packageAudit: passed (71.29 MiB unpacked, 286 deps)`, `cleanRoom: passed`, `uiaProbe: passed (213 UIA controls)`).
- **Smoke & 57 ảnh PNG trên bản đóng gói (`npx tsx scripts/slint-smoke.mts dist/AgentFleetSlint-0.6.6/AgentFleetSlint.exe`):** PASS (`CONNECTION HISTORY OK: recorded project=agent-fleet-upgrade pid=3052 requestCount=2 connectedAt=1794992689045`, `SMOKE OK: 1 jobs; selected log 54 bytes`, `TERMINAL SMOKE OK: ANSI, UTF-8, input, resize, session cleanup`, `FLEET CLI SMOKE OK: connection + plan list + task list JSON verified`, `GUI CAPTURE OK: 57 PNGs rendered`, `GUI SHUTDOWN OK`, `SESSION CLEANUP OK`).
- **TypeScript & Release check (`npx tsc --noEmit`, `npx vitest run test/release.test.ts`):** `tsc --noEmit` exit `0`, `test/release.test.ts` **`4 passed`**.
