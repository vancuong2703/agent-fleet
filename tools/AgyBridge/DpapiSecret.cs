using System.ComponentModel;
using System.Runtime.InteropServices;
using System.Security.Cryptography;
using System.Text;

namespace AgyBridge;

/// <summary>
/// Protects and unprotects per-account secrets using Windows DPAPI (crypt32.dll) without external packages.
/// </summary>
public static class DpapiSecret
{
    private const uint CRYPTPROTECT_UI_FORBIDDEN = 0x1;
    private const string EntropyPrefix = "FleetAgyAccount:";

    [StructLayout(LayoutKind.Sequential)]
    private struct DATA_BLOB
    {
        public int cbData;
        public IntPtr pbData;
    }

    [DllImport("crypt32.dll", SetLastError = true, CharSet = CharSet.Unicode)]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static extern bool CryptProtectData(
        ref DATA_BLOB pDataIn,
        string? szDataDescr,
        ref DATA_BLOB pOptionalEntropy,
        IntPtr pvReserved,
        IntPtr pPromptStruct,
        uint dwFlags,
        out DATA_BLOB pDataOut);

    [DllImport("crypt32.dll", SetLastError = true, CharSet = CharSet.Unicode)]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static extern bool CryptUnprotectData(
        ref DATA_BLOB pDataIn,
        IntPtr ppszDataDescr,
        ref DATA_BLOB pOptionalEntropy,
        IntPtr pvReserved,
        IntPtr pPromptStruct,
        uint dwFlags,
        out DATA_BLOB pDataOut);

    [DllImport("kernel32.dll", SetLastError = true)]
    private static extern IntPtr LocalFree(IntPtr hMem);

    public static void ProtectToFile(string path, string secret, string accountId)
    {
        if (string.IsNullOrWhiteSpace(path))
            throw new ArgumentException("Secret file path cannot be empty.", nameof(path));
        if (string.IsNullOrEmpty(secret))
            throw new ArgumentException("Secret cannot be empty.", nameof(secret));
        if (string.IsNullOrWhiteSpace(accountId))
            throw new ArgumentException("Account ID cannot be empty.", nameof(accountId));

        byte[] plainBytes = Encoding.UTF8.GetBytes(secret);
        byte[] entropyBytes = Encoding.UTF8.GetBytes(EntropyPrefix + accountId);

        var inBlob = default(DATA_BLOB);
        var entropyBlob = default(DATA_BLOB);
        var outBlob = default(DATA_BLOB);

        try
        {
            inBlob = AllocBlob(plainBytes);
            entropyBlob = AllocBlob(entropyBytes);

            if (!CryptProtectData(
                    ref inBlob,
                    null,
                    ref entropyBlob,
                    IntPtr.Zero,
                    IntPtr.Zero,
                    CRYPTPROTECT_UI_FORBIDDEN,
                    out outBlob))
            {
                int err = Marshal.GetLastWin32Error();
                throw new Win32Exception(err, $"CryptProtectData failed for account '{accountId}' (error {err}).");
            }

            byte[] encrypted = new byte[outBlob.cbData];
            if (outBlob.cbData > 0)
                Marshal.Copy(outBlob.pbData, encrypted, 0, outBlob.cbData);

            string fullPath = Path.GetFullPath(path);
            string? dir = Path.GetDirectoryName(fullPath);
            if (!string.IsNullOrEmpty(dir))
                Directory.CreateDirectory(dir);

            string tmpPath = $"{fullPath}.tmp.{Environment.ProcessId}";
            File.WriteAllBytes(tmpPath, encrypted);
            File.Move(tmpPath, fullPath, overwrite: true);
        }
        finally
        {
            CryptographicOperations.ZeroMemory(plainBytes);
            FreeUnmanagedBlob(ref inBlob, zeroMemory: true);
            FreeUnmanagedBlob(ref entropyBlob, zeroMemory: false);
            if (outBlob.pbData != IntPtr.Zero)
                LocalFree(outBlob.pbData);
        }
    }

    public static string UnprotectFromFile(string path, string accountId)
    {
        if (string.IsNullOrWhiteSpace(path))
            throw new ArgumentException("Secret file path cannot be empty.", nameof(path));
        if (string.IsNullOrWhiteSpace(accountId))
            throw new ArgumentException("Account ID cannot be empty.", nameof(accountId));
        if (!File.Exists(path))
            throw new FileNotFoundException($"DPAPI secret file not found for account '{accountId}'.", path);

        byte[] encryptedBytes = File.ReadAllBytes(path);
        if (encryptedBytes.Length == 0)
            throw new InvalidDataException($"DPAPI secret file for account '{accountId}' is empty.");

        byte[] entropyBytes = Encoding.UTF8.GetBytes(EntropyPrefix + accountId);
        byte[]? plainBytes = null;

        var inBlob = default(DATA_BLOB);
        var entropyBlob = default(DATA_BLOB);
        var outBlob = default(DATA_BLOB);

        try
        {
            inBlob = AllocBlob(encryptedBytes);
            entropyBlob = AllocBlob(entropyBytes);

            if (!CryptUnprotectData(
                    ref inBlob,
                    IntPtr.Zero,
                    ref entropyBlob,
                    IntPtr.Zero,
                    IntPtr.Zero,
                    CRYPTPROTECT_UI_FORBIDDEN,
                    out outBlob))
            {
                int err = Marshal.GetLastWin32Error();
                throw new Win32Exception(err, $"CryptUnprotectData failed for account '{accountId}' (error {err}).");
            }

            plainBytes = new byte[outBlob.cbData];
            if (outBlob.cbData > 0)
                Marshal.Copy(outBlob.pbData, plainBytes, 0, outBlob.cbData);

            return Encoding.UTF8.GetString(plainBytes);
        }
        finally
        {
            if (plainBytes != null)
                CryptographicOperations.ZeroMemory(plainBytes);
            FreeUnmanagedBlob(ref inBlob, zeroMemory: false);
            FreeUnmanagedBlob(ref entropyBlob, zeroMemory: false);
            if (outBlob.pbData != IntPtr.Zero)
            {
                ZeroNativeMemory(outBlob.pbData, outBlob.cbData);
                LocalFree(outBlob.pbData);
            }
        }
    }

    private static DATA_BLOB AllocBlob(byte[] bytes)
    {
        if (bytes.Length == 0)
            return new DATA_BLOB { cbData = 0, pbData = IntPtr.Zero };

        IntPtr ptr = Marshal.AllocHGlobal(bytes.Length);
        Marshal.Copy(bytes, 0, ptr, bytes.Length);
        return new DATA_BLOB { cbData = bytes.Length, pbData = ptr };
    }

    private static void FreeUnmanagedBlob(ref DATA_BLOB blob, bool zeroMemory)
    {
        if (blob.pbData == IntPtr.Zero)
            return;
        if (zeroMemory)
            ZeroNativeMemory(blob.pbData, blob.cbData);
        Marshal.FreeHGlobal(blob.pbData);
        blob.pbData = IntPtr.Zero;
        blob.cbData = 0;
    }

    private static void ZeroNativeMemory(IntPtr ptr, int length)
    {
        for (int i = 0; i < length; i++)
            Marshal.WriteByte(ptr, i, 0);
    }
}
