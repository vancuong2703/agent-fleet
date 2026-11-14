# Agent Fleet Rust + Slint preview

Bản thử độc lập trong đợt 2.7.37. UI được biên dịch bằng Rust + Slint 1.18.1,
dùng software renderer, không nhúng WebView. Server Node.js hiện tại vẫn chạy
SQLite, adapter agent, Git worktree và ConPTY. Đây chưa phải bản thay thế đầy đủ.

Đợt renew P0-A (Fleet 2.7.40) nâng preview lên **0.1.1**: tách kiểu đọc protocol và
kiểm tra cùng [fixture Node v1](../test/fixtures/renew/contract-v1.json). UI và phạm vi
chức năng giữ như preview; chưa có Rust core hoặc PTY Rust. Xem [sổ renew](../docs/renew/README.md).

## Chạy

Mở desktop Fleet trước để có server. Chạy EXE preview với thư mục dữ liệu của
server đó; mặc định `%LOCALAPPDATA%\AgentFleetDesktop`. Preview đọc cổng và token
từ `fleet.config.json` và `token`, không sửa chúng. Server CLI dùng thư mục
`%LOCALAPPDATA%\agent-fleet` cần truyền `--data-dir` rõ ràng.

```powershell
.\dist\AgentFleetSlint-0.1.1\AgentFleetSlint.exe
.\dist\AgentFleetSlint-0.1.1\AgentFleetSlint.exe --data-dir "C:\Fleet data"
.\dist\AgentFleetSlint-0.1.1\AgentFleetSlint.exe --demo
```

`--demo` chỉ hiển thị dữ liệu minh họa, không chạy agent hoặc đọc dữ liệu người dùng.

## Build từ source

Cần Rust stable và MSVC x64 + Windows SDK. Toolchain portable của phiên làm việc
này nằm trong `.tmp/rust-portable/toolchain`; dependency cache cũng ở `.tmp`.
Script hỗ trợ cả toolchain portable đó và Cargo trên PATH, chỉ đặt biến môi trường
trong thời gian chạy. `Cargo.lock` được giữ trong repo.

```powershell
powershell -ExecutionPolicy Bypass -File scripts/slint-preview.ps1 -Action build
powershell -ExecutionPolicy Bypass -File scripts/slint-preview.ps1 -Action test
powershell -ExecutionPolicy Bypass -File scripts/slint-preview.ps1 -Demo
powershell -ExecutionPolicy Bypass -File scripts/package-slint.ps1
```

## Phạm vi

- Danh sách Jobs thật; chọn công việc để đọc 250 sự kiện gần nhất của lần chạy mới nhất.
- Jobs/log cập nhật mỗi giây trên worker, không chặn UI. Lỗi kết nối hiện rõ, có Tải lại.
- Terminal: chọn Codex/Qoder/AGY/OpenCode/DSH rồi Mở. Server tạo workspace CLI riêng;
  không tự tiếp quản công việc đang chạy, không tự gửi prompt hoặc đồng ý trust/login.
- Terminal ANSI có màu 16/256/RGB, con trỏ, alternate screen, phím mũi tên,
  Ctrl+C, resize, lịch sử 2.000 dòng. Đổi tab Jobs/Terminal giữ phiên.
- Dán nội dung qua ô nhập, hỗ trợ bracketed paste nếu CLI bật. Nút Nội dung mở
  văn bản của màn hình để chọn/copy bằng Ctrl+C. Chưa có chọn vùng ngay trên grid.
- Dừng/thoát gửi DELETE đúng phiên do preview tạo; không đóng server Fleet hoặc
  phiên của app khác. Mất kết nối hiện lỗi; Mở tạo phiên mới, chưa có reconnect giữ phiên.
- Sáng/tối, một số nhãn EN/VI; theme/ngôn ngữ chưa lưu bền và thông báo backend còn tiếng Việt.
- Mục ⓘ có AboutSlint để ghi công Slint.

## Kiểm chứng và giới hạn

```powershell
native-slint\target\debug\agent-fleet-slint.exe --data-dir "C:\Fleet data" --smoke
native-slint\target\debug\agent-fleet-slint.exe --demo --terminal --dark --width 768 --capture ".tmp\slint-terminal.png"
npx tsx scripts/slint-smoke.mts dist/AgentFleetSlint-0.1.1/AgentFleetSlint.exe
```

`--smoke` kiểm tra HTTP thật (jobs và log), chỉ in số lượng, không in token/nội dung.
`--capture` chụp bằng renderer Slint rồi thoát. `--open-agent codex` mở tương tác
theo yêu cầu rõ ràng; không tự gửi tác vụ model.

`--capture -` xuất PNG nhị phân qua stdout khi môi trường không cho EXE ghi file.
Smoke tích hợp dùng server Fleet và ConPTY thật trong thư mục tạm có dấu cách/
tiếng Việt, thay lệnh agent bằng tiến trình Node giả lập. Không gọi model hoặc
đọc tài khoản agent. Gói Slint gồm EXE khoảng 15,52 MiB và thông báo giấy phép
dependency; ZIP khoảng 7,91 MiB. Các số này chỉ cho preview, không gồm server Node.

Chưa có tạo/chạy/retry/merge Jobs, diff, Dashboard quota, bảng giá, đo GPU/RAM,
khởi động server tự động hoặc CLI `fleet` bằng Rust. Chưa chuyển PTY sang Rust.
Chưa có benchmark RAM/CPU so sánh; không cam kết mức tiết kiệm. Đây là prototype
để đánh giá terminal trước khi mở rộng chuyển đổi.
