#if !UNINSTALLER_ONLY && !INSTALLER_PACKAGE
#define INSTALLER_PACKAGE
#endif

using System;
using System.Collections.Generic;
using System.Diagnostics;
using System.Drawing;
using System.Drawing.Drawing2D;
using System.Drawing.Imaging;
using System.IO;
using System.IO.Compression;
using System.Reflection;
using System.Runtime.InteropServices;
using System.Text;
using System.Threading;
using System.Windows.Forms;
using Microsoft.Win32;

namespace AgyAccountManagerSetup
{
    internal static class SetupConstants
    {
        public const string AppDisplayName = "ANTI CLI TOOL";
        public const string AppId = "AntiCliTool";
        public const string MainExeName = "AgyAccountManager.exe";
        public const string UninstallExeName = "Uninstall.exe";
        public const string ManifestFileName = ".anticlitool-install-manifest.txt";
        public const string PublisherName = "Agent Fleet";

        public const string UninstallRegPath = @"Software\Microsoft\Windows\CurrentVersion\Uninstall\AntiCliTool";
        public const string RunRegPath = @"Software\Microsoft\Windows\CurrentVersion\Run";
        public const string AppPathsBase = @"Software\Microsoft\Windows\CurrentVersion\App Paths";

        public const string PayloadResourceName = "AntiCliTool.payload.zip";
        public const string IconResourceName = "AntiCliTool.app.ico";
        public const string AccountsFolderName = "agy-accounts";
        public const string StartMenuShortcutName = "ANTI CLI TOOL.lnk";
        public const string DesktopShortcutName = "ANTI CLI TOOL.lnk";
    }

    internal static class SetupPalette
    {
        public static readonly Color Bg = Color.FromArgb(0x09, 0x09, 0x0B);
        public static readonly Color Surface = Color.FromArgb(0x18, 0x18, 0x1B);
        public static readonly Color SurfaceHover = Color.FromArgb(0x22, 0x22, 0x26);
        public static readonly Color Border = Color.FromArgb(0x27, 0x27, 0x2A);
        public static readonly Color Text = Color.FromArgb(0xFA, 0xFA, 0xFA);
        public static readonly Color Muted = Color.FromArgb(0xA1, 0xA1, 0xAA);
        public static readonly Color Emerald = Color.FromArgb(0x10, 0xB9, 0x81);
        public static readonly Color EmeraldHover = Color.FromArgb(0x05, 0x96, 0x69);
        public static readonly Color EmeraldPillBg = Color.FromArgb(0x06, 0x4E, 0x3B);
        public static readonly Color EmeraldPillFg = Color.FromArgb(0x34, 0xD3, 0x99);
        public static readonly Color AmberBg = Color.FromArgb(0x2D, 0x21, 0x0A);
        public static readonly Color AmberBorder = Color.FromArgb(0x78, 0x35, 0x0F);
        public static readonly Color AmberFg = Color.FromArgb(0xFB, 0xBF, 0x24);
        public static readonly Color Danger = Color.FromArgb(0xDC, 0x26, 0x26);
        public static readonly Color DangerHover = Color.FromArgb(0xB9, 0x1C, 0x1C);
    }

#if INSTALLER_PACKAGE
    internal sealed class InstallOptions
    {
        public bool Silent;
        public string TargetDir;
        public bool CreateDesktop = true;
        public bool CreateStartMenu = true;
        public bool LaunchAfterInstall = true;
        public bool RunAtStartup;
        public bool NoRegistry;
        public string RenderPreviewPath;
    }

    internal sealed class PrereqStatus
    {
        public bool HasWebView2;
        public string WebView2Version;
        public bool HasDotNet10;
        public string DotNet10Version;
    }
#endif

#if UNINSTALLER_ONLY
    internal sealed class UninstallOptions
    {
        public bool Silent;
        public string TargetDir;
        public bool PurgeData;
        public bool NoRegistry;
        public string RenderPreviewPath;
    }
#endif

    internal static class NativeThemeHelper
    {
        private const uint DwmwaUseImmersiveDarkMode = 20;
        private const uint DwmwaCaptionColor = 35;

        [DllImport("dwmapi.dll")]
        private static extern int DwmSetWindowAttribute(IntPtr window, uint attribute, ref int value, uint size);

        public static void ApplyDarkTitleBar(Form form)
        {
            if (form == null || !form.IsHandleCreated)
            {
                return;
            }
            try
            {
                int useDark = 1;
                int captionColor = 0x000B0909; // COLORREF 0x00BBGGRR for #09090B
                DwmSetWindowAttribute(form.Handle, DwmwaUseImmersiveDarkMode, ref useDark, 4);
                DwmSetWindowAttribute(form.Handle, DwmwaCaptionColor, ref captionColor, 4);
            }
            catch
            {
                // Best effort on older Windows builds.
            }
        }

        public static Stream OpenEmbeddedResource(string exactName)
        {
            Assembly asm = Assembly.GetExecutingAssembly();
            Stream direct = asm.GetManifestResourceStream(exactName);
            if (direct != null)
            {
                return direct;
            }

            string[] names = asm.GetManifestResourceNames();
            for (int i = 0; i < names.Length; i++)
            {
                if (string.Equals(names[i], exactName, StringComparison.OrdinalIgnoreCase))
                {
                    return asm.GetManifestResourceStream(names[i]);
                }
            }
            return null;
        }

        public static Icon LoadAppIcon()
        {
            try
            {
                using (Stream s = OpenEmbeddedResource(SetupConstants.IconResourceName))
                {
                    if (s != null)
                    {
                        return new Icon(s);
                    }
                }
            }
            catch
            {
            }

            try
            {
                Icon assoc = Icon.ExtractAssociatedIcon(Application.ExecutablePath);
                if (assoc != null)
                {
                    return assoc;
                }
            }
            catch
            {
            }

            return SystemIcons.Application;
        }

        public static Bitmap LoadAppBitmap(int size)
        {
            try
            {
                using (Stream s = OpenEmbeddedResource(SetupConstants.IconResourceName))
                {
                    if (s != null)
                    {
                        using (Icon icon = new Icon(s, new Size(size, size)))
                        {
                            return icon.ToBitmap();
                        }
                    }
                }
            }
            catch
            {
            }

            try
            {
                using (Icon fallback = LoadAppIcon())
                {
                    return fallback.ToBitmap();
                }
            }
            catch
            {
                return new Bitmap(size, size);
            }
        }

        public static string GetAppVersionString()
        {
            Assembly asm = Assembly.GetExecutingAssembly();
            object[] attrs = asm.GetCustomAttributes(typeof(AssemblyInformationalVersionAttribute), false);
            if (attrs != null && attrs.Length > 0)
            {
                AssemblyInformationalVersionAttribute info = attrs[0] as AssemblyInformationalVersionAttribute;
                if (info != null && !string.IsNullOrEmpty(info.InformationalVersion))
                {
                    string v = info.InformationalVersion.Trim();
                    int plusIdx = v.IndexOf('+');
                    if (plusIdx > 0)
                    {
                        v = v.Substring(0, plusIdx);
                    }
                    return v;
                }
            }

            Version ver = asm.GetName().Version;
            if (ver != null)
            {
                return string.Format("{0}.{1}.{2}", ver.Major, ver.Minor, ver.Build);
            }
            return "1.0.0";
        }

        public static Panel CreateBorderedPanel(int x, int y, int w, int h, Color bg, Color borderColor)
        {
            Panel p = new Panel();
            p.Location = new Point(x, y);
            p.Size = new Size(w, h);
            p.BackColor = bg;
            p.Paint += delegate(object sender, PaintEventArgs e)
            {
                using (Pen pen = new Pen(borderColor, 1f))
                {
                    e.Graphics.DrawRectangle(pen, 0, 0, p.ClientSize.Width - 1, p.ClientSize.Height - 1);
                }
            };
            return p;
        }

        public static Button CreateStyledButton(string text, int x, int y, int w, int h, bool primary, Color primaryBg, Color primaryHover)
        {
            Button btn = new Button();
            btn.Text = text;
            btn.Location = new Point(x, y);
            btn.Size = new Size(w, h);
            btn.FlatStyle = FlatStyle.Flat;
            btn.UseVisualStyleBackColor = false;
            btn.Cursor = Cursors.Hand;
            btn.Font = new Font("Segoe UI", 9.5f, primary ? FontStyle.Bold : FontStyle.Regular);

            if (primary)
            {
                btn.BackColor = primaryBg;
                btn.ForeColor = primaryBg == SetupPalette.Emerald ? SetupPalette.Bg : SetupPalette.Text;
                btn.FlatAppearance.BorderSize = 0;
                btn.FlatAppearance.MouseOverBackColor = primaryHover;
                btn.FlatAppearance.MouseDownBackColor = primaryHover;
            }
            else
            {
                btn.BackColor = SetupPalette.Surface;
                btn.ForeColor = SetupPalette.Text;
                btn.FlatAppearance.BorderSize = 1;
                btn.FlatAppearance.BorderColor = SetupPalette.Border;
                btn.FlatAppearance.MouseOverBackColor = SetupPalette.SurfaceHover;
                btn.FlatAppearance.MouseDownBackColor = SetupPalette.SurfaceHover;
            }

            return btn;
        }

