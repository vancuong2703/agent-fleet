# Thiết kế UI: AgyAccountManager (AGY Cockpit — WebView2)

**Ngày:** 23/11/2026 (bản 2.7.64). **Áp dụng cho:** `tools/AgyAccountManager` (`ui/index.html`, `ui/styles.css`, `ui/app.js`, `MainForm.cs`, `OAuthLoginSession.cs`, `UiPreferences.cs`, `AppIconHelper.cs`).
**Mục tiêu:** Giao diện tối mật độ cao kiểu `cockpit-tools` / Linear (có chuyển Sáng/Tối tức thì), tách hẳn phần trình bày lên **Microsoft Edge WebView2** nhúng trong file đơn `AgyAccountManager.exe`, giữ nguyên lõi C# (`AccountProvisioner`, `RegistryStore`, `AgyBridge`) gọi chính thức `agy -p /usage --output-format json`.

## 1. Vì sao thay thế WinForms GDI+ bằng WebView2 Dark Cockpit

1. **Khử hoàn toàn dấu hiệu "AI Slop" & rối mắt:**
   - Gỡ bỏ nền gradient xanh, thẻ đổ bóng nặng, viền lặp, ô đổi tên lộ thiên và hàng loạt viên thuốc / nút bước đã xong (`User OK`, `AGY OK`, `1. Tạo User`… khi tài khoản đã sẵn sàng).
   - Thay bằng phân tầng bề mặt xám pha sắc **Zinc** (`Canvas` → `Surface` → `Sub-surface` → `Elevated Popover`) kèm ánh viền mảnh 1px ở mép trên (`top bevel`), ưu tiên tối đa diện tích cho **hạn mức từng nhóm model (Gemini, Claude & GPT) và giờ hồi đếm ngược**.
2. **Mượt 120 FPS & không cần Node/port:**
   - Toàn bộ `index.html`, `styles.css`, `app.js` được đóng gói thành `EmbeddedResource` trong `AgyAccountManager.exe`, giải nén vào thư mục cache cục bộ rồi phục vụ qua `SetVirtualHostNameToFolderMapping("agy-manager.local", ...)`.
   - Giao tiếp giữa Web UI và lõi C# qua `window.chrome.webview.postMessage` (chặn mọi origin ngoài `https://agy-manager.local`).

## 2. Hệ thống Token & Chủ đề Sáng / Tối

Tùy chọn giao diện (`theme`, `viewMode`, `sortBy`) và vị trí cửa sổ được lưu bền vào `%LOCALAPPDATA%\agy-accounts\ui-prefs.json` (UTF-8 không BOM), đồng bộ trực tiếp thanh tiêu đề Windows 11 qua `DwmSetWindowAttribute` (`20` và `35`).

| Token | Dark Cockpit (mặc định) | Light Minimal | Dùng cho |
|---|---|---|---|
| `--bg-canvas` | `#09090b` | `#fafafa` | Nền toàn cửa sổ |
| `--bg-surface` | `#111114` | `#ffffff` | Thẻ tài khoản, bảng dữ liệu |
| `--bg-sub` | `#18181b` | `#f4f4f5` | Ô nhập, nút Secondary, hộp trạng thái |
| `--bg-hover` | `#202025` | `#e4e4e7` | Hover nút, menu item |
| `--bg-elevated` | `#1c1c21` | `#ffffff` | Popover, modal |
| `--border-subtle` | `rgba(255,255,255,0.08)` | `rgba(9,9,11,0.09)` | Viền thẻ và đường kẻ phân tách |
| `--text-primary` / `--text-muted` | `#f4f4f5` / `#a1a1aa` | `#09090b` / `#52525b` | Chữ chính / meta (đạt WCAG AA ≥ 4.5:1) |
| `--cta-bg` / `--cta-fg` | `#f4f4f5` / `#09090b` | `#18181b` / `#fafafa` | Nút Primary đơn sắc (không gradient) |
| `--ok` / `--warn` / `--bad` | `#10b981` / `#f59e0b` / `#f43f5e` | `#10b981` / `#d97706` / `#e11d48` | Chấm trạng thái & thanh quota mảnh `4px` |

