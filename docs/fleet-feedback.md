# Góp ý cho Agent Fleet (N1e, 2026-11-27)

Ghi theo plan N1e T10 bước 2. Nguồn: các đợt giao việc 2026-11-14 tới 2026-11-26 của Studio Art, sổ lỗi
`docs/acceptance/dot-10-ban-giao/so-loi-tho.md`, lần dọn worktree ngày 2026-11-25 và mã Fleet 2.7.75
(`C:\TOOL\agent-fleet-upgrade`, đọc ngày 2026-11-27). Plan sửa: `docs/superpowers/plans/2026-11-27-fleet-hardening.md`.

> **Trạng thái (27/11/2026):** Các đề xuất mục 3.1–3.6 đã được triển khai trong **Agent Fleet Desktop 2.7.76** (xem [releases/2.7.76.md](releases/2.7.76.md) và [2026-11-27-fleet-hardening.md](2026-11-27-fleet-hardening.md)).

## 1. Lỗi đã gặp

| Lỗi | Bằng chứng | Hệ quả |
|---|---|---|
| agy chỉ có quyền đọc | `t-7ob0eb`, `t-ugw0yn`, `t-xsfvlc` (25/11): hai lượt mỗi task `failed`, loại `permission`; `agyCommandArgs` với `ask` không cấp `command(...)` nào | 6 lượt agent không làm được gì |
| Shell của agy chạy từ `C:\` | cùng ba task, lượt 26/11: `Cannot find module 'C:\node_modules\vitest\vitest.mjs'` | lệnh tương đối hỏng |
| Vitest trong sandbox agy lỗi `EPERM` | `lstat '%LOCALAPPDATA%'` khi nạp `vite.config.ts`; worktree nằm dưới `%LOCALAPPDATA%\AgentFleetDesktop\worktrees` | 0 test chạy được, leader tự chạy lại |
| Worktree tồn đọng | 148 worktree ngày 25/11, 310 task ở `review`; leader merge bằng `git merge --no-ff` vì `fleet merge` từ chối khi repo chính có thay đổi của người dùng | dọn tay mất 2 giờ |
| Xoá worktree hỏng vì đường dẫn dài | `git worktree remove`: `Filename too long` (`t-dsh9b9`, `packages/web/dist`) | thư mục nửa xoá, phải `prune` tay |
| Junction trong `node_modules` | 98 worktree có `node_modules` thật chứa junction tới gói của repo chính | xoá đệ quy kiểu thường sẽ xoá gói của repo chính |
| Model thật không chắc | Qoder `Qwen4-Max-Preview` chạy thành `Qwen4-Max` (18/11); agy, Qoder không báo `reportedModel` | điểm xếp hạng phải gắn cờ |
| Đổi cổng mỗi lần mở Fleet | khối kết nối phải dán lại mỗi phiên | đang đo ở spike S1/S2 |

## 2. Fleet đã có, phía Studio Art chưa dùng

| Tính năng | Ở đâu | Dùng thế nào |
|---|---|---|
| Fleet tự chạy lệnh kiểm tra sau khi agent xong, ngoài sandbox của agent, ghi `checkPassed` | `fleet run --check <cmd>`, `server/runner.ts:402` | **Mọi task có `--check`** với đường dẫn tuyệt đối, ví dụ `node C:/TOOL/studio_art/node_modules/vitest/vitest.mjs run --root packages/daemon tests/engine` |
| Thông điệp commit đúng quy ước | agent ghi `.fleet/commit-message.txt`, `reconcileWorktreeOnFinish` dùng nó | brief dặn agent ghi tệp này thay cho commit `fleet: <tên>` |
| Cấp lệnh cho agy | `--command-policy check-only` cộng `--allow-command <lệnh>` (lặp được) | không giao agy với `ask` |
| Gỡ junction trước khi xoá | `removeWorktree` gọi `removeLinksIn` | dọn bằng `fleet discard`/`fleet merge`, không xoá thư mục bằng tay |
| `TEMP`/`TMP` riêng của worktree | `sandboxEnvOverrides` trỏ vào `.fleet-tmp/tmp` | không cần làm gì |

## 3. Đề xuất sửa Fleet (thứ tự ưu tiên)

1. **`fleet sync`**: đánh dấu `merged` cho task ở `review`/`done` khi nhánh đã nằm trong nhánh gốc (tổ tiên, hoặc
   `git cherry` không còn dòng `+`). Không có bước này, các task merge ngoài Fleet kẹt mãi ở `review`.
2. **`fleet gc`**: liệt kê và gỡ worktree của task đã xong (`merged`, `discarded`, `failed`, `timeout`,
   `interrupted`), giữ nhánh, bỏ qua worktree còn tệp chưa commit hoặc task đang chạy; mặc định chỉ in, `--apply` mới gỡ.
3. **Xoá worktree an toàn với đường dẫn dài**: `git -c core.longpaths=true`, xoá dự phòng bằng tiền tố `\\?\`, báo
   rõ khi còn sót thay vì nuốt lỗi.
4. **agy không còn `ask` khi chạy không người**: mặc định `check-only`; `ask` bị từ chối kèm cách sửa.
5. **Thư mục gốc của worktree cấu hình được** (`worktreeRoot`, ví dụ `C:\fleet-wt`), để sandbox không phải đọc
   `%LOCALAPPDATA%`.
6. **`fleet probe <agent>`**: một lượt rất ngắn để thử trước khi giao. Agent ghi thư mục hiện tại và kết quả một
   lệnh vào `.fleet/probe.json`; Fleet so với đường dẫn worktree và báo đạt hoặc hỏng.

Để sau, không thuộc plan: so model yêu cầu với model thật trong `fleet result`, cổng cố định hoặc tệp khám phá
máy chủ (chờ kết quả S1/S2).

## 4. Quy tắc giao việc từ nay (không cần sửa Fleet)

- Mọi `fleet run` có `--check` với đường dẫn tuyệt đối; leader đọc `checkPassed` trước khi tin báo cáo.
- Brief ghi đường dẫn tuyệt đối của worktree và dặn chạy lệnh bằng đường dẫn tuyệt đối.
- agy: `--command-policy check-only --allow-command "<lệnh>"`; chỉ giao việc đọc, viết tài liệu. Việc cần chạy
  Vitest giao Codex, OpenCode hoặc Qoder cho tới khi mục 3.5 xong.
- Merge xong thì `fleet discard` (hoặc `fleet gc` khi có) ngay, không để dồn.