        public static void CapturePreviewAndClose(Form form, string outputPngPath)
        {
            System.Windows.Forms.Timer timer = new System.Windows.Forms.Timer();
            timer.Interval = 150;
            timer.Tick += delegate(object sender, EventArgs e)
            {
                timer.Stop();
                timer.Dispose();
                try
                {
                    form.PerformLayout();
                    form.Refresh();
                    string dir = Path.GetDirectoryName(Path.GetFullPath(outputPngPath));
                    if (!string.IsNullOrEmpty(dir))
                    {
                        Directory.CreateDirectory(dir);
                    }
                    using (Bitmap bmp = new Bitmap(form.Width, form.Height))
                    {
                        form.DrawToBitmap(bmp, new Rectangle(0, 0, form.Width, form.Height));
                        bmp.Save(outputPngPath, ImageFormat.Png);
                    }
                    Environment.ExitCode = 0;
                }
                catch (Exception ex)
                {
                    Console.Error.WriteLine("Preview capture failed: " + ex.Message);
                    Environment.ExitCode = 1;
                }
                form.Close();
            };
            timer.Start();
        }
    }

    internal static class SetupCore
    {
        public static string NormalizeDir(string dir)
        {
            if (string.IsNullOrWhiteSpace(dir))
            {
                return string.Empty;
            }
            string full = Path.GetFullPath(dir.Trim());
            return full.TrimEnd(Path.DirectorySeparatorChar, Path.AltDirectorySeparatorChar);
        }

        public static bool IsSafeInstallDirectory(string dir)
        {
            if (string.IsNullOrWhiteSpace(dir))
            {
                return false;
            }

            string full;
            try
            {
                full = Path.GetFullPath(dir.Trim());
            }
            catch
            {
                return false;
            }

            if (!Path.IsPathRooted(full))
            {
                return false;
            }

            string normalized = full.TrimEnd(Path.DirectorySeparatorChar, Path.AltDirectorySeparatorChar);
            if (string.IsNullOrEmpty(normalized))
            {
                return false;
            }

            string root = Path.GetPathRoot(full);
            string normalizedRoot = string.IsNullOrEmpty(root)
                ? string.Empty
                : root.TrimEnd(Path.DirectorySeparatorChar, Path.AltDirectorySeparatorChar);

            if (string.Equals(normalized, normalizedRoot, StringComparison.OrdinalIgnoreCase) || normalized.Length <= 3)
            {
                return false;
            }

            string winDir = SafeSpecialFolder(Environment.SpecialFolder.Windows);
            if (!string.IsNullOrEmpty(winDir))
            {
                if (string.Equals(normalized, winDir, StringComparison.OrdinalIgnoreCase)
                    || normalized.StartsWith(winDir + Path.DirectorySeparatorChar, StringComparison.OrdinalIgnoreCase))
                {
                    return false;
                }
            }

            string[] blockedRoots = new string[]
            {
                SafeSpecialFolder(Environment.SpecialFolder.ProgramFiles),
                SafeSpecialFolder(Environment.SpecialFolder.ProgramFilesX86),
                SafeSpecialFolder(Environment.SpecialFolder.UserProfile),
                SafeSpecialFolder(Environment.SpecialFolder.LocalApplicationData),
                SafeSpecialFolder(Environment.SpecialFolder.ApplicationData),
                SafeSpecialFolder(Environment.SpecialFolder.CommonApplicationData),
                SafeSpecialFolder(Environment.SpecialFolder.System),
                SafeSpecialFolder(Environment.SpecialFolder.DesktopDirectory),
                SafeSpecialFolder(Environment.SpecialFolder.MyDocuments)
            };

            for (int i = 0; i < blockedRoots.Length; i++)
            {
                if (!string.IsNullOrEmpty(blockedRoots[i])
                    && string.Equals(normalized, blockedRoots[i], StringComparison.OrdinalIgnoreCase))
                {
                    return false;
                }
            }

            return true;
        }

        private static string SafeSpecialFolder(Environment.SpecialFolder folder)
        {
            try
            {
                string raw = Environment.GetFolderPath(folder);
                return NormalizeDir(raw);
            }
            catch
            {
                return string.Empty;
            }
        }

        public static string GetDefaultInstallDirectory()
        {
            try
            {
                using (RegistryKey key = Registry.CurrentUser.OpenSubKey(SetupConstants.UninstallRegPath, false))
                {
                    if (key != null)
                    {
                        string existing = key.GetValue("InstallLocation") as string;
                        if (IsSafeInstallDirectory(existing))
                        {
                            return NormalizeDir(existing);
                        }
                    }
                }
            }
            catch
            {
            }

            string localAppData = Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData);
            return Path.Combine(localAppData, "Programs", SetupConstants.AppId);
        }

        public static string GetStartMenuShortcutPath()
        {
            string programs = Environment.GetFolderPath(Environment.SpecialFolder.Programs);
            if (string.IsNullOrEmpty(programs))
            {
                string appData = Environment.GetFolderPath(Environment.SpecialFolder.ApplicationData);
                programs = Path.Combine(appData, "Microsoft", "Windows", "Start Menu", "Programs");
            }
            return Path.Combine(programs, SetupConstants.StartMenuShortcutName);
        }

        public static string GetDesktopShortcutPath()
        {
            string desktop = Environment.GetFolderPath(Environment.SpecialFolder.DesktopDirectory);
            if (string.IsNullOrEmpty(desktop))
            {
                string profile = Environment.GetFolderPath(Environment.SpecialFolder.UserProfile);
                desktop = Path.Combine(profile, "Desktop");
            }
            return Path.Combine(desktop, SetupConstants.DesktopShortcutName);
        }

