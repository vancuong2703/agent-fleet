using System.Text;

namespace AgyAccountManager;

/// <summary>
/// Builds the copy-paste usage guide that a user hands to another coding agent so it can call
/// the secondary AGY accounts directly (without Agent Fleet). Generated from the live registry,
/// so paths and account ids are always current. It never contains secrets.
/// </summary>
public static class AgentUsageGuide
{
    public static string Build(AgyAccountsRegistryFile registry, string primaryAgyPath)
    {
        var ready = registry.Accounts
            .Where(a => a.Enabled && a.UserCreated && a.AgyInstalled)
            .OrderBy(a => a.Id, StringComparer.OrdinalIgnoreCase)
            .ToList();
        string example = ready.FirstOrDefault()?.Id ?? "agy2";
        string binDir = Path.GetDirectoryName(primaryAgyPath) ?? primaryAgyPath;

        var sb = new StringBuilder();
        sb.AppendLine("# Cách gọi Antigravity CLI (agy) nhiều tài khoản trên máy này");
        sb.AppendLine();
        sb.AppendLine("Máy này có nhiều tài khoản Google cho AGY. Mỗi tài khoản là một lệnh riêng, cùng cú pháp với `agy`:");
        sb.AppendLine();
        sb.AppendLine($"- `agy` - tài khoản chính ({primaryAgyPath})");
        foreach (AgyManagedAccountRecord a in ready)
        {
            string label = string.IsNullOrWhiteSpace(a.Label) || a.Label == a.Id ? string.Empty : $" \"{a.Label}\"";
            sb.AppendLine($"- `{a.Id}` - tài khoản phụ{label} ({a.BinPath}, chạy dưới user Windows `{a.WindowsUser}`)");
        }
        if (ready.Count == 0)
            sb.AppendLine("- (chưa có tài khoản phụ nào cài xong; mở AgyAccountManager để thêm)");
        sb.AppendLine();
        sb.AppendLine($"Các lệnh nằm trong `{binDir}`, thư mục này đã có trong PATH. Mỗi tài khoản có hạn mức (quota) riêng; các tài khoản chạy song song được.");
        sb.AppendLine();
        sb.AppendLine("## Chạy một yêu cầu (không tương tác)");
        sb.AppendLine();
        sb.AppendLine("Chạy từ thư mục dự án (cwd là workspace của agent):");
        sb.AppendLine();
        sb.AppendLine("```");
        sb.AppendLine($"{example} -p \"<yêu cầu>\" --output-format json --print-timeout 30m");
        sb.AppendLine("```");
        sb.AppendLine();
        sb.AppendLine("- `--output-format json` in một object: `status` (`SUCCESS` khi thành công), `response` (câu trả lời), `usage` (token). Dùng `text` nếu chỉ cần câu trả lời.");
        sb.AppendLine("- `--print-timeout 30m` giới hạn thời gian; `0` là chờ đến khi xong. Hết giờ thì thoát mã `3` kèm `AGY_ERROR` với `reason: print_timeout`.");
        sb.AppendLine("- Tùy chọn hay dùng: `--model <id>` (xem `agy models`), `--effort low|medium|high|xhigh|max`, `--mode accept-edits|auto|plan`, `--add-dir <thư mục>` (cho đọc/ghi thêm thư mục ngoài cwd), `--dangerously-skip-permissions` (tự duyệt mọi quyền; chỉ dùng khi được phép).");
        sb.AppendLine("- Tiếp tục hội thoại: `-c` (gần nhất) hoặc `--conversation <id>`.");
        sb.AppendLine();
        sb.AppendLine("## Kiểm tra quota trước khi giao việc");
        sb.AppendLine();
        sb.AppendLine("```");
        sb.AppendLine($"{example} -p /usage --output-format text --print-timeout 10s");
        sb.AppendLine("```");
        sb.AppendLine();
        sb.AppendLine("Mỗi dòng: nhóm model, loại hạn mức (5 giờ / tuần), phần trăm còn lại, thời điểm làm mới. Chọn tài khoản còn nhiều quota. `/usage` không tốn quota.");
        sb.AppendLine();
        sb.AppendLine("Trong Git Bash, đường dẫn bắt đầu bằng `/` bị tự đổi thành `C:/Program Files/Git/...`, nên `/usage` bị gửi thành prompt thường (và tốn quota). Thêm `MSYS_NO_PATHCONV=1` trước lệnh, hoặc chạy từ PowerShell/CMD.");
        sb.AppendLine();
        sb.AppendLine("## Lưu ý");
        sb.AppendLine();
        sb.AppendLine("- Tài khoản phụ chạy dưới một user Windows riêng. Lệnh tự cấp quyền sửa cho user đó trên cwd, repo Git chính (nếu đang ở worktree) và các `--add-dir`. File nó tạo ra thuộc user đó, nhưng user hiện tại vẫn có toàn quyền.");
        sb.AppendLine("- Không chạy ở gốc ổ đĩa, thư mục hệ thống hay gốc USERPROFILE: khi đó lệnh chuyển sang một thư mục làm việc riêng của tài khoản, không phải dự án của bạn.");
        sb.AppendLine("- Không cần mật khẩu hay đăng nhập: mật khẩu user Windows được lưu mã hóa và tự dùng. Đừng tìm, in hay sao chép nó.");
        sb.AppendLine("- Nếu output có `Authentication required` hoặc `Cần đăng nhập`: tài khoản đó chưa đăng nhập Google. Dừng lại và báo người dùng mở AgyAccountManager, bấm `3. Đăng nhập`. Agent không tự đăng nhập.");
        sb.AppendLine("- Nếu báo `Mật khẩu đã lưu không khớp` (lỗi 1326) hoặc user bị khóa (1909): dừng, báo người dùng bấm `1. Tạo User` trong AgyAccountManager. Không chạy lại liên tục, vì Windows khóa user sau nhiều lần sai.");
        sb.AppendLine("- Mã thoát: `0` thành công; `1` lỗi cấu hình tài khoản hoặc đăng nhập Windows (đọc stderr); `3` hết `--print-timeout`; mã khác là lỗi của agy.");
        sb.AppendLine("- Không gọi trực tiếp `C:\\ProgramData\\FleetAgy\\bin\\agy.exe` hay `AgyBridge.exe`; luôn gọi qua tên tài khoản (`agy2`, `agy3`, ...).");
        return sb.ToString();
    }
}
