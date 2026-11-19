# Agent Fleet Slint 0.6.5 — Tinh chỉnh UI Cài đặt & Thanh tiêu đề (Viên thuốc / Tròn / Bo vuông hợp lý) (18/11/2026)

Bản phát hành **`AgentFleetSlint-0.6.5`** thiết kế lại giao diện hộp thoại **Cài đặt (`SettingsPanel`)** và thanh tiện ích trên đầu ứng dụng (`TopIconButton`), sửa lỗi mất glyph nút đóng `"✕"`, lỗi nhòe icon Cài đặt ở kích thước `14px` và lỗi kẹt vòng xanh focus khi bấm chuột, đồng thời đóng gói lại tại `dist/AgentFleetSlint-0.6.5/` và `dist/AgentFleetSlint-0.6.5-win-x64.zip`.

## 1. Các thay đổi chính

- **Phân cấp hình khối rõ ràng & bố cục lưới 2 cột trong `native-slint/ui/settings_panel.slint`:**
  - **Tròn (`CircleCloseButton` `32×32px` bán kính `16px`, chấm trạng thái `8×8px`, swatch màu `11×11px`):** Nút đóng modal chuyển sang `CircleCloseButton` vẽ vector bằng `NavVectorIcon { icon-id: "close"; }` (thay thế hoàn toàn ký tự `"✕"` bị mất glyph trên Slint software renderer), bổ sung chấm màu tròn ở mục Chủ đề (`#FFFFFF` / `#141C2B` / `#3B5BDB`) & Nền giấy (`#FFFFFF` / `#FAF8F4`), và chấm xanh trạng thái cho từng client đang kết nối.
  - **Viên thuốc (`border-radius: 999px`):** Áp dụng thống nhất cho các nhãn trạng thái (`StatusPill`: `Đã lưu`, `connected`, `Đồng bộ trực tiếp`, `tool-id`), lựa chọn bật/tắt nhanh (`Ngôn ngữ`, `Cột thông số phần cứng` qua `PillChoice`) và cụm nút tiện ích trên topbar (`VI`, `Sáng`, `Cài đặt`).
  - **Vuông bo góc (`16px` khung modal, `14px` thẻ chính, `10px` ô cài đặt & bảng chẩn đoán, `9px` rãnh `SegmentPicker`, `8px` ô xem trước font & nút hành động):** Gom 7 nhóm tuỳ chọn từ danh sách chip dọc rời rạc thành lưới 2 cột cân đối trên desktop/tablet (`two-col: !ThemeTokens.is-compact && root.width >= 540px`), xếp dọc gọn trên mobile (`375px`), kèm rãnh `SegmentPicker` và khung xem trước chữ `"Tiếng Việt rõ dấu — 12.450 token · 98%"`.
  - **Header modal cố định + ranh giới cuộn sạch:** Đưa header (`Cài đặt` + badge icon bánh răng `34×34px` + nút đóng tròn + đường kẻ `1px`) ra khỏi `ScrollView`, đồng thời bo concentric `15px` cho nền header trên vỏ modal `16px` để không còn cạnh vuông nhô ra ở 4 góc (nhất là trên Dark mode), giúp nút `Sao chép lệnh` ở cuối trang không còn bị cắt dở.
- **Sửa icon vector & trạng thái focus ở `native-slint/ui/sidebar.slint` & `native-slint/ui/app.slint`:**
  - `NavVectorIcon` (`native-slint/ui/sidebar.slint`): Bổ sung path `"close"`, thay path `"settings"` 3 thanh trượt dễ bết điểm ảnh ở `14px` bằng icon bánh răng hình học sắc nét, và hạ `stroke-width` xuống `1.5px` cho kích thước `<= 14px`.
  - Xuất `CircleCloseButton` dùng chung cho cả hộp thoại `Cài đặt` và hộp thoại `About` (`native-slint/ui/app.slint`).
  - `TopIconButton` (`native-slint/ui/app.slint`): Chuyển sang dạng viên thuốc (`height: 30px`, `border-radius: 999px`), dùng chung cho cả `VI`/`EN`, `Sáng`/`Tối` và `Cài đặt`, và bỏ gọi `focus.focus()` khi click chuột để không còn vòng viền xanh `2px` kẹt lại sau khi bấm (vẫn giữ focus bằng phím `Tab` và bổ sung đóng modal bằng phím `Escape`).
- **Đồng bộ phiên bản `0.6.5`:**
  - Cập nhật `0.6.4` → `0.6.5` trong `native-slint/Cargo.toml`, `native-slint/crates/{agent-fleet-core,fleet-cli,fleet-slint-ui}/Cargo.toml`, `native-slint/Cargo.lock`, `native-slint/ui/app.slint`, `native-slint/ui/sidebar.slint`, và `native-slint/README.md`.

## 2. Đóng gói & Kiểm chứng trên `0.6.5`

| Thành phần đóng gói (`dist/AgentFleetSlint-0.6.5`) | Kích thước (bytes) |
| --- | ---: |
| `dist/AgentFleetSlint-0.6.5/AgentFleetSlint.exe` | `46,264,320` |
| `dist/AgentFleetSlint-0.6.5/agent-fleet-core.exe` | `7,393,792` |
| `dist/AgentFleetSlint-0.6.5/fleet.exe` | `3,525,120` |
| `dist/AgentFleetSlint-0.6.5-win-x64.zip` | `20,106,163` |

- **Rust workspace tests (`scripts/slint-preview.ps1 -Action test -Workspace -UseLld`, `CARGO_TARGET_DIR=.tmp\rust-target`):** **`325 passed, 0 failed, 0 ignored`** (`agent_fleet_core` lib `221` + bin `2`, `agent-fleet-slint` bin `89`, `fleet-cli` bin `13`, `fleet-slint-ui` `0`).
- **Local ConPTY smoke (`.\dist\AgentFleetSlint-0.6.5\AgentFleetSlint.exe --local-pty-smoke`):** `LOCAL CONPTY SMOKE OK: child+grandchild killed, UTF-8/ANSI/resize verified`.
- **Gate G3 Audit (`npx tsx scripts/renew-g3-check.mts --dist-dir dist/AgentFleetSlint-0.6.5`):** **PASSED** (`cargoAudit: passed`, `packageAudit: passed (57.34 MiB unpacked, 286 deps)`, `cleanRoom: passed`, `uiaProbe: passed (207 UIA controls)`).
- **Smoke & 57 ảnh PNG trên bản đóng gói (`npx tsx scripts/slint-smoke.mts dist/AgentFleetSlint-0.6.5/AgentFleetSlint.exe`):** PASS (`CONNECTION HISTORY OK`, `SMOKE OK: 1 jobs; selected log 54 bytes`, `TERMINAL SMOKE OK`, `FLEET CLI SMOKE OK`, `GUI CAPTURE OK: 57 PNGs rendered`, `GUI SHUTDOWN OK`, `SESSION CLEANUP OK`); đã kiểm tra trực quan các ảnh `settings-1440x900-light/dark/warm`, `dashboard-1440x900-light`, `settings-768x1024-light`, `settings-375x812-light/dark`.
- **TypeScript & Release check (`npx tsc --noEmit`, `npx vitest run test/release.test.ts`):** `tsc --noEmit` exit `0`, `test/release.test.ts` **`4 passed`**.