        public static string GetAccountsDataDirectory()
        {
            string localAppData = Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData);
            return Path.Combine(localAppData, SetupConstants.AccountsFolderName);
        }

        public static void TerminateRunningProcesses(string targetDirOnly)
        {
            string normFilter = string.IsNullOrEmpty(targetDirOnly)
                ? null
                : EnsureTrailingSeparator(Path.GetFullPath(targetDirOnly));

            Process[] procs = Process.GetProcessesByName(Path.GetFileNameWithoutExtension(SetupConstants.MainExeName));
            List<Process> matching = new List<Process>();

            for (int i = 0; i < procs.Length; i++)
            {
                Process p = procs[i];
                bool include = true;
                if (normFilter != null)
                {
                    include = false;
                    try
                    {
                        if (p.MainModule != null && !string.IsNullOrEmpty(p.MainModule.FileName))
                        {
                            string exePath = Path.GetFullPath(p.MainModule.FileName);
                            if (exePath.StartsWith(normFilter, StringComparison.OrdinalIgnoreCase))
                            {
                                include = true;
                            }
                        }
                    }
                    catch
                    {
                        include = false;
                    }
                }

                if (include)
                {
                    matching.Add(p);
                }
                else
                {
                    p.Dispose();
                }
            }

            if (matching.Count == 0)
            {
                return;
            }

            for (int i = 0; i < matching.Count; i++)
            {
                try
                {
                    if (!matching[i].HasExited)
                    {
                        matching[i].CloseMainWindow();
                    }
                }
                catch
                {
                }
            }

            Stopwatch sw = Stopwatch.StartNew();
            while (sw.ElapsedMilliseconds < 4000)
            {
                bool anyAlive = false;
                for (int i = 0; i < matching.Count; i++)
                {
                    try
                    {
                        if (!matching[i].HasExited)
                        {
                            anyAlive = true;
                            break;
                        }
                    }
                    catch
                    {
                    }
                }
                if (!anyAlive)
                {
                    break;
                }
                Thread.Sleep(100);
            }

            for (int i = 0; i < matching.Count; i++)
            {
                try
                {
                    if (!matching[i].HasExited)
                    {
                        matching[i].Kill();
                        matching[i].WaitForExit(3000);
                    }
                }
                catch
                {
                }
                finally
                {
                    matching[i].Dispose();
                }
            }
        }

        public static string EnsureTrailingSeparator(string path)
        {
            if (string.IsNullOrEmpty(path))
            {
                return path;
            }
            string sep = Path.DirectorySeparatorChar.ToString();
            if (!path.EndsWith(sep, StringComparison.Ordinal))
            {
                return path + sep;
            }
            return path;
        }

        public static List<string> ReadManifestLines(string manifestPath)
        {
            List<string> lines = new List<string>();
            if (!File.Exists(manifestPath))
            {
                return lines;
            }

            string[] raw = File.ReadAllLines(manifestPath, new UTF8Encoding(false));
            for (int i = 0; i < raw.Length; i++)
            {
                string trimmed = raw[i].Trim();
                if (!string.IsNullOrEmpty(trimmed))
                {
                    lines.Add(trimmed);
                }
            }
            return lines;
        }

        public static void CreateShortcut(string lnkPath, string targetExePath, string workingDir, string description, string iconLocation)
        {
            string parent = Path.GetDirectoryName(lnkPath);
            if (!string.IsNullOrEmpty(parent))
            {
                Directory.CreateDirectory(parent);
            }

            Type shellType = Type.GetTypeFromProgID("WScript.Shell");
            if (shellType == null)
            {
                return;
            }

            object shell = null;
            object shortcut = null;
            try
            {
                shell = Activator.CreateInstance(shellType);
                shortcut = shellType.InvokeMember(
                    "CreateShortcut",
                    BindingFlags.InvokeMethod,
                    null,
                    shell,
                    new object[] { lnkPath });

                Type scType = shortcut.GetType();
                scType.InvokeMember("TargetPath", BindingFlags.SetProperty, null, shortcut, new object[] { targetExePath });
                scType.InvokeMember("WorkingDirectory", BindingFlags.SetProperty, null, shortcut, new object[] { workingDir });
                scType.InvokeMember("Description", BindingFlags.SetProperty, null, shortcut, new object[] { description });
                scType.InvokeMember("IconLocation", BindingFlags.SetProperty, null, shortcut, new object[] { iconLocation });
                scType.InvokeMember("Save", BindingFlags.InvokeMethod, null, shortcut, null);
            }
            finally
            {
                if (shortcut != null && Marshal.IsComObject(shortcut))
                {
                    Marshal.FinalReleaseComObject(shortcut);
                }
                if (shell != null && Marshal.IsComObject(shell))
                {
                    Marshal.FinalReleaseComObject(shell);
                }
            }
        }

        public static string GetShortcutTarget(string lnkPath)
        {
            if (!File.Exists(lnkPath))
            {
                return string.Empty;
            }

            Type shellType = Type.GetTypeFromProgID("WScript.Shell");
            if (shellType == null)
            {
                return string.Empty;
            }

            object shell = null;
            object shortcut = null;
            try
            {
                shell = Activator.CreateInstance(shellType);
                shortcut = shellType.InvokeMember(
                    "CreateShortcut",
                    BindingFlags.InvokeMethod,
                    null,
                    shell,
                    new object[] { lnkPath });

                Type scType = shortcut.GetType();
                object targetObj = scType.InvokeMember("TargetPath", BindingFlags.GetProperty, null, shortcut, null);
                return targetObj as string ?? string.Empty;
            }
            catch
            {
                return string.Empty;
            }
            finally
            {
                if (shortcut != null && Marshal.IsComObject(shortcut))
                {
                    Marshal.FinalReleaseComObject(shortcut);
                }
                if (shell != null && Marshal.IsComObject(shell))
                {
                    Marshal.FinalReleaseComObject(shell);
                }
            }
        }

#if INSTALLER_PACKAGE
        public static PrereqStatus DetectPrerequisites()
        {
            PrereqStatus status = new PrereqStatus();
            status.WebView2Version = DetectWebView2Version();
            status.HasWebView2 = !string.IsNullOrEmpty(status.WebView2Version);
            status.DotNet10Version = DetectDotNet10Version();
            status.HasDotNet10 = !string.IsNullOrEmpty(status.DotNet10Version);
            return status;
        }

        private static string DetectWebView2Version()
        {
            const string clientGuid = "{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}";
            string[] subKeys = new string[]
            {
                @"SOFTWARE\Microsoft\EdgeUpdate\Clients\" + clientGuid,
                @"SOFTWARE\WOW6432Node\Microsoft\EdgeUpdate\Clients\" + clientGuid
            };
            RegistryKey[] hives = new RegistryKey[] { Registry.CurrentUser, Registry.LocalMachine };

            for (int h = 0; h < hives.Length; h++)
            {
                for (int k = 0; k < subKeys.Length; k++)
                {
                    try
                    {
                        using (RegistryKey key = hives[h].OpenSubKey(subKeys[k], false))
                        {
                            if (key != null)
                            {
                                string pv = key.GetValue("pv") as string;
                                if (!string.IsNullOrWhiteSpace(pv) && !string.Equals(pv.Trim(), "0.0.0.0", StringComparison.Ordinal))
                                {
                                    return pv.Trim();
                                }
                            }
                        }
                    }
                    catch
                    {
                    }
                }
            }
            return string.Empty;
        }

        private static string DetectDotNet10Version()
        {
            List<string> roots = new List<string>();
            string pf = Environment.GetFolderPath(Environment.SpecialFolder.ProgramFiles);
            if (!string.IsNullOrEmpty(pf))
            {
                roots.Add(Path.Combine(pf, "dotnet"));
            }
            string envRoot = Environment.GetEnvironmentVariable("DOTNET_ROOT");
            if (!string.IsNullOrWhiteSpace(envRoot))
            {
                roots.Add(envRoot.Trim());
            }
            roots.Add(@"C:\Program Files\dotnet");

            string[] fxNames = new string[]
            {
                "Microsoft.WindowsDesktop.App",
                "Microsoft.NETCore.App"
            };

            for (int r = 0; r < roots.Count; r++)
            {
                string root = roots[r];
                if (string.IsNullOrEmpty(root) || !Directory.Exists(root))
                {
                    continue;
                }

                for (int f = 0; f < fxNames.Length; f++)
                {
                    string fxDir = Path.Combine(root, "shared", fxNames[f]);
                    if (!Directory.Exists(fxDir))
                    {
                        continue;
                    }
                    try
                    {
                        string[] matches = Directory.GetDirectories(fxDir, "10.*");
                        if (matches.Length > 0)
                        {
                            Array.Sort(matches, StringComparer.OrdinalIgnoreCase);
                            return Path.GetFileName(matches[matches.Length - 1]);
                        }
                    }
                    catch
                    {
                    }
                }
            }
            return string.Empty;
        }
#endif
    }

