# Check AGY không mở PTY

Trạng thái: **Đã triển khai trong 2.7.31**. [Release note](../../releases/2.7.31.md).

**Đính chính trong 2.7.32:** [Release note](../../releases/2.7.32.md). Báo cáo print thật của 1.5.8 dùng TSV; parser cũ chỉ đọc TUI nên mất cả quota và credits. Đã bổ sung fixture thật, giữ đủ 5 hạn mức và credits 0, báo lỗi CHECK thay vì ready khi report thất bại. Deadline ngoài nay là 20 giây/lệnh vì cold startup đo được 8–10 giây. Probe thật đã đọc được đủ dữ liệu trong 12.374 giây. Cửa sổ cmd người dùng báo khi CHECK riêng AGY vẫn **chưa tái hiện được**, dù đã bấm lại trên Desktop và theo dõi cửa sổ native; không coi đây là bằng chứng đã hết cmd ở mọi lượt.

## Phản hồi và kiểm tra

- Người dùng vẫn thấy cửa sổ terminal sau 2.7.30. Bản trước chỉ xác nhận nhánh đóng ConPTY không gọi console-list helper; chưa chứng minh được toàn bộ luồng khởi động AGY trên Desktop người dùng.
- AGY hiện cài là 1.5.8. `--version` khoảng 0,15–0,19 giây; `help usage/credits/status` báo không có các subcommand này.
- Kiểm tra symbol của binary cài thật có `printmode.usageReport`, `creditsReport`, `leadingSupportedCommand` và `runCommand`. Chuyển sang các báo cáo local print, không dùng prompt mô hình tự do.
- Theo dõi cửa sổ native qua EnumWindows trong phiên kiểm tra không thấy cửa sổ mới, kể cả luồng cũ. Do đó không khẳng định đã tái hiện cửa sổ cụ thể trên Desktop người dùng.

## Đã làm

- Dashboard AGY dùng `-p /usage --output-format text --print-timeout 5s`, sau đó `/credits`; chạy hidden, stdin đóng, cwd riêng rỗng, timeout ngoài 6 giây mỗi báo cáo.
- Nhánh `terminalStatus('agy')` mà quota sampler dùng cũng chuyển sang print; xóa nhánh đi `/help` → `/usage` → `/credits` qua PTY. Không có PTY fallback cho AGY check hoặc sampling.
- Khi AGY yêu cầu đăng nhập, dừng tiến trình ngay, báo `needs-login`, bỏ URL OAuth và không chạy tiếp báo cáo credits/model discovery. Không lưu lại URL đăng nhập trong dữ liệu check.
- Với CLI trước 1.5.8, trả quota chưa rõ kèm lý do thay vì mở terminal hoặc gửi slash text cho bản chưa kiểm chứng.

## Kết quả

- Native 1.5.8 ở môi trường thiếu phiên đăng nhập: check mới trả `needs-login` trong 368 ms; luồng cũ cùng môi trường chờ 20.032 giây. Đây là số đo nhánh thiếu đăng nhập, chưa phải tốc độ quota khi đã đăng nhập.
- 97 test liên quan đạt: lệnh/cwd/ẩn cửa sổ/EOF, không mở PTY ở Dashboard lẫn sampler, xử lý auth, không lộ OAuth và tương thích parser/quota/Qoder.
- Không xác minh được quota/credit thật của tài khoản trong môi trường agent. Toàn bộ E2E browser chưa có bằng chứng đạt; xem release note về các kiểm tra cuối.
