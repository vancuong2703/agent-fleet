# Agent Fleet Slint 0.6.7 — Gọn bố cục: thẻ không giãn thừa, tiêu đề trang đồng đều (19/11/2026)

Bản **`AgentFleetSlint-0.6.7`** sửa 4 lỗi bố cục người dùng chỉ ra khi xem bản 0.6.6, đóng gói tại `dist/AgentFleetSlint-0.6.7/` và `dist/AgentFleetSlint-0.6.7-win-x64.zip`. Bản này cũng mang theo đợt "không cuộn + chữ lớn" đã ghi trong [ghi chú 19/11](../reviews/2026-11-18-slint-0.6.7-ui-no-scroll-progress.md).

Giao việc qua Fleet (plan `p-2h5i74`). Leader review, gộp và sửa thêm.

| Việc | Agent | Kết quả |
|---|---|---|
| Thẻ Agent CLI giãn hết chiều cao, trống ở giữa | Codex (`t-oasgjf`) | Hàng thẻ không còn giãn theo cửa sổ. 5 thẻ cao bằng thẻ nhiều nội dung nhất, phần thống kê và nút thẳng hàng. Trạng thái "Xem thêm" dùng vùng cuộn cố định 240px. |
| Trang Tài nguyên & Sử dụng có dải trống trên tiêu đề | Codex (`t-kc6l17`), leader dừng sớm vì thiếu RAM | Khung tiêu đề không nhận chiều cao thừa nữa (`max-height: preferred-height`). Hàng điều khiển xuống dòng gọn ở cửa sổ hẹp. |
| Mép trên tiêu đề phải đồng đều giữa các trang | Leader | Thêm token `ThemeTokens.page-pad` (12px khi compact hoặc desktop-fit, 16px khi khác). Áp cho Agent CLI, Usage, Jobs, Đánh giá, trùng công thức Dashboard/Kết nối/Hướng dẫn. Đo trên ảnh: mép trên chữ nhỏ trên tiêu đề ở cùng một y trên cả 7 trang, tại 1440×900, 768×1024 và 375×812. |
| Thẻ công cụ ở "Phiên đang kết nối / gần đây" giãn theo bề ngang | Qoder DeepSeek-Flash (`t-cdxlsv`, hết giờ) | Thẻ tối đa 420px, xếp 2 thẻ một hàng và căn trái; dưới 760px thì một cột. Bản `FlexboxLayout` của Qoder bị đè phần "Lịch sử leader kết nối" ở 375px (Slint 1.18 báo sai chiều cao khi wrap). Leader thay bằng hàng tường minh. |
| Bo góc thẻ Dashboard | OpenCode (`t-sskkr7`, hết giờ) | Thẻ vốn đã bo 14px qua `SurfaceCard`. Thêm `clip: true` để nội dung không tràn góc, ô con trong "Hôm nay" có `clip`, và thanh tiến độ bo đầu 3px. |

## File thay đổi

`native-slint/ui/`: `agents_panel.slint`, `usage_panel.slint`, `connections_panel.slint`, `dashboard_panel.slint`, `jobs_panel.slint`, `eval_panel.slint`, `tokens.slint`, `app.slint` và `sidebar.slint` (version). Version 0.6.7 ở 4 `Cargo.toml` và `Cargo.lock`.

## Kiểm chứng

- Build debug và release qua `scripts/slint-preview.ps1` / `scripts/package-slint.ps1`, dùng một thư mục build chung `.tmp/rust-target`.
- `slint-smoke.mts` cho 7 trang × 1440×900 / 768×1024 / 375×812, cùng ảnh dark 1440×900 cho 4 trang đã sửa. Leader xem ảnh từng trang.
- `npx vitest run test/release.test.ts`, `npx tsc --noEmit`.

## Còn lại, chưa làm

- Trang Đánh giá ở 375px: thẻ "Bảng xếp hạng model" tràn đè lên thẻ "Điểm benchmark". Lỗi này có từ trước, nằm ngoài phạm vi bản này.

## Vận hành

Fleet worktree của repo này giờ dùng chung thư mục build qua `%LOCALAPPDATA%\AgentFleetDesktop\worktrees\agent-fleet-upgrade\.cargo\config.toml` (`target-dir` = `.tmp/rust-target` của repo chính, `jobs = 4`). Cargo khoá thư mục build nên tại một lúc chỉ một job build. Codex chạy trong sandbox không ghi được ra ngoài worktree, nên vẫn tự build riêng. Với task Slint giao cho Codex, nên dặn không build và để leader build.