#if INSTALLER_PACKAGE
    internal delegate void InstallProgressCallback(int doneEntries, int totalEntries, string statusText);

    internal static class InstallEngine
    {
        public static bool IsUpgradeTarget(string dir)
        {
            if (string.IsNullOrWhiteSpace(dir))
            {
                return false;
            }
            try
            {
                string norm = SetupCore.NormalizeDir(dir);
                return File.Exists(Path.Combine(norm, SetupConstants.MainExeName))
                    || File.Exists(Path.Combine(norm, SetupConstants.ManifestFileName));
            }
            catch
            {
                return false;
            }
        }

        public static void RunInstall(InstallOptions options, InstallProgressCallback onProgress)
        {
            string installDir = SetupCore.NormalizeDir(options.TargetDir);
            if (!SetupCore.IsSafeInstallDirectory(installDir))
            {
                throw new InvalidOperationException("Thư mục cài đặt không hợp lệ hoặc là thư mục hệ thống: " + options.TargetDir);
            }

            Report(onProgress, 0, 100, "Đang dừng phiên bản ANTI CLI TOOL đang chạy…");
            SetupCore.TerminateRunningProcesses(null);

            Directory.CreateDirectory(installDir);
            string fullRoot = SetupCore.EnsureTrailingSeparator(Path.GetFullPath(installDir));
            string manifestPath = Path.Combine(installDir, SetupConstants.ManifestFileName);
            List<string> oldFiles = SetupCore.ReadManifestLines(manifestPath);

            List<string> newFiles = new List<string>();
            HashSet<string> newFileSet = new HashSet<string>(StringComparer.OrdinalIgnoreCase);
            long totalBytes = 0;

            using (Stream payloadStream = NativeThemeHelper.OpenEmbeddedResource(SetupConstants.PayloadResourceName))
            {
                if (payloadStream == null)
                {
                    throw new InvalidOperationException("Không tìm thấy gói dữ liệu cài đặt nhúng (" + SetupConstants.PayloadResourceName + ").");
                }

                using (ZipArchive archive = new ZipArchive(payloadStream, ZipArchiveMode.Read))
                {
                    int totalEntries = archive.Entries.Count;
                    int doneEntries = 0;

                    for (int i = 0; i < totalEntries; i++)
                    {
                        ZipArchiveEntry entry = archive.Entries[i];
                        string relPath = entry.FullName.Replace('/', Path.DirectorySeparatorChar).TrimStart(Path.DirectorySeparatorChar);
                        if (string.IsNullOrEmpty(relPath))
                        {
                            doneEntries++;
                            continue;
                        }

                        string destPath = Path.GetFullPath(Path.Combine(fullRoot, relPath));
                        if (!destPath.StartsWith(fullRoot, StringComparison.OrdinalIgnoreCase))
                        {
                            throw new InvalidOperationException("Phát hiện đường dẫn không an toàn trong gói nén: " + entry.FullName);
                        }

                        if (entry.FullName.EndsWith("/", StringComparison.Ordinal)
                            || entry.FullName.EndsWith("\\", StringComparison.Ordinal))
                        {
                            Directory.CreateDirectory(destPath);
                            doneEntries++;
                            continue;
                        }

                        string parentDir = Path.GetDirectoryName(destPath);
                        if (!string.IsNullOrEmpty(parentDir))
                        {
                            Directory.CreateDirectory(parentDir);
                        }

                        using (Stream entryStream = entry.Open())
                        using (FileStream fs = new FileStream(destPath, FileMode.Create, FileAccess.Write, FileShare.None))
                        {
                            entryStream.CopyTo(fs);
                        }

                        FileInfo fi = new FileInfo(destPath);
                        totalBytes += fi.Length;
                        newFiles.Add(relPath);
                        newFileSet.Add(relPath);
                        doneEntries++;

                        if (doneEntries == totalEntries || (doneEntries % 5) == 0)
                        {
                            int pct = totalEntries > 0 ? (int)Math.Min(90, Math.Round((doneEntries * 85.0) / totalEntries)) : 85;
                            Report(onProgress, pct, 100, "Đang giải nén: " + entry.Name);
                        }
                    }
                }
            }

            Report(onProgress, 90, 100, "Đang dọn tệp cũ và lưu danh sách cài đặt…");
            for (int i = 0; i < oldFiles.Count; i++)
            {
                string oldRel = oldFiles[i].Replace('/', Path.DirectorySeparatorChar).TrimStart(Path.DirectorySeparatorChar);
                if (string.IsNullOrEmpty(oldRel) || newFileSet.Contains(oldRel))
                {
                    continue;
                }
                string oldFull = Path.GetFullPath(Path.Combine(fullRoot, oldRel));
                if (!oldFull.StartsWith(fullRoot, StringComparison.OrdinalIgnoreCase))
                {
                    continue;
                }
                try
                {
                    if (File.Exists(oldFull))
                    {
                        File.Delete(oldFull);
                    }
                }
                catch
                {
                }
            }

            File.WriteAllLines(manifestPath, newFiles.ToArray(), new UTF8Encoding(false));

            string mainExePath = Path.Combine(installDir, SetupConstants.MainExeName);
            string uninstallExePath = Path.Combine(installDir, SetupConstants.UninstallExeName);
            string iconLocation = mainExePath + ",0";

            Report(onProgress, 94, 100, "Đang tạo lối tắt và cấu hình Windows…");
            if (options.CreateStartMenu)
            {
                SetupCore.CreateShortcut(
                    SetupCore.GetStartMenuShortcutPath(),
                    mainExePath,
                    installDir,
                    SetupConstants.AppDisplayName,
                    iconLocation);
            }

            if (options.CreateDesktop)
            {
                SetupCore.CreateShortcut(
                    SetupCore.GetDesktopShortcutPath(),
                    mainExePath,
                    installDir,
                    SetupConstants.AppDisplayName,
                    iconLocation);
            }

            if (!options.NoRegistry)
            {
                WriteRegistryEntries(installDir, mainExePath, uninstallExePath, totalBytes, options.RunAtStartup);
            }

            if (options.LaunchAfterInstall && File.Exists(mainExePath))
            {
                Report(onProgress, 98, 100, "Đang mở ANTI CLI TOOL…");
                ProcessStartInfo psi = new ProcessStartInfo();
                psi.FileName = mainExePath;
                psi.WorkingDirectory = installDir;
                psi.UseShellExecute = true;
                Process.Start(psi);
            }

            Report(onProgress, 100, 100, "Cài đặt hoàn tất.");
        }

        private static void WriteRegistryEntries(
            string installDir,
            string mainExePath,
            string uninstallExePath,
            long totalBytes,
            bool runAtStartup)
        {
            string versionStr = NativeThemeHelper.GetAppVersionString();
            int estimatedKb = (int)Math.Max(1L, (totalBytes + 1023L) / 1024L);

            using (RegistryKey uninstallKey = Registry.CurrentUser.CreateSubKey(SetupConstants.UninstallRegPath))
            {
                if (uninstallKey != null)
                {
                    uninstallKey.SetValue("DisplayName", SetupConstants.AppDisplayName, RegistryValueKind.String);
                    uninstallKey.SetValue("DisplayVersion", versionStr, RegistryValueKind.String);
                    uninstallKey.SetValue("Publisher", SetupConstants.PublisherName, RegistryValueKind.String);
                    uninstallKey.SetValue("InstallLocation", installDir, RegistryValueKind.String);
                    uninstallKey.SetValue("DisplayIcon", mainExePath + ",0", RegistryValueKind.String);
                    uninstallKey.SetValue("UninstallString", "\"" + uninstallExePath + "\"", RegistryValueKind.String);
                    uninstallKey.SetValue("QuietUninstallString", "\"" + uninstallExePath + "\" /S", RegistryValueKind.String);
                    uninstallKey.SetValue("EstimatedSize", estimatedKb, RegistryValueKind.DWord);
                    uninstallKey.SetValue("NoModify", 1, RegistryValueKind.DWord);
                    uninstallKey.SetValue("NoRepair", 1, RegistryValueKind.DWord);
                    uninstallKey.SetValue("InstallDate", DateTime.Now.ToString("yyyyMMdd"), RegistryValueKind.String);
                }
            }

            string[] appPathNames = new string[] { "AntiCliTool.exe", SetupConstants.MainExeName };
            for (int i = 0; i < appPathNames.Length; i++)
            {
                using (RegistryKey appKey = Registry.CurrentUser.CreateSubKey(SetupConstants.AppPathsBase + "\\" + appPathNames[i]))
                {
                    if (appKey != null)
                    {
                        appKey.SetValue(string.Empty, mainExePath, RegistryValueKind.String);
                        appKey.SetValue("Path", installDir, RegistryValueKind.String);
                    }
                }
            }

            using (RegistryKey runKey = Registry.CurrentUser.CreateSubKey(SetupConstants.RunRegPath))
            {
                if (runKey != null)
                {
                    if (runAtStartup)
                    {
                        runKey.SetValue(SetupConstants.AppId, "\"" + mainExePath + "\"", RegistryValueKind.String);
                    }
                    else
                    {
                        runKey.DeleteValue(SetupConstants.AppId, false);
                    }
                }
            }
        }

        private static void Report(InstallProgressCallback cb, int val, int max, string msg)
        {
            if (cb != null)
            {
                cb(val, max, msg);
            }
        }
    }

    internal sealed class InstallerForm : Form
    {
        private readonly InstallOptions _options;
        private readonly Label _titleLabel;
        private readonly Label _versionPill;
        private readonly TextBox _dirBox;
        private readonly Button _browseButton;
        private readonly CheckBox _chkStartMenu;
        private readonly CheckBox _chkDesktop;
        private readonly CheckBox _chkLaunch;
        private readonly CheckBox _chkStartup;
        private readonly ProgressBar _progressBar;
        private readonly Label _statusLabel;
        private readonly Button _cancelButton;
        private readonly Button _installButton;
        private bool _isInstalling;
        private bool _isCompleted;

        public InstallerForm(InstallOptions options)
        {
            _options = options;

            Text = SetupConstants.AppDisplayName + " — Trình cài đặt";
            Icon = NativeThemeHelper.LoadAppIcon();
            AutoScaleMode = AutoScaleMode.Dpi;
            AutoScaleDimensions = new SizeF(96f, 96f);
            FormBorderStyle = FormBorderStyle.FixedDialog;
            MaximizeBox = false;
            MinimizeBox = true;
            BackColor = SetupPalette.Bg;
            ForeColor = SetupPalette.Text;
            Font = new Font("Segoe UI", 9.5f);
            ClientSize = new Size(580, 468);

            if (!string.IsNullOrEmpty(_options.RenderPreviewPath))
            {
                StartPosition = FormStartPosition.Manual;
                Location = new Point(-3200, -3200);
                ShowInTaskbar = false;
            }
            else
            {
                StartPosition = FormStartPosition.CenterScreen;
            }

            // Header card
            Panel headerCard = NativeThemeHelper.CreateBorderedPanel(20, 16, 540, 80, SetupPalette.Surface, SetupPalette.Border);
            Controls.Add(headerCard);

            PictureBox iconBox = new PictureBox();
            iconBox.Location = new Point(16, 16);
            iconBox.Size = new Size(48, 48);
            iconBox.SizeMode = PictureBoxSizeMode.Zoom;
            iconBox.Image = NativeThemeHelper.LoadAppBitmap(48);
            headerCard.Controls.Add(iconBox);

            bool isUpgrade = InstallEngine.IsUpgradeTarget(_options.TargetDir);
            _titleLabel = new Label();
            _titleLabel.Location = new Point(78, 13);
            _titleLabel.Size = new Size(344, 28);
            _titleLabel.Font = new Font("Segoe UI", 13.5f, FontStyle.Bold);
            _titleLabel.ForeColor = SetupPalette.Text;
            _titleLabel.BackColor = SetupPalette.Surface;
            _titleLabel.Text = isUpgrade ? "Cập nhật ANTI CLI TOOL" : "Cài đặt ANTI CLI TOOL";
            headerCard.Controls.Add(_titleLabel);

            _versionPill = new Label();
            _versionPill.Location = new Point(432, 16);
            _versionPill.Size = new Size(92, 24);
            _versionPill.Font = new Font("Segoe UI", 8.5f, FontStyle.Bold);
            _versionPill.BackColor = SetupPalette.EmeraldPillBg;
            _versionPill.ForeColor = SetupPalette.EmeraldPillFg;
            _versionPill.TextAlign = ContentAlignment.MiddleCenter;
            _versionPill.Text = "v" + NativeThemeHelper.GetAppVersionString();
            headerCard.Controls.Add(_versionPill);

            Label subtitleLabel = new Label();
            subtitleLabel.Location = new Point(78, 45);
            subtitleLabel.Size = new Size(446, 22);
            subtitleLabel.Font = new Font("Segoe UI", 9.5f);
            subtitleLabel.ForeColor = SetupPalette.Muted;
            subtitleLabel.BackColor = SetupPalette.Surface;
            subtitleLabel.Text = "Trình quản lý tài khoản AGY độc lập cho Windows";
            headerCard.Controls.Add(subtitleLabel);

            // Folder section
            Label dirLabel = new Label();
            dirLabel.Location = new Point(20, 108);
            dirLabel.Size = new Size(280, 22);
            dirLabel.Font = new Font("Segoe UI", 9.5f, FontStyle.Bold);
            dirLabel.ForeColor = SetupPalette.Text;
            dirLabel.BackColor = SetupPalette.Bg;
            dirLabel.Text = "Thư mục cài đặt";
            Controls.Add(dirLabel);

            Panel dirBoxPanel = NativeThemeHelper.CreateBorderedPanel(20, 134, 438, 32, SetupPalette.Surface, SetupPalette.Border);
            Controls.Add(dirBoxPanel);

            _dirBox = new TextBox();
            _dirBox.Location = new Point(10, 6);
            _dirBox.Size = new Size(418, 20);
            _dirBox.BorderStyle = BorderStyle.None;
            _dirBox.BackColor = SetupPalette.Surface;
            _dirBox.ForeColor = SetupPalette.Text;
            _dirBox.Font = new Font("Segoe UI", 9.5f);
            _dirBox.Text = _options.TargetDir;
            _dirBox.TextChanged += delegate
            {
                bool upg = InstallEngine.IsUpgradeTarget(_dirBox.Text);
                _titleLabel.Text = upg ? "Cập nhật ANTI CLI TOOL" : "Cài đặt ANTI CLI TOOL";
            };
            dirBoxPanel.Controls.Add(_dirBox);

            _browseButton = NativeThemeHelper.CreateStyledButton("Chọn…", 466, 134, 94, 32, false, SetupPalette.Emerald, SetupPalette.EmeraldHover);
            _browseButton.Click += OnBrowseClick;
            Controls.Add(_browseButton);

            // Options card
            Panel optionsCard = NativeThemeHelper.CreateBorderedPanel(20, 180, 540, 132, SetupPalette.Surface, SetupPalette.Border);
            Controls.Add(optionsCard);

            _chkStartMenu = CreateOptionCheckBox("Tạo lối tắt trong Start Menu (mở nhanh bằng phím Win)", 16, 12, _options.CreateStartMenu);
            _chkDesktop = CreateOptionCheckBox("Tạo biểu tượng ngoài Desktop", 16, 41, _options.CreateDesktop);
            _chkLaunch = CreateOptionCheckBox("Mở ANTI CLI TOOL sau khi cài xong", 16, 70, _options.LaunchAfterInstall);
            _chkStartup = CreateOptionCheckBox("Khởi động cùng Windows", 16, 99, _options.RunAtStartup);

            optionsCard.Controls.Add(_chkStartMenu);
            optionsCard.Controls.Add(_chkDesktop);
            optionsCard.Controls.Add(_chkLaunch);
            optionsCard.Controls.Add(_chkStartup);

            // Prerequisite status bar
            PrereqStatus prereq = SetupCore.DetectPrerequisites();
            bool allReady = prereq.HasWebView2 && prereq.HasDotNet10;
            Color prereqBg = allReady ? SetupPalette.Surface : SetupPalette.AmberBg;
            Color prereqBorder = allReady ? SetupPalette.Border : SetupPalette.AmberBorder;

            Panel prereqPanel = NativeThemeHelper.CreateBorderedPanel(20, 324, 540, 54, prereqBg, prereqBorder);
            Controls.Add(prereqPanel);

            Label prereqTitle = new Label();
            prereqTitle.Location = new Point(14, 7);
            prereqTitle.Size = new Size(512, 20);
            prereqTitle.Font = new Font("Segoe UI", 9f, FontStyle.Bold);
            prereqTitle.BackColor = prereqBg;
            prereqTitle.ForeColor = allReady ? SetupPalette.EmeraldPillFg : SetupPalette.AmberFg;
            prereqTitle.UseMnemonic = false;
            if (allReady)
            {
                prereqTitle.Text = "Môi trường sẵn sàng: WebView2 (" + prereq.WebView2Version + ") & .NET 10 (" + prereq.DotNet10Version + ")";
            }
            else
            {
                List<string> missing = new List<string>();
                if (!prereq.HasWebView2) missing.Add("WebView2 Evergreen");
                if (!prereq.HasDotNet10) missing.Add(".NET 10 Desktop Runtime");
                prereqTitle.Text = "Thiếu thành phần tùy chọn: " + string.Join(", ", missing.ToArray());
            }
            prereqPanel.Controls.Add(prereqTitle);

            Label prereqDetail = new Label();
            prereqDetail.Location = new Point(14, 28);
            prereqDetail.Size = new Size(512, 20);
            prereqDetail.Font = new Font("Segoe UI", 8.5f);
            prereqDetail.BackColor = prereqBg;
            prereqDetail.ForeColor = SetupPalette.Muted;
            prereqDetail.UseMnemonic = false;
            prereqDetail.Text = "ANTI CLI TOOL chạy độc lập. .NET 10 chỉ cần khi thêm tài khoản phụ.";
            prereqPanel.Controls.Add(prereqDetail);

            // Footer bar
            _statusLabel = new Label();
            _statusLabel.Location = new Point(20, 388);
            _statusLabel.Size = new Size(540, 20);
            _statusLabel.Font = new Font("Segoe UI", 9f);
            _statusLabel.ForeColor = SetupPalette.Muted;
            _statusLabel.BackColor = SetupPalette.Bg;
            _statusLabel.UseMnemonic = false;
            _statusLabel.Text = isUpgrade ? "Sẵn sàng cập nhật ANTI CLI TOOL." : "Sẵn sàng cài đặt vào thư mục đã chọn.";
            Controls.Add(_statusLabel);

            _progressBar = new ProgressBar();
            _progressBar.Location = new Point(20, 421);
            _progressBar.Size = new Size(310, 18);
            _progressBar.Minimum = 0;
            _progressBar.Maximum = 100;
            _progressBar.Value = 0;
            Controls.Add(_progressBar);

            _cancelButton = NativeThemeHelper.CreateStyledButton("Hủy", 342, 412, 96, 36, false, SetupPalette.Emerald, SetupPalette.EmeraldHover);
            _cancelButton.Click += delegate
            {
                if (!_isInstalling)
                {
                    Close();
                }
            };
            Controls.Add(_cancelButton);

            _installButton = NativeThemeHelper.CreateStyledButton(isUpgrade ? "Cập nhật" : "Cài đặt", 448, 412, 112, 36, true, SetupPalette.Emerald, SetupPalette.EmeraldHover);
            _installButton.Click += OnInstallClick;
            Controls.Add(_installButton);

            AcceptButton = _installButton;
            CancelButton = _cancelButton;

            HandleCreated += delegate { NativeThemeHelper.ApplyDarkTitleBar(this); };
            Shown += delegate
            {
                NativeThemeHelper.ApplyDarkTitleBar(this);
                _dirBox.SelectionLength = 0;
                ActiveControl = _installButton;
                if (!string.IsNullOrEmpty(_options.RenderPreviewPath))
                {
                    NativeThemeHelper.CapturePreviewAndClose(this, _options.RenderPreviewPath);
                }
            };
            FormClosing += delegate(object sender, FormClosingEventArgs e)
            {
                if (_isInstalling)
                {
                    e.Cancel = true;
                }
            };
        }

        private CheckBox CreateOptionCheckBox(string text, int x, int y, bool isChecked)
        {
            CheckBox chk = new CheckBox();
            chk.Location = new Point(x, y);
            chk.Size = new Size(508, 25);
            chk.Text = text;
            chk.Checked = isChecked;
            chk.BackColor = SetupPalette.Surface;
            chk.ForeColor = SetupPalette.Text;
            chk.Font = new Font("Segoe UI", 9.5f);
            chk.Cursor = Cursors.Hand;
            return chk;
        }

        private void OnBrowseClick(object sender, EventArgs e)
        {
            using (FolderBrowserDialog dlg = new FolderBrowserDialog())
            {
                dlg.Description = "Chọn thư mục cài đặt ANTI CLI TOOL";
                dlg.SelectedPath = _dirBox.Text;
                dlg.ShowNewFolderButton = true;
                if (dlg.ShowDialog(this) == DialogResult.OK && !string.IsNullOrWhiteSpace(dlg.SelectedPath))
                {
                    string selected = SetupCore.NormalizeDir(dlg.SelectedPath);
                    if (!string.Equals(Path.GetFileName(selected), SetupConstants.AppId, StringComparison.OrdinalIgnoreCase))
                    {
                        selected = Path.Combine(selected, SetupConstants.AppId);
                    }
                    _dirBox.Text = selected;
                }
            }
        }

        private void OnInstallClick(object sender, EventArgs e)
        {
            if (_isCompleted)
            {
                Close();
                return;
            }
            if (_isInstalling)
            {
                return;
            }

            string target = SetupCore.NormalizeDir(_dirBox.Text);
            if (!SetupCore.IsSafeInstallDirectory(target))
            {
                MessageBox.Show(
                    this,
                    "Vui lòng chọn một thư mục riêng cho ứng dụng (không dùng ổ đĩa gốc hoặc thư mục hệ thống Windows/UserProfile/LocalAppData).",
                    SetupConstants.AppDisplayName,
                    MessageBoxButtons.OK,
                    MessageBoxIcon.Warning);
                return;
            }

            _options.TargetDir = target;
            _options.CreateStartMenu = _chkStartMenu.Checked;
            _options.CreateDesktop = _chkDesktop.Checked;
            _options.LaunchAfterInstall = _chkLaunch.Checked;
            _options.RunAtStartup = _chkStartup.Checked;

            SetInputsEnabled(false);
            _isInstalling = true;
            _progressBar.Value = 5;
            _statusLabel.ForeColor = SetupPalette.Muted;
            _statusLabel.Text = "Đang chuẩn bị cài đặt…";

            Thread worker = new Thread(new ThreadStart(RunInstallWorker));
            worker.IsBackground = true;
            worker.Start();
        }

        private void RunInstallWorker()
        {
            try
            {
                InstallEngine.RunInstall(_options, delegate(int val, int max, string msg)
                {
                    if (!IsDisposed)
                    {
                        BeginInvoke(new MethodInvoker(delegate
                        {
                            if (!IsDisposed)
                            {
                                _progressBar.Value = Math.Max(0, Math.Min(100, val));
                                _statusLabel.Text = msg;
                            }
                        }));
                    }
                });

                if (!IsDisposed)
                {
                    BeginInvoke(new MethodInvoker(delegate
                    {
                        _isInstalling = false;
                        _isCompleted = true;
                        _progressBar.Value = 100;
                        _statusLabel.ForeColor = SetupPalette.EmeraldPillFg;
                        _statusLabel.Text = "Đã cài đặt ANTI CLI TOOL thành công.";
                        _installButton.Enabled = true;
                        _installButton.Text = "Hoàn tất";
                        _cancelButton.Enabled = false;
                    }));
                }
            }
            catch (Exception ex)
            {
                if (!IsDisposed)
                {
                    BeginInvoke(new MethodInvoker(delegate
                    {
                        _isInstalling = false;
                        _progressBar.Value = 0;
                        _statusLabel.ForeColor = SetupPalette.AmberFg;
                        _statusLabel.Text = "Lỗi cài đặt: " + ex.Message;
                        SetInputsEnabled(true);
                        MessageBox.Show(
                            this,
                            "Không thể hoàn tất cài đặt:\n" + ex.Message,
                            SetupConstants.AppDisplayName,
                            MessageBoxButtons.OK,
                            MessageBoxIcon.Error);
                    }));
                }
            }
        }

        private void SetInputsEnabled(bool enabled)
        {
            _dirBox.Enabled = enabled;
            _browseButton.Enabled = enabled;
            _chkStartMenu.Enabled = enabled;
            _chkDesktop.Enabled = enabled;
            _chkLaunch.Enabled = enabled;
            _chkStartup.Enabled = enabled;
            _installButton.Enabled = enabled;
            _cancelButton.Enabled = enabled;
        }
    }