- **Typography:** `'Segoe UI Variable Text', 'Inter', 'Segoe UI'`; ID tài khoản, đường dẫn và số liệu (`%`, giờ hồi, bộ đếm) dùng `'Cascadia Mono', 'JetBrains Mono', Consolas` kèm `font-variant-numeric: tabular-nums`.

## 3. Bố cục & 7 trạng thái thành phần

- **Topbar (`52px`, sticky):** Trái là logo + `AGY Cockpit` + bộ đếm tài khoản; giữa là ô chọn thư mục dự án (combo nhập/chọn lịch sử gần đây + nút `Chọn…` dùng chung cho mọi thẻ); phải là nút chuyển **Lưới / Bảng**, **Sắp xếp (Mặc định / Quota ↓)**, **Ẩn danh**, **Hướng dẫn**, **Đổi Sáng/Tối**, **Kiểm tra tất cả** (hiển thị tiến độ `done/total`), **`+ Thêm`**.
- **Dải tóm tắt (`38px`):** `Sẵn sàng X/Y` · `Nên dùng` (bấm để mở ngay AGY có quota cao nhất) · `Hồi sớm nhất` · Bộ lọc nhanh (`Tất cả`, `Sẵn sàng`, `Chưa xong`).
- **Chế độ Lưới (`grid`):** Tự chia **3 cột** (`≥ 1181px`), **2 cột** (`781–1180px`), **1 cột** (`≤ 780px`), nhìn trọn 6+ tài khoản cùng lúc trên cửa sổ mặc định (`1360×860`). Mỗi thẻ hiển thị:
  1. Đầu thẻ: chấm màu + ID (`agy`, `agy2`…) + tên hiển thị + badge chỉ hiện khi cần chú ý + nút menu `···` (Đổi tên, Đăng nhập lại, Mở CMD, Copy User/Path, Cài lại shim, Gỡ).
  2. Thân thẻ (đủ 7 trạng thái, không giật layout):
     - *Ready:* Hiển thị từng nhóm (`Gemini`, `Claude & GPT`, …) với hai dòng `5h` và `Tuần` gồm thanh `4px`, `%`, và thời gian hồi live (`Đầy`, `3g 42p · 12:28`, `5n 13g · 28/11 21:46`, `Đã đến giờ hồi`) tự đếm ngược mỗi 30 giây bằng JS.
     - *Checking:* Loading Skeleton mô phỏng đúng chiều cao 4 dòng.
     - *Idle / AuthRequired / SetupIncomplete / Error:* Khung thông báo rõ ràng kèm 1 CTA tiếp theo duy nhất (`Kiểm tra ngay`, `3. Đăng nhập ngay`, `1. Tạo User Windows` / `2. Cài shim AGY`, `Thử lại`).
     - *Empty State:* Khi lọc không có kết quả kèm nút đặt lại bộ lọc.
  3. Chân thẻ: `Windows user` bên trái, nút `Kiểm tra` và `Mở AGY` bên phải.
- **Chế độ Bảng (`table`):** Hiển thị song song cột `Gemini (5h / Tuần)`, `Claude & GPT (5h / Tuần)` và `Hồi sớm nhất` căn lưới `tabular-nums` thẳng hàng dọc.
- **Modal tích hợp:** Đăng nhập Google OAuth 3 bước (`OAuthLoginSession`), Hướng dẫn cho Agent (`AgentUsageGuide`), Đổi tên hiển thị, Xác nhận gỡ tài khoản, Toast góc dưới phải.

## 4. Quy chuẩn Motion & Trợ năng (Craft Audit)

- Không dùng `transition: all`; chỉ animate `background-color`, `border-color`, `color`, `transform`, `opacity` (kèm micro-press `active: scale(0.98)` và `@media (prefers-reduced-motion: reduce)`).
- Mọi nút dùng `<button type="button">` kèm `aria-label` đầy đủ cho nút chỉ có icon; không dùng `outline: none` mồ côi (`:focus-visible` rõ nét).
- Mục tiêu kiểm định tự động `web-design-craft/scripts/ui_linter.py` đạt **100/100**.
