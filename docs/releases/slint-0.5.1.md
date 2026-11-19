# Agent Fleet Slint 0.5.1 — Bố cục giao diện chuẩn 2.7.45 & Lịch sử Leader kết nối

Ngày phát hành: **16/11/2026**
Gói phân phối: `dist/AgentFleetSlint-0.5.1` & `dist/AgentFleetSlint-0.5.1-win-x64.zip`

## 1. Tóm tắt thay đổi

### 1.1. Bố cục giao diện Slint tương đồng `AgentFleet-2.7.45` (8 trang + Settings Modal)
- **Sidebar điều hướng cố định bên trái (`native-slint/ui/app.slint`):**
  - Logo `AF Agent Fleet`, 8 mục điều hướng chính (`Dashboard / Bảng điều khiển`, `Agent CLI`, `Terminal`, `Jobs / Công việc`, `Evaluate / Đánh giá`, `Resources & Usage / Tài nguyên & Sử dụng`, `Connected Tools / Công cụ kết nối`, vạch phân cách, `Leader Guide / Hướng dẫn Leader`).
  - Khối **Hardware / Phần cứng** cố định góc dưới trái hiển thị thanh tiến trình thực tế `CPU`, `RAM` (`App + Agent`), `GPU` cùng dòng phiên bản `SLINT · v0.5.1` và chấm trạng thái kết nối.
  - Tự động thu gọn thành thanh công cụ kèm ngăn kéo điều hướng (drawer) trên màn hình hẹp (`< 960px`, hỗ trợ tới `375×812`).
- **Trang mặc định & Hộp thoại Cài đặt (`Settings Modal`):**
  - Mở mặc định tại trang **`dashboard`** (thay vì `jobs`), hỗ trợ cờ CLI `--page dashboard|agents|terminal|jobs|eval|usage|connections|guide|settings`.
  - Nút `Cài đặt / Settings` góc trên phải mở hộp thoại modal giữa màn hình (`native-slint/ui/settings_panel.slint`) với nút đóng `✕`, chuyển ngôn ngữ `Tiếng Việt / English`, bật/tắt khối `Hardware Sidebar`, chọn `Theme` (`Light/Dark/System`), `Surface` (`Plain/Warm paper`), `Text size`, `Motion`, `Font` và thẻ `Kết nối & Chẩn đoán`.
- **Thiết kế lại toàn bộ 8 trang chuyên biệt:**
  - **Dashboard (`ui/dashboard_panel.slint`):** 5 thẻ hạn mức CLI ngang ở hàng đầu; hàng giữa gồm `Hôm nay` (6 ô chỉ số + thanh tiến độ), `Đang chạy` và biểu đồ cột `Token theo ngày (7 ngày gần nhất)`; hàng dưới gồm `Hiệu suất 7 ngày theo Agent`, `Việc gần đây` và `Cần chú ý`.
  - **Agent CLI (`ui/agents_panel.slint`):** Tách riêng 5 cột thẻ công cụ (`Codex`, `Qoder CLI`, `Antigravity CLI`, `OpenCode`, `DeepSeek Harness`) kèm nút `Kiểm tra tất cả`, thống kê 7 ngày, tác vụ gần nhất và modal xem/ghim/ẩn danh mục model (`Details →`).
  - **Terminal (`ui/terminal_panel.slint`):** Khung khởi chạy phiên CLI chọn thư mục/đợt & cả 5 agent, dải tab đa phiên, màn hình ANSI ConPTY bên trái và cột thông tin `Phiên` (`Agent`, `Thư mục`, `Model`, `Bắt đầu`, `Trạng thái`) + `Lệnh nhanh` bên phải.
  - **Jobs (`ui/jobs_panel.slint`, `ui/job_detail.slint`):** Thanh lọc trạng thái & đợt có cuộn ngang, nút nhóm theo đợt (`Group by batch`), thẻ tác vụ hiển thị giờ tạo, thời lượng, diff `+add / -del` và khung chi tiết `Nhật ký` / `Thay đổi` / `Đánh giá` bên phải.
  - **Evaluate (`ui/eval_panel.slint`):** Bố cục 2 cột gồm `Bảng xếp hạng model` bên trái và cột `Điểm Benchmark` + biểu đồ ngang `Tốc độ (tok/s)` bên phải, kèm ngăn kéo chỉnh bảng giá và thêm điểm benchmark.
  - **Resources & Usage (`ui/usage_panel.slint`):** Thanh tỷ giá VND/USD, 4 thẻ KPI có viền màu đặc trưng (`Input`, `Cache`, `Output`, `Giá trị thị trường`), biểu đồ cột 3 thanh mỗi ngày cạnh bảng `Chia theo Agent`, mục mở rộng `Phân tích chi tiết theo model`, 3 thẻ KPI hàng dưới (`Credit Qoder`, `Lượt chạy`, `Thời lượng TB`) và mục mở rộng đo đạc phần cứng.
  - **Connected Tools (`ui/connections_panel.slint`) & Leader Guide (`ui/guide_panel.slint`):** Tách thành 2 trang độc lập trên sidebar; `Leader Guide` hiển thị 3 bước hướng dẫn, thông tin máy chủ hiện tại và nội dung markdown bàn giao cho Leader.

