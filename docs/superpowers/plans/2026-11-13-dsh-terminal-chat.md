# DSH Terminal Chat

Trạng thái: **Đã triển khai và đóng gói DSH Chat 0.3.0 cùng Agent Fleet 2.7.29. Chưa ngang toàn bộ Desktop; các giới hạn nằm ở README của plugin. Kết quả kiểm chứng và giới hạn của bộ test Fleet nằm trong release note 2.7.29.**

Bổ sung trong 2.7.25: DSH Chat 0.1.1 có alias `dsh` và installer User PATH. Alias đã kiểm tra; đăng ký PATH thật cần người dùng chạy installer do môi trường agent chặn ghi registry.

## Mục tiêu và phạm vi

Chat/code trong terminal theo kiểu OpenCode; dùng runtime thật của DSH thay vì một vòng gọi API model mới. Thêm plugin riêng trong `plugins/dsh-chat`; chỉ thay file Fleet cần cho version và đóng gói.

## Đã triển khai

- Fleet 2.7.29 dùng DSH Chat 0.3.0 cho headless và terminal: model theo từng lượt (`run/retry/continue`), catalog qua JSON, khôi phục session khi tiếp quản. Model mặc định/profile và lựa chọn CLI của người dùng không bị ghi đè.
- JSONL có model/session và usage theo bước commit; khôi phục history không phát lại output hoặc tính lại token. Adapter giữ tương thích fixture headless cũ và phân loại lỗi provider.

- Giao diện ANSI hai theme: home dạng pixel, composer ở giữa, model/provider/effort rõ ràng; streaming text/thinking, tool card, input nhiều dòng, bracketed paste và cuộn.
- Menu model có tìm kiếm, provider, model hiện tại, favorites và lưu lựa chọn. Command palette, menu sessions/files, phím tắt Build/Plan và effort; search không làm mất draft.
- Truyền prompt trực tiếp, `-p`, file UTF-8, stdin và attachments; `dsh run` có text/JSONL, timeout, tiếp tục session và mã thoát lỗi. Metadata CLI không tạo session hoặc gọi model.
- Plugin native điều khiển Agent/Commands/Tools/Session; bridge IPC giữ TTY trong Node vì Electron CLI trên Windows không nhận đầy đủ raw terminal.
- Model/effort, native commands, câu hỏi/approval/plan review, sessions, attachments, diagnostics không gọi model và mở Desktop.
- Dùng profile headless hiện có; không tự sao chép plugin Desktop hay đọc credential ra frontend.
- Khóa tương thích DSH 0.2.2-rc.1; chặn khôi phục session cần Desktop preset chưa được compose.

## Tiêu chí kiểm chứng

- Test logic: unknown command không thành prompt; approval phải có lựa chọn; hủy câu hỏi; model invalid không đổi session; live retry không nhân đôi lịch sử; escape/paste không tự gửi lệnh; bố cục 40/80/140 cột hai theme.
- Native PTY smoke: runtime thật + adapter cục bộ, kiểm tra model picker/favorites, giữ draft, command palette, modes, chat, files/tools, session và shutdown. Run smoke kiểm tra prompt/file/stdin/attachments/JSONL/continue/error exit. Không gọi provider upstream.
- Preview 375/768/1440 px, sáng/tối, không cuộn ngang.
- Kiểm tra repository, E2E và đóng gói theo quy trình AGENTS.md; kết quả thực tế được ghi ở release note.

## Chưa triển khai

- Khôi phục session Desktop có agent preset; tự đồng bộ bundle/profile Desktop.
- GUI plugin/HTML preview trực tiếp trong terminal, reminder/schedule bridge, login và cài plugin bằng form terminal.
- Chưa kiểm chứng một lượt chat có trả phí qua upstream thật; native smoke không dùng quota.

Hướng dẫn sử dụng và bảng tương thích: [DSH Chat](../../../plugins/dsh-chat/README.md).
