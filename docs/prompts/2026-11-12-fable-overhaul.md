# Prompt cho Fable: nhìn tổng thể và nâng cấp Agent Fleet (sau 2.7.17)

Dán toàn bộ phần dưới đường kẻ cho Fable. Prompt chia thành các giai đoạn và có điểm dừng để xin duyệt. Fable **không** được viết lại toàn bộ trước khi người dùng chọn hướng kiến trúc.

---

Bạn là kiến trúc sư trưởng kiêm leader của dự án **Agent Fleet** (`C:\TOOL\agent-fleet-upgrade`, nhánh `codex/remove-claude-credit`, bản hiện tại **2.7.17**). Nhiệm vụ của bạn: nhìn tổng thể dự án, rồi đề xuất và thực hiện một đợt nâng cấp lớn. Ưu tiên là **giảm bộ nhớ**, hệ thống lại bố cục, quản lý dữ liệu tốt hơn, thống kê đúng phương pháp, có **bộ cài .exe**, và dễ mở rộng về sau.

Bạn **được phép đổi mã nguồn và công nghệ**: viết lại phần nặng bằng Rust hay ngôn ngữ khác, đổi framework UI, bỏ WebView2. Điều kiện: quyết định phải dựa trên **số đo**, và người dùng phải duyệt trước khi làm thay đổi lớn.

## 1. Bối cảnh (đọc kỹ trước khi làm gì)

**Agent Fleet làm gì.** Đây là app Windows để một "leader" (Claude Code, Codex…) giao việc cho nhiều CLI agent chạy song song:
- các agent: Codex, Qoder, Antigravity (agy), OpenCode, DeepSeek Harness (dsh);
- mỗi task chạy trong một git worktree riêng;
- theo dõi log, token, hạn mức, chi phí;
- review diff, merge;
- chấm điểm model.

Leader điều khiển qua CLI `fleet` (`fleet plan create`, `run`, `wait`, `result`, `diff`, `merge`, `review`, `bench`…). Người dùng xem qua app desktop.

**Kiến trúc hiện tại:**
- **Server:** Node.js, Fastify, WebSocket, `node:sqlite`, `@lydell/node-pty`, xterm headless (`server/`, khoảng 54 file).
- **Adapter cho từng agent CLI:** `server/adapters/*`. Mỗi adapter dựng lệnh headless và parse output (JSONL…) thành `FleetEvent`.
- **Web UI:** React 18 + Vite, CSS thuần (`web/`, khoảng 74 file). Các trang: Dashboard, Agent CLI, Terminal, Jobs, Đánh giá, Tài nguyên & Usage, Kết nối, Hướng dẫn leader.
- **Desktop host:** .NET 10 WinForms + WebView2 (`desktop/`). Host tự khởi động server Node đóng gói kèm.
- **Đóng gói:** `scripts/package-desktop.ps1` tạo bản portable `dist/AgentFleet-x.y.z/` kèm zip. Chưa có bộ cài.
- **Hợp đồng dữ liệu chung:** `shared/*.ts`.
- **Test:** vitest khoảng 1000 test, Playwright e2e khoảng 235 test, cộng test release. Có 2 test e2e `dashboard rings and cards fit` fail sẵn từ 2.7.11.

**Số đo đã biết** (từ release notes):
- RAM khi không có job khoảng **845 MB**: WebView2 khoảng 516 MB, host AgentFleet khoảng 172 MB, server Node khoảng 156 MB. Chưa tính RAM của các agent đang chạy.
- Gói portable **152 MB**, zip khoảng 83 MB. Mục tiêu dưới 115 MB **chưa đạt**.

**Đọc trước:**
- `AGENTS.md` (quy tắc repo, quy trình phát hành, lưu ý junction `node_modules`);
- `START_HERE.md`, `README.md`, `docs/README.md` (chỉ mục);
- `docs/agent-cli-guide.md` (cách gọi từng CLI agent, pool key `th-key`/`harbor-key`);
- `docs/releases/2.7.11.md` → `2.7.17.md`;
- `docs/superpowers/plans/` (các plan đã làm, gần nhất là `2026-11-11-eval-speed-cost.md` và `2026-11-12-eval-prices-jobs-groups-ram.md`);
- `docs/reviews/2026-11-11-feedback-2.7.11-slime-run.md` (backlog lỗi còn mở).

**Quy tắc làm việc** (theo CLAUDE.md của người dùng):
- Bạn là **leader**: lập kế hoạch, chia việc, viết brief đầy đủ, ra quyết định thiết kế, rồi **review và kiểm chứng** trước khi báo cáo.
- Giao việc qua Fleet cho các agent rẻ (Qoder Qwen4-Max, OpenCode, DSH) hoặc subagent theo loại việc:
  - `haiku`: tìm kiếm, đọc;
  - `sonnet`: code thường;
  - `opus`: debug khó.
