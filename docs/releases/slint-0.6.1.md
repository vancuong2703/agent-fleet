# Agent Fleet Slint 0.6.1 — Tinh chỉnh Dashboard, Căn đều 5 thẻ Agent CLI & Sửa UI trang Công việc (17/11/2026)

Bản vá UI **`AgentFleetSlint-0.6.1`** xử lý trực tiếp 3 phản hồi giao diện và điều hướng trên bản Slint `0.6.0`, đồng thời đóng gói lại tại `dist/AgentFleetSlint-0.6.1/` và `dist/AgentFleetSlint-0.6.1-win-x64.zip`.

## 1. Các thay đổi chính

- **Bảng điều khiển (`native-slint/ui/dashboard_panel.slint`):**
  - Bỏ hoàn toàn khối tiêu đề thừa (`KHÔNG GIAN AI` / `BẢNG ĐIỀU KHIỂN` / `Tổng quan Fleet · Hạn mức agent · Việc đang chạy · Xu hướng token`), thay bằng dải thao tác gọn chỉ giữ nút `Làm mới` (`Refresh`) căn phải.
  - Chuẩn hoá kích thước ngang/dọc đồng đều cho mọi hàng thẻ (`quota-row` 5 thẻ `DashQuotaTile`, `row2` 3 thẻ `DashTodayCard` / `DashRunningCard` / `DashTokensCard`, `row3` 3 thẻ `DashPerfCard` / `DashRecentCard` / `DashAttentionCard`) bằng `min-width: 0px; preferred-width: 0px; horizontal-stretch: 1; vertical-stretch: 1;` trong hàng ngang và giữ `vertical-stretch: 0` khi xếp dọc ở độ rộng hẹp.
- **5 thẻ Agent CLI (`native-slint/ui/agents_panel.slint`):**
  - Căn đều cả chiều rộng lẫn chiều cao 5 cột (`Codex`, `Qoder CLI`, `Antigravity (AGY)`, `OpenCode`, `DeepSeek Harness`) trong hàng `cards-row` (`viewport-width >= 1180px`), loại bỏ tình trạng thẻ dài/rộng không đều.
  - Chuẩn hoá chiều cao các dải bên trong `AgentCard` (header tối thiểu `64px` ở chế độ 5 cột và `50px` / `26px` khi xếp dọc `< 1180px`, banner model `28px`, hàng hero quota `30px`, khối 3 chỉ số `44px`, thẻ `CÔNG VIỆC GẦN NHẤT` tối thiểu `60px`, hàng chân trang + nút `Kiểm tra` / `Chi tiết →` thẳng hàng).
- **Trang Công việc & Thanh tiêu đề (`native-slint/ui/jobs_panel.slint`, `native-slint/ui/app.slint`, `native-slint/src/main.rs`):**
  - Sửa thanh tiêu đề trên (`app.slint`) bị kẹt chữ `TERMINAL` bằng biểu thức reactive trực tiếp từ `root.active-page` và siết `changed active-page` / `changed show-terminal` để không ghi đè nhầm trang đang chọn.
  - Thiết kế lại phần điều khiển trên của `JobsPanel`: thanh hành động rõ ràng (`Danh sách công việc` + huy hiệu số lượng + `+ Giao việc`, `+ Tạo đợt`, `Làm mới`), ô tìm kiếm cố định `height: 32px; vertical-stretch: 0;` (hết lỗi kéo giãn dọc khi danh sách rỗng), lưới chip trạng thái 2×3 (`StatusFilterChip`) hiển thị đủ 6 trạng thái không cần thanh cuộn ngang, và bộ chọn `Đợt:` dạng popover cuộn dọc (`Mọi đợt` / tên đợt + nút `Nhóm đợt`) thay cho dải cuộn ngang cắt chữ.
  - Thêm `alignment: start;` cho danh sách trong `jobs-scroll` để thẻ công việc không bị kéo dãn khi chỉ có 1 việc.
  - Sửa logic mặc định chọn đợt trong `main.rs` (`initial_plan_selection` và `reconcile_plan_selection`): khi chưa lưu đợt chọn trước đó hoặc đợt cũ không còn tồn tại, mặc định hiển thị `Mọi đợt` (`all_plans_selected = true`, `selected_plan_idx = -1`) thay vì tự chọn `plans[0]` rỗng gây hiểu nhầm `0/254 việc`, kèm thông báo `Đợt này chưa có công việc` + nút `Xem mọi đợt` trong `EmptyState`.

## 2. Kiểm chứng & Đóng gói (`0.6.1`)

| Thành phần đóng gói | Kích thước (bytes) |
| --- | ---: |
| `dist/AgentFleetSlint-0.6.1/AgentFleetSlint.exe` | `46,262,784` |
| `dist/AgentFleetSlint-0.6.1/agent-fleet-core.exe` | `7,211,520` |
| `dist/AgentFleetSlint-0.6.1/fleet.exe` | `3,510,784` |
| `dist/AgentFleetSlint-0.6.1-win-x64.zip` | `19,953,054` |

- **Rust unit & integration tests (`scripts/slint-preview.ps1 -Action test`, `CARGO_TARGET_DIR=.tmp\rust-target`):** **`355 passed, 0 failed`** (`247` `src/lib.rs`, `2` `src/bin/agent_fleet_core.rs`, `93` `src/main.rs` gồm `default_plan_selection_defaults_to_all_plans_and_falls_back_when_missing`, `13` `src/bin/fleet.rs`).
- **Smoke & 57 ảnh PNG trên binary đóng gói (`dist/AgentFleetSlint-0.6.1/AgentFleetSlint.exe`):**
  - `.\dist\AgentFleetSlint-0.6.1\AgentFleetSlint.exe --local-pty-smoke | Out-String`: `LOCAL CONPTY SMOKE OK: child+grandchild killed, UTF-8/ANSI/resize verified`.
  - `npx tsx scripts/slint-smoke.mts dist/AgentFleetSlint-0.6.1/AgentFleetSlint.exe`: PASS (`CONNECTION HISTORY OK`, `SMOKE OK: 1 jobs; selected log 54 bytes`, `TERMINAL SMOKE OK`, `FLEET CLI SMOKE OK`, `GUI CAPTURE OK: 57 PNGs rendered`, `GUI SHUTDOWN OK`, `SESSION CLEANUP OK`), đã kiểm tra trực quan các ảnh `1440×900`, `768×1024`, `375×812`.
- **Kiểm tra TypeScript & Release:** `npx tsc --noEmit` (exit `0`), `npx vitest run test/release.test.ts` (`4/4` tests pass).