#endif

#if UNINSTALLER_ONLY
    internal delegate void UninstallProgressCallback(int pct, string msg);

    internal static class UninstallEngine
    {
        public static string GetDefaultUninstallDir()
        {
            string baseDir = AppDomain.CurrentDomain.BaseDirectory;
            return SetupCore.NormalizeDir(baseDir);
        }

        public static void RunUninstall(UninstallOptions options, UninstallProgressCallback onProgress)
        {
            string installDir = SetupCore.NormalizeDir(options.TargetDir);
            if (!SetupCore.IsSafeInstallDirectory(installDir))
            {
                throw new InvalidOperationException("Thư mục gỡ cài đặt không an toàn: " + options.TargetDir);
            }

            string manifestPath = Path.Combine(installDir, SetupConstants.ManifestFileName);
            if (!File.Exists(manifestPath))
            {
                throw new InvalidOperationException("Không tìm thấy tệp danh sách cài đặt (" + SetupConstants.ManifestFileName + ") trong: " + installDir);
            }

            Report(onProgress, 10, "Đang đóng ANTI CLI TOOL nếu đang chạy…");
            SetupCore.TerminateRunningProcesses(installDir);

            string fullRoot = SetupCore.EnsureTrailingSeparator(Path.GetFullPath(installDir));

            Report(onProgress, 30, "Đang xóa lối tắt và thông tin đăng ký Windows…");
            TryDeleteShortcutIfPointsTo(SetupCore.GetStartMenuShortcutPath(), fullRoot);
            TryDeleteShortcutIfPointsTo(SetupCore.GetDesktopShortcutPath(), fullRoot);

            if (!options.NoRegistry)
            {
                DeleteRegistryEntries();
            }

            Report(onProgress, 55, "Đang xóa tệp ứng dụng…");
            List<string> files = SetupCore.ReadManifestLines(manifestPath);
            for (int i = 0; i < files.Count; i++)
            {
                string rel = files[i].Replace('/', Path.DirectorySeparatorChar).TrimStart(Path.DirectorySeparatorChar);
                if (string.IsNullOrEmpty(rel))
                {
                    continue;
                }
                if (string.Equals(rel, SetupConstants.UninstallExeName, StringComparison.OrdinalIgnoreCase))
                {
                    continue;
                }
                string fullFile = Path.GetFullPath(Path.Combine(fullRoot, rel));
                if (!fullFile.StartsWith(fullRoot, StringComparison.OrdinalIgnoreCase))
                {
                    continue;
                }
                try
                {
                    if (File.Exists(fullFile))
                    {
                        File.Delete(fullFile);
                    }
                }
                catch
                {
                }
            }

            try
            {
                if (File.Exists(manifestPath))
                {
                    File.Delete(manifestPath);
                }
            }
            catch
            {
            }

            PruneEmptySubdirectories(installDir);

            if (options.PurgeData)
            {
                Report(onProgress, 85, "Đang xóa dữ liệu tài khoản người dùng…");
                string accountsDir = SetupCore.GetAccountsDataDirectory();
                try
                {
                    if (Directory.Exists(accountsDir))
                    {
                        Directory.Delete(accountsDir, true);
                    }
                }
                catch
                {
                }
            }

            Report(onProgress, 95, "Đang lên lịch dọn dẹp trình gỡ cài đặt…");
            ScheduleSelfCleanup(installDir);
            Report(onProgress, 100, "Gỡ cài đặt hoàn tất.");
        }

        private static void TryDeleteShortcutIfPointsTo(string lnkPath, string fullRoot)
        {
            if (!File.Exists(lnkPath))
            {
                return;
            }
            try
            {
                string target = SetupCore.GetShortcutTarget(lnkPath);
                if (!string.IsNullOrEmpty(target))
                {
                    string fullTarget = Path.GetFullPath(target);
                    if (fullTarget.StartsWith(fullRoot, StringComparison.OrdinalIgnoreCase))
                    {
                        File.Delete(lnkPath);
                    }
                }
            }
            catch
            {
            }
        }

        private static void DeleteRegistryEntries()
        {
            try
            {
                Registry.CurrentUser.DeleteSubKeyTree(SetupConstants.UninstallRegPath, false);
            }
            catch
            {
            }

            string[] appPathNames = new string[] { "AntiCliTool.exe", SetupConstants.MainExeName };
            for (int i = 0; i < appPathNames.Length; i++)
            {
                try
                {
                    Registry.CurrentUser.DeleteSubKeyTree(SetupConstants.AppPathsBase + "\\" + appPathNames[i], false);
                }
                catch
                {
                }
            }

            try
            {
                using (RegistryKey runKey = Registry.CurrentUser.OpenSubKey(SetupConstants.RunRegPath, true))
                {
                    if (runKey != null)
                    {
                        runKey.DeleteValue(SetupConstants.AppId, false);
                    }
                }
            }
            catch
            {
            }
        }

        private static void PruneEmptySubdirectories(string rootDir)
        {
            try
            {
                string[] dirs = Directory.GetDirectories(rootDir, "*", SearchOption.AllDirectories);
                Array.Sort(dirs, delegate(string a, string b) { return b.Length.CompareTo(a.Length); });
                for (int i = 0; i < dirs.Length; i++)
                {
                    try
                    {
                        if (Directory.Exists(dirs[i]) && Directory.GetFileSystemEntries(dirs[i]).Length == 0)
                        {
                            Directory.Delete(dirs[i], false);
                        }
                    }
                    catch
                    {
                    }
                }
            }
            catch
            {
            }
        }

        private static void ScheduleSelfCleanup(string installDir)
        {
            string uninstallExe = Path.Combine(installDir, SetupConstants.UninstallExeName);
            string cmdArgs = string.Format(
                "/c ping 127.0.0.1 -n 3 >nul & del /f /q \"{0}\" & rmdir \"{1}\"",
                uninstallExe,
                installDir);

            ProcessStartInfo psi = new ProcessStartInfo();
            psi.FileName = "cmd.exe";
            psi.Arguments = cmdArgs;
            psi.WorkingDirectory = Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData);
            psi.CreateNoWindow = true;
            psi.WindowStyle = ProcessWindowStyle.Hidden;
            psi.UseShellExecute = false;
            try
            {
                Process.Start(psi);
            }
            catch
            {
            }
        }

        private static void Report(UninstallProgressCallback cb, int pct, string msg)
        {
            if (cb != null)
            {
                cb(pct, msg);
            }
        }
    }

    internal sealed class UninstallForm : Form
    {
        private readonly UninstallOptions _options;
        private readonly CheckBox _chkPurgeData;
        private readonly ProgressBar _progressBar;
        private readonly Label _statusLabel;
        private readonly Button _cancelButton;
        private readonly Button _uninstallButton;
        private bool _isWorking;
        private bool _isCompleted;

        public UninstallForm(UninstallOptions options)
        {
            _options = options;

            Text = SetupConstants.AppDisplayName + " — Gỡ cài đặt";
            Icon = NativeThemeHelper.LoadAppIcon();
            AutoScaleMode = AutoScaleMode.Dpi;
            AutoScaleDimensions = new SizeF(96f, 96f);
            FormBorderStyle = FormBorderStyle.FixedDialog;
            MaximizeBox = false;
            MinimizeBox = true;
            BackColor = SetupPalette.Bg;
            ForeColor = SetupPalette.Text;
            Font = new Font("Segoe UI", 9.5f);
            ClientSize = new Size(540, 340);

            if (!string.IsNullOrEmpty(_options.RenderPreviewPath))
            {
                StartPosition = FormStartPosition.Manual;
                Location = new Point(-3200, -3200);
                ShowInTaskbar = false;
            }
            else
            {
                StartPosition = FormStartPosition.CenterScreen;
            }

            Panel headerCard = NativeThemeHelper.CreateBorderedPanel(20, 16, 500, 76, SetupPalette.Surface, SetupPalette.Border);
            Controls.Add(headerCard);

            PictureBox iconBox = new PictureBox();
            iconBox.Location = new Point(16, 14);
            iconBox.Size = new Size(48, 48);
            iconBox.SizeMode = PictureBoxSizeMode.Zoom;
            iconBox.Image = NativeThemeHelper.LoadAppBitmap(48);
            headerCard.Controls.Add(iconBox);

            Label titleLabel = new Label();
            titleLabel.Location = new Point(78, 13);
            titleLabel.Size = new Size(406, 26);
            titleLabel.Font = new Font("Segoe UI", 13f, FontStyle.Bold);
            titleLabel.ForeColor = SetupPalette.Text;
            titleLabel.BackColor = SetupPalette.Surface;
            titleLabel.Text = "Gỡ cài đặt ANTI CLI TOOL";
            headerCard.Controls.Add(titleLabel);

            Label subtitleLabel = new Label();
            subtitleLabel.Location = new Point(78, 43);
            subtitleLabel.Size = new Size(406, 22);
            subtitleLabel.Font = new Font("Segoe UI", 9f);
            subtitleLabel.ForeColor = SetupPalette.Muted;
            subtitleLabel.BackColor = SetupPalette.Surface;
            subtitleLabel.UseMnemonic = false;
            subtitleLabel.AutoEllipsis = true;
            subtitleLabel.Text = "Thư mục: " + _options.TargetDir;
            headerCard.Controls.Add(subtitleLabel);

            Panel bodyCard = NativeThemeHelper.CreateBorderedPanel(20, 106, 500, 140, SetupPalette.Surface, SetupPalette.Border);
            Controls.Add(bodyCard);

            Label noteLabel = new Label();
            noteLabel.Location = new Point(16, 14);
            noteLabel.Size = new Size(468, 44);
            noteLabel.Font = new Font("Segoe UI", 9.5f);
            noteLabel.ForeColor = SetupPalette.Text;
            noteLabel.BackColor = SetupPalette.Surface;
            noteLabel.UseMnemonic = false;
            noteLabel.Text = "Ứng dụng, lối tắt và mục đăng ký Windows sẽ được gỡ bỏ. Dữ liệu tài khoản trong %LOCALAPPDATA%\\agy-accounts được giữ lại mặc định.";
            bodyCard.Controls.Add(noteLabel);

            _chkPurgeData = new CheckBox();
            _chkPurgeData.Location = new Point(16, 72);
            _chkPurgeData.Size = new Size(468, 26);
            _chkPurgeData.Text = "Xóa luôn dữ liệu tài khoản (%LOCALAPPDATA%\\agy-accounts)";
            _chkPurgeData.Checked = _options.PurgeData;
            _chkPurgeData.BackColor = SetupPalette.Surface;
            _chkPurgeData.ForeColor = SetupPalette.AmberFg;
            _chkPurgeData.Font = new Font("Segoe UI", 9.5f);
            _chkPurgeData.Cursor = Cursors.Hand;
            bodyCard.Controls.Add(_chkPurgeData);

            Label warnLabel = new Label();
            warnLabel.Location = new Point(36, 102);
            warnLabel.Size = new Size(448, 22);
            warnLabel.Font = new Font("Segoe UI", 8.5f);
            warnLabel.ForeColor = SetupPalette.Muted;
            warnLabel.BackColor = SetupPalette.Surface;
            warnLabel.Text = "Chỉ chọn mục trên nếu bạn muốn xóa sạch toàn bộ cấu hình tài khoản đã lưu.";
            bodyCard.Controls.Add(warnLabel);

            _statusLabel = new Label();
            _statusLabel.Location = new Point(20, 260);
            _statusLabel.Size = new Size(500, 20);
            _statusLabel.Font = new Font("Segoe UI", 9f);
            _statusLabel.ForeColor = SetupPalette.Muted;
            _statusLabel.BackColor = SetupPalette.Bg;
            _statusLabel.Text = "Nhấn Gỡ cài đặt để bắt đầu.";
            Controls.Add(_statusLabel);

            _progressBar = new ProgressBar();
            _progressBar.Location = new Point(20, 293);
            _progressBar.Size = new Size(270, 18);
            _progressBar.Minimum = 0;
            _progressBar.Maximum = 100;
            _progressBar.Value = 0;
            Controls.Add(_progressBar);

            _cancelButton = NativeThemeHelper.CreateStyledButton("Hủy", 302, 284, 96, 36, false, SetupPalette.Danger, SetupPalette.DangerHover);
            _cancelButton.Click += delegate
            {
                if (!_isWorking)
                {
                    Close();
                }
            };
            Controls.Add(_cancelButton);

            _uninstallButton = NativeThemeHelper.CreateStyledButton("Gỡ cài đặt", 408, 284, 112, 36, true, SetupPalette.Danger, SetupPalette.DangerHover);
            _uninstallButton.Click += OnUninstallClick;
            Controls.Add(_uninstallButton);

            AcceptButton = _uninstallButton;
            CancelButton = _cancelButton;

            HandleCreated += delegate { NativeThemeHelper.ApplyDarkTitleBar(this); };
            Shown += delegate
            {
                NativeThemeHelper.ApplyDarkTitleBar(this);
                if (!string.IsNullOrEmpty(_options.RenderPreviewPath))
                {
                    NativeThemeHelper.CapturePreviewAndClose(this, _options.RenderPreviewPath);
                }
            };
            FormClosing += delegate(object sender, FormClosingEventArgs e)
            {
                if (_isWorking)
                {
                    e.Cancel = true;
                }
            };
        }

        private void OnUninstallClick(object sender, EventArgs e)
        {
            if (_isCompleted)
            {
                Close();
                return;
            }
            if (_isWorking)
            {
                return;
            }

            _options.PurgeData = _chkPurgeData.Checked;
            _isWorking = true;
            _chkPurgeData.Enabled = false;
            _uninstallButton.Enabled = false;
            _cancelButton.Enabled = false;
            _progressBar.Value = 5;
            _statusLabel.Text = "Đang gỡ cài đặt…";

            Thread worker = new Thread(new ThreadStart(RunUninstallWorker));
            worker.IsBackground = true;
            worker.Start();
        }

        private void RunUninstallWorker()
        {
            try
            {
                UninstallEngine.RunUninstall(_options, delegate(int pct, string msg)
                {
                    if (!IsDisposed)
                    {
                        BeginInvoke(new MethodInvoker(delegate
                        {
                            if (!IsDisposed)
                            {
                                _progressBar.Value = Math.Max(0, Math.Min(100, pct));
                                _statusLabel.Text = msg;
                            }
                        }));
                    }
                });

                if (!IsDisposed)
                {
                    BeginInvoke(new MethodInvoker(delegate
                    {
                        _isWorking = false;
                        _isCompleted = true;
                        _progressBar.Value = 100;
                        _statusLabel.ForeColor = SetupPalette.EmeraldPillFg;
                        _statusLabel.Text = "Đã gỡ cài đặt ANTI CLI TOOL.";
                        _uninstallButton.Enabled = true;
                        _uninstallButton.Text = "Đóng";
                    }));
                }
            }
            catch (Exception ex)
            {
                if (!IsDisposed)
                {
                    BeginInvoke(new MethodInvoker(delegate
                    {
                        _isWorking = false;
                        _progressBar.Value = 0;
                        _statusLabel.ForeColor = SetupPalette.AmberFg;
                        _statusLabel.Text = "Lỗi: " + ex.Message;
                        _chkPurgeData.Enabled = true;
                        _uninstallButton.Enabled = true;
                        _cancelButton.Enabled = true;
                        MessageBox.Show(
                            this,
                            "Không thể gỡ cài đặt:\n" + ex.Message,
                            SetupConstants.AppDisplayName,
                            MessageBoxButtons.OK,
                            MessageBoxIcon.Error);
                    }));
                }
            }
        }
    }
