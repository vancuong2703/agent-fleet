# Vòng đời tiến trình CLI

Trạng thái: **Đã triển khai trong Agent Fleet 2.7.30**. Kết quả kiểm chứng và giới hạn nằm ở [release note](../../releases/2.7.30.md).

Bổ sung 2.7.31: phản hồi cho thấy việc bỏ console-list helper chưa xử lý hết hiện tượng. Đường check/sampling AGY đã chuyển sang print report, không còn dùng PTY; xem [kế hoạch mới](2026-11-13-agy-fast-status.md). Terminal tương tác và phần cleanup OpenCode vẫn giữ thay đổi của 2.7.30.

## Vấn đề và bằng chứng

- AGY check đóng PTY bằng ConPTY hệ điều hành. `node-pty` gọi `conpty_console_list_agent` qua `child_process.fork` không có `windowsHide`. Trace với AGY cài thật ghi nhận một helper fork trước sửa; sau sửa là không có. Lần đọc quota trong môi trường kiểm tra chưa hoàn tất thành công, nên không coi trace này là chứng minh mọi số liệu AGY đều đạt.
- Runner chờ tiến trình OpenCode chính thoát nhưng không dọn con sau lần thoát bình thường/lỗi. Fixture tạo con tách rời và thoát 0/7 cho thấy con vẫn sống trước sửa. Kiểm tra OpenCode trên Dashboard cũng chưa gọi cleanup; model discovery đã có cleanup riêng.

## Đã triển khai

- Terminal người dùng và status probe dùng ConPTY DLL kèm `node-pty`; nhánh đóng này không cần helper console-list. Không thay đổi script trong `node_modules` hoặc patch `child_process` toàn app.
- Runner dọn hậu duệ của lượt OpenCode sau khi launcher thoát, trước check và trạng thái cuối. Dùng PID gốc và thời gian bắt đầu lượt chạy, không tìm/kill theo tên chương trình.
- Dashboard OpenCode áp dụng cùng việc dọn cho từng probe, kể cả probe thất bại; tái sử dụng cấu hình tắt MCP theo tiến trình khi kiểm tra.
- Cleanup lỗi được báo rõ thay vì trả job/check thành công. Không sửa file cấu hình MCP của người dùng.

## Kiểm chứng

- Test hồi quy tái hiện helper fork và child sống sau exit trước khi sửa.
- 105 test runner, PTY, probe, model discovery, Dashboard và parser đạt. Test Toolhelp chạy thật; riêng thao tác taskkill trong fixture được thay bằng Node termination do môi trường chặn WMI. Kiểm tra giữ nguyên tiến trình không liên quan cũng đạt.
- Bộ test toàn dự án còn lỗi và bị treo, không coi là đạt. Kết quả E2E/phát hành cuối ghi trong release note.
- Không xác nhận hoặc dọn các tiến trình tồn dư trước đó của phiên Desktop người dùng: môi trường chỉ quan sát được tiến trình của phiên kiểm tra.