### 1.2. Lịch sử Leader kết nối bền vững (`Lịch sử leader kết nối`)
- **Lưu trữ bền vững (`connection-history.json`):**
  - Mở rộng `CorePaths::connection_history()` (`native-slint/src/core/mod.rs`) và `ConnectionRegistry` (`native-slint/src/core/observability.rs`) lưu tối đa 200 phiên kết nối vào `<data_dir>/connection-history.json` (ghi nguyên tử qua `.tmp` → `rename`, giữ nguyên 100% schema SQLite 7 bảng của `contract-v1.json`).
  - Tự động suy luận **`projectName`** (`resolve_project_name`) từ `x-fleet-cwd` đối chiếu với danh sách `Plan.repo_path` (bao gồm cả đường dẫn worktree `<data_dir>/worktrees/<repo>/<task>`) hoặc fallback về tên thư mục gốc của dự án.
  - Gom nhóm thông minh theo phiên `(instanceId, toolId, cwd)`: các lệnh CLI `fleet.exe` liên tiếp từ cùng một cửa sổ Leader trong vòng 30 phút (khi PID ngắn hạn trước đó đã kết thúc) tự động cộng dồn `requestCount`, cập nhật `pid`, `lastCommand`, `lastSeenAt` mà không sinh dòng rác; tự tách bản ghi lịch sử mới khi đổi project, quá 30 phút nghỉ, chạy song song 2 PID cùng sống hoặc khởi động lại server instance.
- **API & Giao diện `Connected Tools`:**
  - Bổ sung `GET /api/connections/history` (hỗ trợ `?limit=1..200`), `DELETE /api/connections/history` (xoá lịch sử) trong `native-slint/src/core/http_server.rs` và `Backend` client (`native-slint/src/backend.rs`, tự động fallback rỗng an toàn nếu gặp HTTP `404` từ server cũ).
  - Bổ sung bảng **Lịch sử leader kết nối** trên trang `Connected Tools` (`connections_panel.slint`) kèm bộ lọc theo công cụ (`Tất cả`, `Antigravity`, `Codex`, `Qoder`, `OpenCode`, `DSH`, `PowerShell`) và nút `Xoá lịch sử`, hiển thị rõ: **Thời gian kết nối & gọi gần nhất**, **Leader**, **PID**, **Số lệnh (requests)**, **Project & Thư mục + lệnh gần nhất**, và **Trạng thái (`ACTIVE` / `PAST`)**.

## 2. Kích thước gói & Kiểm chứng

| Tệp phân phối | Kích thước (bytes) |
| --- | ---: |
| `dist/AgentFleetSlint-0.5.1/AgentFleetSlint.exe` | `45.394.432` |
| `dist/AgentFleetSlint-0.5.1/agent-fleet-core.exe` | `6.646.272` |
| `dist/AgentFleetSlint-0.5.1/fleet.exe` | `2.831.872` |
| `dist/AgentFleetSlint-0.5.1-win-x64.zip` | `19.348.272` |

- **Rust unit & integration tests (`scripts/slint-preview.ps1 -Action test`):** **335 passed, 0 failed** (`240` `agent_fleet_core` + `84` `agent-fleet-slint` + `11` `fleet`).
- **Local ConPTY & Job Object smoke (`--local-pty-smoke`):** PASS (`child+grandchild killed, UTF-8/ANSI/resize verified`).
- **End-to-end GUI & Connection History smoke (`scripts/slint-smoke.mts`):** PASS (`CONNECTION HISTORY OK: recorded project=agent-fleet-upgrade, survived restart, cleared on DELETE`; kết xuất và kiểm tra trực quan **39 ảnh PNG** qua 8 trang + Settings ở `1440×900` và `375×812` Light/Dark/Warm).
- **Dual-backend wire contracts (`test/renew/contract.test.ts`, `test/renew/contract-v2.test.ts`) & TypeScript (`npx tsc --noEmit`):** **7/7 contract tests PASS**, `tsc --noEmit` PASS.
