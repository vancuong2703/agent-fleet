# Rust + Slint preview

Ngày: 14/11/2026. Trạng thái: **đã triển khai và đóng gói prototype 0.1.0 trong
đợt 2.7.37**. Chưa chuyển toàn bộ Agent Fleet sang Rust.

## Mục tiêu và thứ tự

1. UI native Slint tách biệt, Jobs/log qua API loopback hiện có.
2. Bộ xử lý ANSI và grid terminal native; PTY/agent adapter vẫn do Node quản lý.
3. Kiểm chứng màu, Unicode, phím, resize, chuyển tab và dọn phiên.
4. Đóng gói EXE thử riêng; desktop C# hiện tại vẫn là bản chính.

## Các quyết định

- Giữ API/SQLite/CLI hiện tại để tránh chuyển runner và UI cùng lúc.
- Không ghi database trực tiếp từ Rust, không chạy hai backend cùng dữ liệu.
- Chỉ HTTP 127.0.0.1, không proxy/redirect, token qua header, không in log.
- Log polling mỗi giây và giới hạn tail 250; terminal qua WebSocket.
- Slint software renderer trước; đo thực tế rồi mới chọn renderer phát hành.
- Dữ liệu minh họa chỉ khi có `--demo`, có nhãn rõ.

## Còn lại trước khi chuyển toàn bộ

- PTY Rust/ConPTY và Windows Job Object; dọn cây tiến trình khi crash.
- Terminal: IME, mouse reporting, chọn vùng/copy trực tiếp, reconnect, throughput.
- Toàn bộ vòng đời Job, diff/review/merge và các trang quota/token/giá.
- Đo RAM/CPU/startup, kiểm tra DPI và đường dẫn tiếng Việt/có khoảng trắng.
- Migration dữ liệu, regression fixture adapter và CLI tương thích.

Hướng dẫn chạy và giới hạn: [native-slint/README.md](../../../native-slint/README.md).

## Kết quả kiểm chứng

- Rust release build thành công; 4 unit tests pass.
- Smoke EXE: Jobs/log HTTP thật, ANSI/UTF-8/input/resize qua WebSocket + ConPTY thật;
  chạy bằng fixture Node cục bộ, không gọi model. Thoát GUI giải phóng đúng phiên.
- UI Automation: nút Terminal, Công việc, chuyển theme và ngôn ngữ hoạt động.
- Ảnh Jobs/Terminal ở 375/768/1440 × sáng/tối; sửa toolbar hẹp và palette widget.
- TypeScript pass; Vitest 90 file / 1.257 tests; E2E web 295 tests.
- Đóng gói desktop 2.7.37 và Slint preview riêng, kèm dependency notices.
- Chưa kiểm chứng agent/model thật, IME, mouse reporting, DPI khác 100%, tải terminal
  lớn hoặc crash cleanup. PTY/runner hiện vẫn bằng Node.
