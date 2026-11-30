# Thiết kế: Quy đổi % Quota → Token (Codex & AGY), Cải thiện Check Quota/Gói, Token Phiên hoạt động, Lệnh `fleet status`/`fleet models` & Check lúc Khởi động

Ngày: 2026-11-22 · Trạng thái: Đã triển khai trong Desktop **2.7.47** (Phương án A đã hoàn thành)

## 1. Mục tiêu

- **Quy đổi `% quota ↔ token` cho Codex & AGY** và **ước tính token còn lại** từ % quota hiện có, **hoạt động ngay từ mẫu đầu tiên có `Δ% > 0`** (hiển thị nhãn `tạm tính` khi `< 5` mẫu, `ổn định` khi `>= 5` mẫu, ưu tiên mốc `nhập tay` nếu có).
- **Cải thiện cơ chế check quota & gói công cụ:**
  - Codex: lấy `planType` xác minh trực tiếp từ `codex app-server` (`account/rateLimits/read`), cùng trạng thái chạm giới hạn (`ordinaryUsageAllowed`, `rateLimitReachedType`) và lượt reset miễn phí (`rateLimitResetCredits.availableCount`) mà không làm lộ `accountId` / secret IDs; dùng làm nguồn ưu tiên thay vì chỉ giải mã JWT cục bộ ở `auth.json`.
  - AGY: phân tích chuẩn output chế độ print (`1.5.8+`) cho trạng thái đăng nhập (`authenticated` khi có bảng quota hợp lệ và không đòi OAuth), fallback chọn cửa sổ thấp nhất cho `quota.remaining`, nhận tiêu đề gói dạng TSV và link nâng cấp (nếu có); khắc phục cache `AGY_SNAPSHOT_TTL_MS = 60s` khiến các lượt chạy ngắn `< 60s` không ghi nhận được `Δ%` mới.
  - DSH: lấy model mặc định từ profile `headless` (`cordis.patch.yml`) trong bước enrich.
- **Đo số token trên phiên hoạt động hiện tại:** ghi nhận tổng token (IN / Cache / OUT / Reasoning), số lượt chạy và trung bình token/lượt trong phiên mở server Fleet hiện tại (`ObservabilitySnapshot.session`).
- **Lệnh CLI & API cho leader:**
  - `fleet status [--agent <id>] [--refresh] [--json]` (alias `fleet quota`) → `GET /api/status`
  - `fleet models [--agent <id>] [--refresh] [--all] [--json]` → `GET /api/models`
  - Trả về đầy đủ sức khỏe công cụ, gói công cụ, `% quota` còn lại, quy đổi `1% ≈ X token`, token ước tính còn lại, gợi ý `recommendation` (`available`/`low`/`exhausted`...), trạng thái check khởi động và token phiên hiện tại.
- **Check lúc khởi động + Cài đặt:**
  - Chọn **Phương án A (Server chủ trì)**: Lưu `checkOnStartup` (mặc định `true`) qua `GET/PATCH /api/settings` trong `fleet.config.json`. Khi `server/main.ts` khởi động xong HTTP listener, nếu bật `checkOnStartup` (và không bị tắt qua `FLEET_SKIP_STARTUP_CHECK=1`), server chạy nền **song song 1 lần duy nhất** `performCheck` + `listAgentModels(..., { refresh: true })` cho các CLI đã cài (`bin !== null`), đồng thời phát `dashboardUpdated` qua WebSocket để UI và CLI đọc ngay.
  - Nút bật/tắt `#startupCheckToggle` trong modal **Cài đặt** (`AppearanceMenu.tsx`).

## 2. Lựa chọn kiến trúc

- **Phương án A (Đã chọn):** Server chủ trì check khởi động 1 lần khi mở app, lưu `checkOnStartup` tập trung ở `fleet.config.json` (`/api/settings`). Đảm bảo F5 / reload UI không chạy lại, chạy song song nhanh, cả UI lẫn leader gọi `fleet status`/`fleet models` đều có sẵn dữ liệu.
- **Phương án B (Loại bỏ):** UI tự kích hoạt tuần tự sau khi mount; nhược điểm là F5 dễ kích hoạt lặp, chạy tuần tự chậm hơn, và không hoạt động nếu chỉ bật `fleet server` không mở giao diện.
