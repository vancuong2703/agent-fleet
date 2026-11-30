# Thiết kế: Công cụ quản lý đa tài khoản AGY (`AgyAccountManager`) & Tích hợp chỉ định tường minh trong Agent Fleet

**Ngày:** 22/11/2026  
**Phiên bản mục tiêu:** `2.7.50`  
**Trạng thái:** Đã chốt thiết kế với người dùng, triển khai trong `AgentFleet-2.7.50`.

## 1. Mục tiêu

- Tách riêng một công cụ desktop Windows gọn nhẹ (**`AgyAccountManager.exe`**) có thể mở độc lập ngoài Fleet, đồng thời liên kết sang **Agent Fleet** qua file đăng ký chung `%LOCALAPPDATA%\agy-accounts\accounts.json`.
- Dùng chung **cơ chế cô lập theo Local Windows User (`fleet_agy_2`, `fleet_agy_3`...)** kèm file thực thi cầu nối **`AgyBridge.exe`** sao chép sang `%LOCALAPPDATA%\agy\bin\agy2.exe`, `agy3.exe`... để:
  1. Gõ `agy` ngoài CMD/PowerShell chạy Acc 1; gõ `agy2` chạy song song Acc 2 trên đúng môi trường Windows gốc (NTFS, PowerShell, `.NET`, Git worktree) mà không làm đăng xuất Antigravity IDE hay Acc 1.
  2. Có UI từng bước `[1. Tạo User]` → `[2. Cài AGY]` → `[3. Đăng nhập]` → `[Kiểm tra Quota]`, cộng thêm mục **Mở nhanh tại thư mục** (`[> Mở AGY tại đây]`, `[>_ Mở CMD tại đây]`) tự cấp quyền `icacls` cho thư mục dự án mà không hỏi UAC lặp lại.
  3. Khi mở lại hoặc bấm Làm mới, **Agent Fleet** tự nhận diện các tài khoản mới thêm từ `accounts.json`.
- **Nguyên tắc chỉ định bên Fleet (không auto-routing):**
  - Fleet **không** tự chọn hay tự đổi tài khoản ngầm. Người dùng hoặc leader chỉ định tường minh tài khoản muốn chạy (`--account agy2` hoặc `--agent agy2`, mặc định là `'agy'` chính nếu bỏ trống).
  - Task gắn chặt tài khoản đã chạy (`Task.account`, `Run.account`); hết quota dừng ở trạng thái `quota` để leader quyết định retry sang tài khoản khác (`fleet retry <id> --account agy --note ...`).

## 2. Kiến trúc 3 thành phần

### 2.1. Thư mục liên kết chung (`%LOCALAPPDATA%\agy-accounts\`, override qua `FLEET_AGY_ACCOUNTS_DIR`)
- `accounts.json` (`AgyAccountsRegistryFile`): chứa `recentDirs` và mảng `accounts` (`id`, `label`, `windowsUser`, `binPath`, `targetAgyBin`, `userCreated`, `agyInstalled`, `enabled`, `createdAt`).
- `secrets\<id>.dpapi`: mật khẩu random 24 ký tự của Windows user phụ, mã hóa bằng Win32 DPAPI (`CryptProtectData` với entropy `"FleetAgyAccount:" + id`), chỉ user Windows chính mới giải mã được. Không lưu mật khẩu rõ ở bất kỳ tệp nào.

### 2.2. Cầu nối Native (`tools/AgyBridge` → `agy2.exe`, `agy3.exe`...)
- Tự suy ra `id` theo tên file thực thi (`agy2.exe` → `agy2`) hoặc cờ `--fleet-account <id>`.
- Tự động cấp quyền NTFS không cần Admin (`icacls "<dir>" /grant "<windowsUser>:(OI)(CI)M" /grant "<currentUser>:(OI)(CI)F" /Q`) trên thư mục làm việc hiện tại, gốc Git repo chính (nếu đang đứng trong worktree), đích symlink/junction `node_modules` và các `--add-dir` (từ chối các thư mục hệ thống/gốc ổ đĩa như `C:\`, `C:\Windows`, gốc `%USERPROFILE%`).
- Tự chọn chế độ:
  - **Headless Pipe (`--pipe-worker`):** khi có `-p`, `--print`, `--prompt`, `--version`, `-V`, `--help`, `models`, `mcp`, `plugin`, `agent`, `changelog`, `acp` hoặc stdin/stdout bị redirect.
  - **ConPTY Bridge (`--conpty-worker`):** khi mở TUI tương tác (hoặc truyền `--force-conpty`), dùng `CreatePseudoConsole` + Win32 Job Object (`JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`) bảo đảm không rò rỉ tiến trình nền khi đóng terminal.
- Khi `--ssh-login`, ép `SSH_CONNECTION` để `agy` in link OAuth + ô nhập mã, giúp đăng nhập Acc 2 qua cửa sổ Ẩn danh dễ dàng không dính cookie Acc 1.

### 2.3. Công cụ quản lý độc lập (`tools/AgyAccountManager` → `AgyAccountManager.exe`)
- Viết bằng C# / `.NET 10` WinForms (`--self-test <dir>` hỗ trợ kiểm thử tự động `RegistryStore`, `DpapiSecret` và `AclGrant` không cần UAC).
- Quản lý tài khoản chính `agy` và các tài khoản phụ `agy2`, `agy3`..., thực hiện các nút 1 chạm và vùng mở nhanh CMD/AGY theo thư mục chọn.

### 2.4. Tích hợp Agent Fleet (`server/`, `shared/`, `cli/`, `web/`)
- `server/agy-accounts.ts`: đọc `accounts.json` (hermetic dưới `VITEST`: mặc định `dataDir()/agy-accounts` khi chưa đặt `FLEET_AGY_ACCOUNTS_DIR`), `resolveAgyAccount`, `ensureAgyDirectoriesAcl`, `checkSecondaryAgyAccount`, lưu trạng thái check các tài khoản phụ tại `dataDir()/agy-account-checks.json`, và mở `AgyAccountManager.exe`.
- `server/store.ts`, `server/service.ts`: lưu `account` (bỏ qua trong JSON khi null/`'agy'` để giữ nguyên Wire Contract v2), phân tách slot song song theo tài khoản (`agy` vs `agy2`), tự xóa `sessionId` khi đổi sang tài khoản AGY khác lúc retry/continue, tự cấp `icacls` trước khi chạy task/terminal/PTY.
- `server/api.ts`, `cli/fleet.ts`, `web/src/*`: endpoint `/api/agy-accounts`, `/api/agy-accounts/check`, `/api/agy-accounts/open-manager`; lệnh `fleet agy-accounts` và cờ `--account` / `--agent agy2`; UI chọn tài khoản trong **ToolDetail (AGY)**, **Công việc mới**, **Retry**, **Terminal** và hiển thị tên tài khoản trên **Jobs**.