#endif

    internal static class Program
    {
        [STAThread]
        private static int Main(string[] args)
        {
            Application.EnableVisualStyles();
            Application.SetCompatibleTextRenderingDefault(false);

#if UNINSTALLER_ONLY
            return RunUninstallerMain(args);
#else
            return RunInstallerMain(args);
#endif
        }

#if INSTALLER_PACKAGE
        private static int RunInstallerMain(string[] args)
        {
            InstallOptions options = ParseInstallArgs(args);

            if (options.Silent)
            {
                try
                {
                    InstallEngine.RunInstall(options, null);
                    return 0;
                }
                catch (Exception ex)
                {
                    Console.Error.WriteLine(ex.Message);
                    return 1;
                }
            }

            using (InstallerForm form = new InstallerForm(options))
            {
                Application.Run(form);
            }
            return Environment.ExitCode;
        }

        private static InstallOptions ParseInstallArgs(string[] args)
        {
            InstallOptions options = new InstallOptions();
            options.TargetDir = SetupCore.GetDefaultInstallDirectory();

            for (int i = 0; i < args.Length; i++)
            {
                string arg = args[i];
                if (string.Equals(arg, "/S", StringComparison.OrdinalIgnoreCase)
                    || string.Equals(arg, "--silent", StringComparison.OrdinalIgnoreCase))
                {
                    options.Silent = true;
                }
                else if (string.Equals(arg, "--no-desktop", StringComparison.OrdinalIgnoreCase))
                {
                    options.CreateDesktop = false;
                }
                else if (string.Equals(arg, "--no-startmenu", StringComparison.OrdinalIgnoreCase))
                {
                    options.CreateStartMenu = false;
                }
                else if (string.Equals(arg, "--startup", StringComparison.OrdinalIgnoreCase))
                {
                    options.RunAtStartup = true;
                }
                else if (string.Equals(arg, "--no-launch", StringComparison.OrdinalIgnoreCase))
                {
                    options.LaunchAfterInstall = false;
                }
                else if (string.Equals(arg, "--launch", StringComparison.OrdinalIgnoreCase))
                {
                    options.LaunchAfterInstall = true;
                }
                else if (string.Equals(arg, "--no-registry", StringComparison.OrdinalIgnoreCase))
                {
                    options.NoRegistry = true;
                }
                else if (string.Equals(arg, "--dir", StringComparison.OrdinalIgnoreCase) && i + 1 < args.Length)
                {
                    options.TargetDir = SetupCore.NormalizeDir(args[++i]);
                }
                else if (arg.StartsWith("--dir=", StringComparison.OrdinalIgnoreCase))
                {
                    options.TargetDir = SetupCore.NormalizeDir(arg.Substring(6));
                }
                else if (string.Equals(arg, "--render-preview", StringComparison.OrdinalIgnoreCase) && i + 1 < args.Length)
                {
                    options.RenderPreviewPath = args[++i];
                }
                else if (arg.StartsWith("--render-preview=", StringComparison.OrdinalIgnoreCase))
                {
                    options.RenderPreviewPath = arg.Substring(17);
                }
            }
            return options;
        }
#endif

#if UNINSTALLER_ONLY
        private static int RunUninstallerMain(string[] args)
        {
            UninstallOptions options = ParseUninstallArgs(args);

            if (options.Silent)
            {
                try
                {
                    UninstallEngine.RunUninstall(options, null);
                    return 0;
                }
                catch (Exception ex)
                {
                    Console.Error.WriteLine(ex.Message);
                    return 1;
                }
            }

            using (UninstallForm form = new UninstallForm(options))
            {
                Application.Run(form);
            }
            return Environment.ExitCode;
        }

        private static UninstallOptions ParseUninstallArgs(string[] args)
        {
            UninstallOptions options = new UninstallOptions();
            options.TargetDir = UninstallEngine.GetDefaultUninstallDir();

            for (int i = 0; i < args.Length; i++)
            {
                string arg = args[i];
                if (string.Equals(arg, "/S", StringComparison.OrdinalIgnoreCase)
                    || string.Equals(arg, "--silent", StringComparison.OrdinalIgnoreCase))
                {
                    options.Silent = true;
                }
                else if (string.Equals(arg, "--purge-data", StringComparison.OrdinalIgnoreCase))
                {
                    options.PurgeData = true;
                }
                else if (string.Equals(arg, "--no-registry", StringComparison.OrdinalIgnoreCase))
                {
                    options.NoRegistry = true;
                }
                else if (string.Equals(arg, "--dir", StringComparison.OrdinalIgnoreCase) && i + 1 < args.Length)
                {
                    options.TargetDir = SetupCore.NormalizeDir(args[++i]);
                }
                else if (arg.StartsWith("--dir=", StringComparison.OrdinalIgnoreCase))
                {
                    options.TargetDir = SetupCore.NormalizeDir(arg.Substring(6));
                }
                else if (string.Equals(arg, "--render-preview", StringComparison.OrdinalIgnoreCase) && i + 1 < args.Length)
                {
                    options.RenderPreviewPath = args[++i];
                }
                else if (arg.StartsWith("--render-preview=", StringComparison.OrdinalIgnoreCase))
                {
                    options.RenderPreviewPath = arg.Substring(17);
                }
            }
            return options;
        }
#endif
    }
}
