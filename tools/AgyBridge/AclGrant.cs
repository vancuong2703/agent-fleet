using System.Diagnostics;

namespace AgyBridge;

/// <summary>
/// Validates workspace directory safety and grants secondary Windows users ACL access to workspaces and linked roots.
/// </summary>
public static class AclGrant
{
    public static bool IsSafeTargetDirectory(string? path)
    {
        if (string.IsNullOrWhiteSpace(path))
            return false;

        string full;
        try
        {
            full = Path.GetFullPath(path.Trim());
        }
        catch
        {
            return false;
        }

        string root = Path.GetPathRoot(full) ?? string.Empty;
        string normalizedFull = TrimTrailingSeparators(full);
        string normalizedRoot = TrimTrailingSeparators(root);
        if (string.IsNullOrEmpty(normalizedFull) ||
            string.Equals(normalizedFull, normalizedRoot, StringComparison.OrdinalIgnoreCase))
        {
            return false;
        }

        if (IsSameOrSubdirectory(normalizedFull, Environment.GetFolderPath(Environment.SpecialFolder.Windows)) ||
            IsSameOrSubdirectory(normalizedFull, Environment.GetFolderPath(Environment.SpecialFolder.ProgramFiles)) ||
            IsSameOrSubdirectory(normalizedFull, Environment.GetFolderPath(Environment.SpecialFolder.ProgramFilesX86)) ||
            IsSameOrSubdirectory(normalizedFull, Environment.GetFolderPath(Environment.SpecialFolder.ApplicationData)))
        {
            return false;
        }

        string userProfile = TrimTrailingSeparators(Environment.GetFolderPath(Environment.SpecialFolder.UserProfile));
        if (!string.IsNullOrEmpty(userProfile) &&
            string.Equals(normalizedFull, userProfile, StringComparison.OrdinalIgnoreCase))
        {
            return false;
        }

        return true;
    }

    public static void EnsureWorkspaceAccess(string cwd, string windowsUser, IEnumerable<string>? extraDirs = null)
    {
        if (string.IsNullOrWhiteSpace(cwd))
            throw new DirectoryNotFoundException("Target workspace directory cannot be empty.");

        string fullCwd = Path.GetFullPath(cwd);
        if (!Directory.Exists(fullCwd))
            throw new DirectoryNotFoundException($"Target workspace directory does not exist: {fullCwd}");

        if (string.IsNullOrWhiteSpace(windowsUser))
            return;

        var dirs = new HashSet<string>(StringComparer.OrdinalIgnoreCase);
        TryAddDirectory(dirs, fullCwd);
        CollectGitWorktreeDirs(dirs, fullCwd);
        CollectNodeModulesTarget(dirs, fullCwd);

        if (extraDirs != null)
        {
            foreach (string extra in extraDirs)
                TryAddDirectory(dirs, extra);
        }

        foreach (string dir in dirs)
        {
            if (!Directory.Exists(dir) || !IsSafeTargetDirectory(dir))
                continue;
            RunIcaclsGrant(dir, windowsUser);
        }
    }

    private static void CollectGitWorktreeDirs(HashSet<string> dirs, string cwd)
    {
        try
        {
            string dotGit = Path.Combine(cwd, ".git");
            if (!File.Exists(dotGit))
                return;

            string content = File.ReadAllText(dotGit).Trim();
            const string prefix = "gitdir:";
            if (!content.StartsWith(prefix, StringComparison.OrdinalIgnoreCase))
                return;

            string rawGitDir = content.Substring(prefix.Length).Trim();
            if (string.IsNullOrEmpty(rawGitDir))
                return;

            string gitDir = Path.GetFullPath(Path.IsPathRooted(rawGitDir) ? rawGitDir : Path.Combine(cwd, rawGitDir));
            string commonDirFile = Path.Combine(gitDir, "commondir");
            if (!File.Exists(commonDirFile))
                return;

            string rawCommonDir = File.ReadAllText(commonDirFile).Trim();
            if (string.IsNullOrEmpty(rawCommonDir))
                return;

            string mainGitDir = Path.GetFullPath(Path.IsPathRooted(rawCommonDir)
                ? rawCommonDir
                : Path.Combine(gitDir, rawCommonDir));
            TryAddDirectory(dirs, mainGitDir);

            string? mainRepoRoot = Path.GetDirectoryName(TrimTrailingSeparators(mainGitDir));
            if (!string.IsNullOrEmpty(mainRepoRoot))
                TryAddDirectory(dirs, mainRepoRoot);
        }
        catch
        {
            // Best-effort git worktree discovery.
        }
    }

    private static void CollectNodeModulesTarget(HashSet<string> dirs, string cwd)
    {
        try
        {
            string nodeModules = Path.Combine(cwd, "node_modules");
            if (!Directory.Exists(nodeModules))
                return;

            var info = new DirectoryInfo(nodeModules);
            if (string.IsNullOrWhiteSpace(info.LinkTarget))
                return;

            string target = Path.GetFullPath(Path.IsPathRooted(info.LinkTarget)
                ? info.LinkTarget
                : Path.Combine(cwd, info.LinkTarget));
            TryAddDirectory(dirs, target);
        }
        catch
        {
            // Best-effort junction/symlink discovery.
        }
    }

    private static void TryAddDirectory(HashSet<string> dirs, string? candidate)
    {
        if (string.IsNullOrWhiteSpace(candidate))
            return;
        try
        {
            dirs.Add(Path.GetFullPath(candidate.Trim()));
        }
        catch
        {
            // Ignore malformed paths.
        }
    }

    private static void RunIcaclsGrant(string dir, string windowsUser)
    {
        try
        {
            var psi = new ProcessStartInfo
            {
                FileName = "icacls.exe",
                Arguments = $"\"{dir}\" /grant \"{windowsUser}:(OI)(CI)M\" /grant \"{Environment.UserName}:(OI)(CI)F\" /Q",
                UseShellExecute = false,
                CreateNoWindow = true,
                RedirectStandardOutput = true,
                RedirectStandardError = true,
            };

            using var proc = Process.Start(psi);
            if (proc == null)
                return;

            if (!proc.WaitForExit(5000))
            {
                try { proc.Kill(entireProcessTree: true); } catch { }
            }
        }
        catch
        {
            // Best-effort ACL grant; never throw on non-critical directory errors.
        }
    }

    private static bool IsSameOrSubdirectory(string candidate, string? specialDir)
    {
        if (string.IsNullOrWhiteSpace(specialDir))
            return false;

        string normalized = TrimTrailingSeparators(Path.GetFullPath(specialDir));
        if (string.IsNullOrEmpty(normalized))
            return false;

        return string.Equals(candidate, normalized, StringComparison.OrdinalIgnoreCase) ||
               candidate.StartsWith(normalized + Path.DirectorySeparatorChar, StringComparison.OrdinalIgnoreCase);
    }

    private static string TrimTrailingSeparators(string path) =>
        path.TrimEnd(Path.DirectorySeparatorChar, Path.AltDirectorySeparatorChar);
}