- Phần độc lập thì chạy song song. Hai agent dùng chung kiểu dữ liệu thì leader commit file hợp đồng trước.
- Mỗi lượt Fleet bị giới hạn thời gian, nên brief phải chia nhỏ.

## 2. Mục tiêu (theo thứ tự ưu tiên)

1. **Giảm bộ nhớ và kích thước.**
   - **Mục tiêu đề xuất:** RAM khi không có job ≤ **250 MB** cho toàn app; khởi động nguội dưới 2 giây; gói cài đặt ≤ **60 MB**.
   - Hãy đo lại, rồi chỉnh mục tiêu cho thực tế và giải thích lý do.
   - Phân tích **cái gì đang ăn RAM**: WebView2, Node, cấu trúc dữ liệu giữ trong bộ nhớ, xterm headless cho mỗi terminal, cache, polling…
2. **Chọn công nghệ.** UI dùng của bên nào cũng được, càng cân bằng giữa **đẹp và nhẹ** càng tốt, **không bắt buộc WebView**. So sánh tối thiểu các hướng:
   - **(a) Tauri 2:** core Rust, UI web hiện có. Vẫn dùng WebView2 nhưng bỏ được Node và .NET.
   - **(b) Core Rust + UI native Rust:** Slint, iced, egui…
   - **(c) .NET native:** WinUI 3 hoặc Avalonia, core viết lại bằng C#.
   - **(d) Giữ kiến trúc, chỉ tối ưu sâu:** một tiến trình WebView, lazy-load, giảm polling, bỏ xterm headless khi không dùng…
   
   Với mỗi hướng ghi rõ: RAM đo được trên **prototype thật** (cửa sổ cùng nội dung Dashboard, hoặc một tình huống tương đương), kích thước gói, công sức chuyển đổi, rủi ro, khả năng giữ được terminal tương tác (ConPTY), độ đẹp. Có thể chọn **chuyển dần** (strangler): chuyển core trước, UI sau.
3. **Hệ thống lại bố cục app.**
   - Rà lại điều hướng và thông tin của mọi trang (nhiều trang hiện chồng chéo: Dashboard / Agent CLI / Đánh giá / Tài nguyên).
   - Đề xuất bố cục mới với ít màn hình hơn, mỗi màn một mục đích. Phải vừa khung ở 1280×720, mở rộng mới cuộn.
   - Có wireframe hoặc mockup để duyệt trước khi code.
4. **Quản lý dữ liệu.**
   - Schema có version và migration rõ ràng.
   - Chính sách lưu giữ: log, sự kiện, worktree và bản chụp diff cũ sẽ nén hoặc xoá sau N ngày.
   - Sao lưu/khôi phục; xuất/nhập (JSON, CSV).
   - Giới hạn dung lượng; dọn worktree mồ côi.
   - Tách dữ liệu nóng (đang chạy) khỏi dữ liệu lịch sử.
   - Khoá key, token và đường dẫn nhạy cảm: không ghi ra log, hoặc che đi.
5. **Công thức và phương pháp thống kê.** Chuẩn hoá và ghi tài liệu cho:
   - **Tỉ lệ thành công:** có khoảng tin cậy (Wilson hoặc Bayes Beta) khi số mẫu ít.
   - **Thời gian:** trung vị và p90, không dùng trung bình.
   - **Token/s hiệu dụng:** tách khỏi thời gian chạy tool nếu adapter cho biết.
   - **Chi phí ước tính:** theo bảng giá và chi phí tương đương API.
   - **Điểm xếp hạng tổng hợp:** trọng số, chuẩn hoá, xử lý dữ liệu thiếu.
   - **Xu hướng:** EWMA hoặc trung bình trượt.
   - **Phát hiện bất thường:** model bỗng chậm hay lỗi tăng.
   - **Học giới hạn quota:** đã có ở pool `th-key`/`harbor-key`, xem `~/.dsh/th-key/key-pool-server.mjs`.
   
   Mỗi công thức có định nghĩa, ví dụ số, và unit test.
6. **Tính năng mới đáng làm** (tự đề xuất thêm, kèm lý do):
   - xử lý backlog trong `docs/reviews/…` (Qoder chạy sai model, giới hạn thời gian mỗi lượt, quyền đọc của agy, `fleet list` hiện sai trạng thái…);
   - hàng đợi có ưu tiên;
   - thử lại tự động theo loại lỗi;
   - thông báo hệ thống (toast, tray);
   - chạy nền ở tray;
   - mẫu brief;
   - chấm điểm tự động bằng agent đánh giá.
