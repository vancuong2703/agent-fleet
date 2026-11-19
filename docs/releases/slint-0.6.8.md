# Agent Fleet Slint 0.6.8 — Font Inter nhúng sẵn, khung bo góc, biểu đồ không nhảy, Agent CLI hết cuộn (19/11/2026)

Bản **`AgentFleetSlint-0.6.8`** sửa 4 điểm người dùng chỉ ra khi xem bản 0.6.7. Gói tại `dist/AgentFleetSlint-0.6.8/` và `dist/AgentFleetSlint-0.6.8-win-x64.zip`.

## Thay đổi

- **Font: nhúng Inter / JetBrains Mono / Bricolage Grotesque.**
  - Renderer phần mềm của Slint vẽ Segoe UI hệ thống không có hinting nên chữ bị rỗ, khác hẳn bản web (trình duyệt có ClearType).
  - App nhúng đúng các TTF của web (`web/public/fonts`, kèm giấy phép OFL) vào `native-slint/ui/assets/fonts/`.
  - Chữ thường và tiêu đề dùng Inter, chữ mono dùng JetBrains Mono.
  - Lựa chọn `system` trong `desktop-settings.json` giờ hiển thị bằng Inter trong bản native. Cài đặt chỉ còn 2 nút: Inter và Bricolage. Bản web giữ nguyên cách ánh xạ CSS riêng, file cài đặt dùng chung không đổi.
- **Bo góc khung nội dung chính.**
  - Khung vốn đã có `border-radius: 16px` + `clip`, nhưng renderer phần mềm chỉ cắt theo hình chữ nhật, nên thanh trên cùng màu trắng vẽ đè lên góc bo.
  - Thanh trên cùng giờ tự bo 2 góc trên (15px) và lùi vào 1px, để viền khung vẫn hiện.
  - Cùng lý do đó, `clip: true` trên thẻ ở bản 0.6.7 không có tác dụng cắt góc.
- **Biểu đồ token theo ngày không còn nhảy kích thước.**
  - Ô tóm tắt khi rê chuột đổi độ rộng theo số liệu. Thẻ biểu đồ và thẻ "Chia theo agent" lại chia bề ngang theo độ rộng nội dung, nên rê sang cột khác là cả hàng co giãn.
  - Hai thẻ giờ chia bề ngang cố định 62/38 (`preferred-width: 0`). Ô tóm tắt cũng không thể làm thẻ phình ra nữa (`min-width: 0`, chữ dài thì cắt bằng "…").
  - Trục Y rộng 60px thay vì 48px, để nhãn như "372.3M" không bị cắt.
- **Agent CLI không còn thanh cuộn khi cửa sổ đủ cao (desktop-fit).**
  - Trang hiển thị trực tiếp, các thẻ xếp sát lên trên.
  - Cửa sổ thấp hoặc hẹp thì vẫn dùng `ScrollView`.

## File

- `native-slint/ui/`: `app.slint`, `tokens.slint`, `widgets.slint`, `usage_panel.slint`, `agents_panel.slint`, `settings_panel.slint`, `sidebar.slint`, và `assets/fonts/` (14 TTF + 3 OFL).
- `native-slint/src/preferences.rs`.
- Version ở 4 `Cargo.toml` và `Cargo.lock`.

- **Biểu đồ token (Dashboard + Usage):** ô tóm tắt khi rê chuột chuyển xuống một dòng riêng cao 26px, nằm dưới chú thích. Dòng này có `preferred-width: 0`, chữ quá dài thì cắt bằng "…". Biểu đồ có `max-height: preferred-height` nên không nhận chiều cao thừa. Vùng vẽ ở Dashboard giảm từ 148px xuống 108px, nên nhãn ngày không còn bị cắt (lỗi này có từ 0.6.6).

## Kiểm chứng

- Build và đóng gói release bằng `scripts/package-slint.ps1` (`CARGO_TARGET_DIR=.tmp/rust-target`).
- Ảnh smoke từ chính `dist/AgentFleetSlint-0.6.8/AgentFleetSlint.exe`:
  - Đã kiểm tra: Dashboard, Agent CLI, Usage, Kết nối và Cài đặt ở 1440×900 sáng và tối, cùng 768×1024 và 375×812.
  - Agent CLI không còn thanh cuộn. Góc khung bo tròn. Font Inter và JetBrains Mono hiển thị.
  - Trang Usage giữ tỷ lệ của 0.6.7, dòng tóm tắt đọc đủ, nhãn trục Y không bị cắt.
- `npx vitest run test/release.test.ts`: 4/4. `npx tsc --noEmit`: sạch. Rust `agent-fleet-slint` (release): 104/104 test pass.
- Gate G3: cargoAudit, cleanRoom và uiaProbe (203 điều khiển) đạt. **packageAudit trượt: 95,91 MiB > 80 MiB**. Bản 0.6.7 là 93,55 MiB; font nhúng thêm khoảng 2,4 MiB. Chưa xử lý trong bản này.