7. **Bộ cài .exe.**
   - Có cài đặt, gỡ cài đặt, shortcut, **tự cập nhật** (vd Velopack, Inno Setup, WiX/MSIX: so sánh rồi chọn).
   - Giữ dữ liệu người dùng khi nâng bản.
   - Ký số nếu có thể; nếu không thì ghi rõ cảnh báo SmartScreen.
8. **Khả năng mở rộng.**
   - Thêm một agent CLI mới phải dễ: một module adapter, có hợp đồng và bộ test mẫu. Hiện thêm `dsh` phải sửa khoảng 20 file.
   - Plugin hoặc manifest cho agent.
   - API ổn định cho leader (CLI `fleet` và HTTP), có version.
   - Có thể chạy server không cần UI (headless) và có thể từ máy khác (tuỳ chọn).

## 3. Ràng buộc
- **Không làm hỏng luồng của leader:** lệnh `fleet …` và các trường JSON hiện có phải giữ tương thích, hoặc có lớp tương thích kèm hướng dẫn chuyển.
- **Dữ liệu cũ phải giữ được:** database SQLite trong `%LOCALAPPDATA%\AgentFleetDesktop`, `fleet.config.json`, bảng giá, review, bench. Phải có công cụ di chuyển và kiểm chứng trên bản sao.
- **Chỉ nhắm Windows 10/11 x64.** Phải giữ được terminal tương tác (ConPTY) và các adapter hiện có.
- Không đưa key hay token vào log, fixture hay test.
- Mỗi bản phát hành làm theo `AGENTS.md`: tăng version, đóng gói, viết release notes, cập nhật plan và chỉ mục docs.
- Không push hay merge vào `main` khi người dùng chưa yêu cầu.

## 4. Cách làm và điểm dừng
**Giai đoạn 0 — Khảo sát và đo** (không sửa code sản phẩm):
- Đo RAM theo từng tiến trình ở các trạng thái: không có job, 3 job chạy, mở trang Terminal; dùng `Get-Process` hoặc PerfView/ETW nếu cần.
- Đo thời gian khởi động, kích thước gói, số request polling mỗi phút, độ lớn database.
- Lập bản đồ module và phụ thuộc. Tìm mã chết và chỗ trùng lặp.
- Kết quả là `docs/overhaul/00-audit.md`, gồm bảng số đo và 10 nguyên nhân chính ăn bộ nhớ, xếp theo mức ảnh hưởng.

**Giai đoạn 1 — Phương án và prototype:**
- Làm 2–3 prototype nhỏ cho các hướng ở mục 2.2, đo bằng cùng một kịch bản.
- Viết ADR `docs/overhaul/01-architecture-adr.md`: bảng so sánh, khuyến nghị, kế hoạch chuyển dần, rủi ro.
- Kèm bố cục mới `docs/overhaul/02-ux-layout.md` (wireframe hoặc mockup HTML/ảnh).
- **DỪNG, trình người dùng chọn hướng.** Không viết lại lớn trước khi được duyệt.

**Giai đoạn 2 — Lộ trình:**
- `docs/overhaul/03-roadmap.md`: chia thành các bản phát hành nhỏ (2.8.x, 3.0…). Mỗi bản ghi mục tiêu đo được, phạm vi file, chia việc cho agent, tiêu chí hoàn thành.
- Kèm thiết kế dữ liệu (`04-data.md`) và đặc tả công thức thống kê (`05-stats.md`).

**Giai đoạn 3 — Thực hiện theo từng bản:**
- Mỗi bản phải có:
  - code và test;
  - số đo trước/sau (RAM, kích thước, thời gian khởi động);
  - `tsc` và test pass; e2e cho UI;
  - đóng gói và release notes.
- Báo cáo ngắn sau mỗi bản: số đo, rủi ro còn lại, việc tiếp theo.

## 5. Kết quả mong đợi ở lần trả lời đầu tiên
- Tóm tắt hiện trạng sau khi đọc repo (một trang).
- Kế hoạch giai đoạn 0, gồm cách đo và danh sách việc giao cho agent.
- Câu hỏi bạn cần người dùng trả lời, nếu có. Gợi ý: ngân sách thời gian, có chấp nhận đổi sang Rust/Tauri không, có cần chạy trên máy khác không, có chứng thư ký số không.

Sau đó bắt đầu giai đoạn 0 luôn, không cần chờ, vì giai đoạn này chỉ đọc và đo.
