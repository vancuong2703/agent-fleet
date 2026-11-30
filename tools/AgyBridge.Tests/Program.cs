using System.Buffers.Binary;
using System.Diagnostics;
using System.Text;
using System.Text.Json;
using System.Text.Json.Serialization;
using AgyBridge;

namespace AgyBridge.Tests;

internal static class Program
{
    public static int Main(string[] args)
    {
        if (args.Length > 0 && args[0] == "--probe-target")
            return RunProbeTarget(args);

        if (string.Equals(Environment.GetEnvironmentVariable("AGY_TEST_AS_CHILD"), "1", StringComparison.Ordinal))
        {
            Console.Error.WriteLine("Probe target invoked without --probe-target.");
            return 99;
        }

        Console.OutputEncoding = new UTF8Encoding(false);
        var tests = new (string Name, Action Body)[]
        {
            ("RoundTrip_SpecialStringsAndEmpty", TestRoundTripSpecialStrings),
            ("RoundTrip_Sizes_5KB_30KB_1MB", TestPayloadSizesWithinLimit),
            ("Rejects_Over1MB_OnEncodeAndDecode", TestRejectsOver1MB),
            ("ReadFrame_OneByteTrickleStream", TestOneByteTrickleStream),
            ("ReadFrame_PreservesTrailingBinaryBytes", TestPreservesTrailingBytes),
            ("ReadFrame_RejectsMalformedHeadersAndPayloads", TestRejectsMalformedFrames),
            ("ReadFrame_TimeoutOnBlockingStream", TestTimeoutOnBlockingStream),
            ("WorkerSubprocess_PipeWorker30KBAndBinaryStdin", TestWorkerSubprocess30KBAndStdin),
            ("WorkerSubprocess_RejectsBadFramesExtraArgOverlengthAndTimeout", TestWorkerSubprocessErrors),
            ("Guards_WorkerCmdLine_SyncMismatch_LogonHints", TestWorkerCmdLineSyncAndHints),
        };

        int failed = 0;
        foreach ((string name, Action body) in tests)
        {
            try
            {
                body();
                Console.WriteLine($"[PASS] {name}");
            }
            catch (Exception ex)
            {
                failed++;
                Console.WriteLine($"[FAIL] {name}: {ex.GetType().Name}: {ex.Message}");
            }
        }

        Console.WriteLine($"Summary: {tests.Length - failed}/{tests.Length} passed, {failed} failed.");
        return failed == 0 ? 0 : 1;
    }

    private static int RunProbeTarget(string[] args)
    {
        using var ms = new MemoryStream();
        using Stream stdIn = Console.OpenStandardInput();
        byte[] buf = new byte[4096];
        while (true)
        {
            int n = stdIn.Read(buf, 0, buf.Length);
            if (n <= 0)
                break;
            ms.Write(buf, 0, n);
        }

        var result = new ProbeOutput
        {
            Argv = args,
            StdinBase64 = Convert.ToBase64String(ms.ToArray()),
        };

        byte[] outBytes = Encoding.UTF8.GetBytes(JsonSerializer.Serialize(result) + "\n");
        using Stream stdOut = Console.OpenStandardOutput();
        stdOut.Write(outBytes, 0, outBytes.Length);
        stdOut.Flush();

        Console.Error.WriteLine("probe-stderr-ok");
        Console.Error.Flush();

        return int.TryParse(Environment.GetEnvironmentVariable("PROBE_EXIT_CODE"), out int code) ? code : 0;
    }

    private static void TestRoundTripSpecialStrings()
    {
        var cases = new string[][]
        {
            Array.Empty<string>(),
            new[] { string.Empty },
            new[]
            {
                "hello world",
                "quote \"inside\" and \"\"double\"\"",
                "trailing-backslash\\",
                "two-backslashes\\\\",
                "line1\nline2\r\n\ttabbed",
                "Xin chào Đội ngũ kiểm thử tiếng Việt có dấu đầy đủ",
                "Emoji 🚀🧪✅🔥",
                "-p",
                "--model",
                "-",
                "mixed: -flag \"a\\b\\\"c\" \t Tiếng Việt 🎯\\",
            },
        };

        foreach (string[] expected in cases)
        {
            using var ms = new MemoryStream();
            ArgFrameCodec.WriteFrame(ms, expected);
            ms.Position = 0;
            string[] actual = ArgFrameCodec.ReadFrame(ms);
            AssertArgsEqual(expected, actual);
            AssertEqual(ms.Length, ms.Position, "Stream must stop cleanly right after frame.");
        }
    }

    private static void TestPayloadSizesWithinLimit()
    {
        foreach (int chars in new[] { 5 * 1024, 30 * 1024, ArgFrameCodec.MaxPayloadBytes - 4 })
        {
            string[] expected = new[] { new string('a', chars) };
            byte[] payload = ArgFrameCodec.EncodePayload(expected);
            if (chars == ArgFrameCodec.MaxPayloadBytes - 4)
                AssertEqual(ArgFrameCodec.MaxPayloadBytes, payload.Length, "Exact 1 MB JSON payload check.");

            using var ms = new MemoryStream();
            ArgFrameCodec.WriteFrame(ms, expected);
            ms.Position = 0;
            string[] actual = ArgFrameCodec.ReadFrame(ms);
            AssertArgsEqual(expected, actual);
        }
    }

    private static void TestRejectsOver1MB()
    {
        string[] overByOne = new[] { new string('a', ArgFrameCodec.MaxPayloadBytes - 3) };
        AssertThrows<InvalidDataException>(() => ArgFrameCodec.EncodePayload(overByOne), "EncodePayload > 1 MB");

        byte[] badLenFrame = new byte[ArgFrameCodec.HeaderSize];
        "AGYF"u8.CopyTo(badLenFrame);
        badLenFrame[4] = ArgFrameCodec.ProtocolVersion;
        BinaryPrimitives.WriteInt32LittleEndian(badLenFrame.AsSpan(5, 4), ArgFrameCodec.MaxPayloadBytes + 1);
        using var ms = new MemoryStream(badLenFrame);
        AssertThrows<InvalidDataException>(() => ArgFrameCodec.ReadFrame(ms), "ReadFrame > 1 MB header");
    }

    private static void TestOneByteTrickleStream()
    {
        string[] expected = new[] { "--output-format", "text", "-p", new string('x', 2048) + " Tiếng Việt \\\"" };
        byte[] frame = ArgFrameCodec.BuildFrame(expected);
        using var trickle = new OneByteReadStream(frame);
        string[] actual = ArgFrameCodec.ReadFrame(trickle, TimeSpan.FromSeconds(5));
        AssertArgsEqual(expected, actual);
    }

    private static void TestPreservesTrailingBytes()
    {
        string[] expectedArgs = new[] { "-p", "Xin chào 🚀", "end\\" };
        byte[] trailing = new byte[] { 0x00, 0x01, 0x7F, 0x80, 0xFE, 0xFF, 0x41, 0x00 };

        using var ms = new MemoryStream();
        ArgFrameCodec.WriteFrame(ms, expectedArgs);
        ms.Write(trailing, 0, trailing.Length);
        ms.Position = 0;

        string[] actualArgs = ArgFrameCodec.ReadFrame(ms);
        AssertArgsEqual(expectedArgs, actualArgs);

        byte[] rest = new byte[trailing.Length + 8];
        int read = ms.Read(rest, 0, rest.Length);
        AssertEqual(trailing.Length, read, "Remaining raw stdin byte count.");
        for (int i = 0; i < trailing.Length; i++)
            AssertEqual(trailing[i], rest[i], $"Trailing byte at index {i}.");
    }

    private static void TestRejectsMalformedFrames()
    {
        byte[] wrongMagic = ArgFrameCodec.BuildFrame(new[] { "ok" });
        wrongMagic[0] = (byte)'X';
        AssertReadInvalid<InvalidDataException>(wrongMagic, "wrong magic");

        byte[] wrongVersion = ArgFrameCodec.BuildFrame(new[] { "ok" });
        wrongVersion[4] = 2;
        AssertReadInvalid<InvalidDataException>(wrongVersion, "wrong version");

        byte[] zeroLen = new byte[ArgFrameCodec.HeaderSize];
        "AGYF"u8.CopyTo(zeroLen);
        zeroLen[4] = ArgFrameCodec.ProtocolVersion;
        BinaryPrimitives.WriteInt32LittleEndian(zeroLen.AsSpan(5, 4), 0);
        AssertReadInvalid<InvalidDataException>(zeroLen, "zero length");

        byte[] negLen = (byte[])zeroLen.Clone();
        BinaryPrimitives.WriteInt32LittleEndian(negLen.AsSpan(5, 4), -5);
        AssertReadInvalid<InvalidDataException>(negLen, "negative length");

        byte[] hugeLen = (byte[])zeroLen.Clone();
        BinaryPrimitives.WriteInt32LittleEndian(hugeLen.AsSpan(5, 4), int.MaxValue);
        AssertReadInvalid<InvalidDataException>(hugeLen, "int.MaxValue length");

        AssertReadInvalid<EndOfStreamException>(Array.Empty<byte>(), "empty EOF");
        AssertReadInvalid<EndOfStreamException>(new byte[] { (byte)'A', (byte)'G', (byte)'Y', (byte)'F', 1 }, "partial header EOF");

        byte[] truncatedPayload = new byte[ArgFrameCodec.HeaderSize + 10];
        "AGYF"u8.CopyTo(truncatedPayload);
        truncatedPayload[4] = ArgFrameCodec.ProtocolVersion;
        BinaryPrimitives.WriteInt32LittleEndian(truncatedPayload.AsSpan(5, 4), 50);
        AssertReadInvalid<EndOfStreamException>(truncatedPayload, "truncated payload EOF");

        AssertReadInvalid<InvalidDataException>(MakeRawFrame(new byte[] { 0xFF, 0xFE, 0x22 }), "invalid UTF-8");
        AssertReadInvalid<InvalidDataException>(MakeRawFrame("{}"u8.ToArray()), "JSON object");
        AssertReadInvalid<InvalidDataException>(MakeRawFrame("123"u8.ToArray()), "JSON number");
        AssertReadInvalid<InvalidDataException>(MakeRawFrame("[1,2]"u8.ToArray()), "JSON int array");
        AssertReadInvalid<InvalidDataException>(MakeRawFrame("[null]"u8.ToArray()), "JSON null element");
    }

    private static void TestTimeoutOnBlockingStream()
    {
        using var blocking = new BlockingNeverEndingStream();
        var sw = Stopwatch.StartNew();
        AssertThrows<TimeoutException>(
            () => ArgFrameCodec.ReadFrame(blocking, TimeSpan.FromMilliseconds(250)),
            "Blocking stream timeout");
        sw.Stop();
        AssertTrue(sw.ElapsedMilliseconds < 3000, $"Timeout took too long: {sw.ElapsedMilliseconds}ms");
    }

    private static void TestWorkerSubprocess30KBAndStdin()
    {
        string bridgeExe = LocateBuiltBridgeExe();
        string testExe = Environment.ProcessPath
            ?? throw new InvalidOperationException("Missing Environment.ProcessPath for AgyBridge.Tests.");

        string longBrief = string.Join(" ", Enumerable.Repeat("Nội dung thử dài 30KB Tiếng Việt 🚀 \\\"line\\\"\n", 620));
        AssertTrue(longBrief.Length > 28_000, $"Expected > 28K chars, got {longBrief.Length}");

        string[] workerSentArgs = new[] { "--probe-target", "--model", "gemini-4-neon-high", "-p", longBrief };
        byte[] trailingBytes = new byte[] { 0x00, 0xFF, 0x10, 0x20, 0x7F, 0x80 };

        var psi = new ProcessStartInfo
        {
            FileName = bridgeExe,
            UseShellExecute = false,
            RedirectStandardInput = true,
            RedirectStandardOutput = true,
            RedirectStandardError = true,
            CreateNoWindow = true,
        };
        psi.ArgumentList.Add("--pipe-worker");
        psi.Environment["FLEET_BRIDGE_TARGET"] = testExe;
        psi.Environment["AGY_TEST_AS_CHILD"] = "1";
        psi.Environment["PROBE_EXIT_CODE"] = "37";
        psi.Environment.Remove("FLEET_BRIDGE_PROFILE_MARKER");

        using var proc = Process.Start(psi) ?? throw new InvalidOperationException("Failed to start worker.");
        Task<string> outTask = proc.StandardOutput.ReadToEndAsync();
        Task<string> errTask = proc.StandardError.ReadToEndAsync();

        ArgFrameCodec.WriteFrame(proc.StandardInput.BaseStream, workerSentArgs);
        proc.StandardInput.BaseStream.Write(trailingBytes, 0, trailingBytes.Length);
        proc.StandardInput.BaseStream.Flush();
        proc.StandardInput.BaseStream.Close();

        AssertTrue(proc.WaitForExit(15_000), "Subprocess worker timed out.");
        Task.WaitAll(new Task[] { outTask, errTask }, 5000);

        AssertEqual(37, proc.ExitCode, $"Worker exit code mismatch. stderr={errTask.Result}");
        AssertTrue(errTask.Result.Contains("probe-stderr-ok", StringComparison.Ordinal), $"Missing probe stderr: {errTask.Result}");

        var parsed = JsonSerializer.Deserialize<ProbeOutput>(outTask.Result.Trim())
            ?? throw new InvalidOperationException($"Failed to parse child stdout JSON: {outTask.Result}");
        AssertArgsEqual(workerSentArgs, parsed.Argv ?? Array.Empty<string>());
        AssertEqual(Convert.ToBase64String(trailingBytes), parsed.StdinBase64 ?? string.Empty, "Binary stdin mismatch after 30KB frame.");
    }

    private static void TestWorkerSubprocessErrors()
    {
        string bridgeExe = LocateBuiltBridgeExe();
        string testExe = Environment.ProcessPath
            ?? throw new InvalidOperationException("Missing Environment.ProcessPath.");

        // 1. Bad magic
        RunWorkerExpectFail(bridgeExe, testExe, new[] { "--pipe-worker" }, Encoding.ASCII.GetBytes("BADMAGIC123"), 5000);
        // 2. Premature EOF
        RunWorkerExpectFail(bridgeExe, testExe, new[] { "--pipe-worker" }, new byte[] { (byte)'A', (byte)'G', (byte)'Y', (byte)'F', 1 }, 5000);
        // 3. Extra CLI arg rejected
        RunWorkerExpectFail(bridgeExe, testExe, new[] { "--pipe-worker", "-p" }, ArgFrameCodec.BuildFrame(new[] { "--probe-target" }), 5000);
        // 4. Child command line over 32,512 chars rejected with length in stderr
        byte[] overCmdFrame = ArgFrameCodec.BuildFrame(new[] { "--probe-target", "-p", new string('z', 33_000) });
        string overErr = RunWorkerExpectFail(bridgeExe, testExe, new[] { "--pipe-worker" }, overCmdFrame, 5000);
        AssertTrue(overErr.Contains("32", StringComparison.Ordinal), $"Expected limit/length diagnostic, got: {overErr}");

        // 5. Silent stdin times out cleanly without hanging
        var psi = new ProcessStartInfo
        {
            FileName = bridgeExe,
            UseShellExecute = false,
            RedirectStandardInput = true,
            RedirectStandardOutput = true,
            RedirectStandardError = true,
            CreateNoWindow = true,
        };
        psi.ArgumentList.Add("--pipe-worker");
        psi.Environment["FLEET_BRIDGE_TARGET"] = testExe;
        psi.Environment["AGY_TEST_AS_CHILD"] = "1";
        psi.Environment["FLEET_BRIDGE_FRAME_TIMEOUT_MS"] = "350";
        psi.Environment.Remove("FLEET_BRIDGE_PROFILE_MARKER");

        var sw = Stopwatch.StartNew();
        using var proc = Process.Start(psi) ?? throw new InvalidOperationException("Failed to start timeout worker.");
        Task<string> errTask = proc.StandardError.ReadToEndAsync();
        AssertTrue(proc.WaitForExit(5000), "Worker hung waiting on silent stdin.");
        sw.Stop();
        AssertTrue(proc.ExitCode != 0, "Worker should exit non-zero on frame timeout.");
        AssertTrue(sw.ElapsedMilliseconds < 4000, $"Worker timeout took {sw.ElapsedMilliseconds}ms.");
    }

    private static void TestWorkerCmdLineSyncAndHints()
    {
        string pipeCmd = global::AgyBridge.Program.BuildWorkerCommandLine(@"C:\ProgramData\FleetAgy\bin\AgyBridge.exe", isHeadless: true);
        string conptyCmd = global::AgyBridge.Program.BuildWorkerCommandLine(@"C:\ProgramData\FleetAgy\bin\AgyBridge.exe", isHeadless: false);
        AssertTrue(pipeCmd.Length < 1024 && pipeCmd.Contains("--pipe-worker", StringComparison.Ordinal), $"Bad pipe cmdline: {pipeCmd}");
        AssertTrue(conptyCmd.Length < 1024 && conptyCmd.Contains("--conpty-worker", StringComparison.Ordinal), $"Bad conpty cmdline: {conptyCmd}");

        string tmpDir = Path.Combine(Path.GetTempPath(), $"agybridge-sync-test-{Guid.NewGuid():N}");
        Directory.CreateDirectory(tmpDir);
        try
        {
            string selfExe = Path.Combine(tmpDir, "agy2.exe");
            string sharedExe = Path.Combine(tmpDir, "AgyBridge.exe");
            File.WriteAllBytes(selfExe, Encoding.UTF8.GetBytes("NEW-BRIDGE-VERSION"));
            File.WriteAllBytes(sharedExe, Encoding.UTF8.GetBytes("OLD-BRIDGE-VERSION"));

            // Lock sharedExe so overwrite fails -> must return false and clear Vietnamese error
            using (new FileStream(sharedExe, FileMode.Open, FileAccess.Read, FileShare.Read))
            {
                bool okLocked = global::AgyBridge.Program.TrySyncSharedWorkerBinary(selfExe, sharedExe, out _, out string? syncErr);
                AssertTrue(!okLocked, "Locked mismatched shared binary must fail sync.");
                AssertTrue(syncErr != null && syncErr.Contains("đóng các phiên agy phụ", StringComparison.Ordinal), $"Unexpected mismatch error: {syncErr}");
            }

            // Unlocked -> must sync and match bytes
            bool okUnlocked = global::AgyBridge.Program.TrySyncSharedWorkerBinary(selfExe, sharedExe, out string workerOut, out string? syncErr2);
            AssertTrue(okUnlocked && syncErr2 == null, $"Unlocked sync failed: {syncErr2}");
            AssertEqual(sharedExe, workerOut, "Synced worker path");
            AssertTrue(File.ReadAllBytes(selfExe).SequenceEqual(File.ReadAllBytes(sharedExe)), "Synced bytes mismatch");
        }
        finally
        {
            try { Directory.Delete(tmpDir, recursive: true); } catch { }
        }

        AssertTrue(!ConPtyWorker.TryValidateTargetCommandLine("agy.exe", new[] { "-p", new string('a', 33_000) }, out int badLen, out string? lenErr) && badLen > 32_512 && lenErr != null && lenErr.Contains(badLen.ToString(), StringComparison.Ordinal), "Overlength validation failed.");
        AssertTrue(ConPtyWorker.TryValidateTargetCommandLine("agy.exe", new[] { "-p", "ok" }, out _, out _), "Short cmdline validation failed.");

        foreach (int code in new[] { 87, 206, -2147024809 })
        {
            string desc = global::AgyBridge.Program.DescribeLogonFailure("agy2", "fleet_agy_2", code, "param error");
            AssertTrue(!desc.Contains($"(mã {code})", StringComparison.Ordinal), $"Expected specific hint rather than generic fallback for code {code}: {desc}");
        }
    }

    private static string RunWorkerExpectFail(string bridgeExe, string testExe, string[] workerArgs, byte[] stdinBytes, int waitMs)
    {
        var psi = new ProcessStartInfo
        {
            FileName = bridgeExe,
            UseShellExecute = false,
            RedirectStandardInput = true,
            RedirectStandardOutput = true,
            RedirectStandardError = true,
            CreateNoWindow = true,
        };
        foreach (string a in workerArgs)
            psi.ArgumentList.Add(a);
        psi.Environment["FLEET_BRIDGE_TARGET"] = testExe;
        psi.Environment["AGY_TEST_AS_CHILD"] = "1";
        psi.Environment.Remove("FLEET_BRIDGE_PROFILE_MARKER");

        using var proc = Process.Start(psi) ?? throw new InvalidOperationException("Failed to start worker.");
        Task<string> errTask = proc.StandardError.ReadToEndAsync();
        if (stdinBytes.Length > 0)
            proc.StandardInput.BaseStream.Write(stdinBytes, 0, stdinBytes.Length);
        proc.StandardInput.BaseStream.Flush();
        proc.StandardInput.BaseStream.Close();

        AssertTrue(proc.WaitForExit(waitMs), "Worker error case timed out.");
        errTask.Wait(3000);
        AssertTrue(proc.ExitCode != 0, $"Expected non-zero exit for invalid worker input, got 0. stderr={errTask.Result}");
        return errTask.Result;
    }

    private static string LocateBuiltBridgeExe()
    {
        string beside = Path.Combine(AppContext.BaseDirectory, "AgyBridge.exe");
        if (File.Exists(beside))
            return beside;
        string sibling = Path.GetFullPath(Path.Combine(
            AppContext.BaseDirectory, "..", "..", "..", "..",
            "AgyBridge", "bin", "Release", "net10.0-windows", "win-x64", "AgyBridge.exe"));
        if (File.Exists(sibling))
            return sibling;
        throw new FileNotFoundException($"Could not locate AgyBridge.exe near {AppContext.BaseDirectory}");
    }

    private static byte[] MakeRawFrame(byte[] payload)
    {
        byte[] frame = new byte[ArgFrameCodec.HeaderSize + payload.Length];
        "AGYF"u8.CopyTo(frame);
        frame[4] = ArgFrameCodec.ProtocolVersion;
        BinaryPrimitives.WriteInt32LittleEndian(frame.AsSpan(5, 4), payload.Length);
        payload.CopyTo(frame, ArgFrameCodec.HeaderSize);
        return frame;
    }

    private static void AssertReadInvalid<TException>(byte[] bytes, string label) where TException : Exception
    {
        using var ms = new MemoryStream(bytes);
        AssertThrows<TException>(() => ArgFrameCodec.ReadFrame(ms), label);
    }

    private static void AssertThrows<TException>(Action action, string label) where TException : Exception
    {
        try
        {
            action();
        }
        catch (TException)
        {
            return;
        }
        catch (Exception ex)
        {
            throw new InvalidOperationException($"{label}: expected {typeof(TException).Name}, got {ex.GetType().Name}: {ex.Message}");
        }
        throw new InvalidOperationException($"{label}: expected {typeof(TException).Name}, but no exception was thrown.");
    }

    private static void AssertArgsEqual(string[] expected, string[] actual)
    {
        AssertEqual(expected.Length, actual.Length, "Argv count mismatch.");
        for (int i = 0; i < expected.Length; i++)
            AssertEqual(expected[i], actual[i], $"Argv[{i}] mismatch.");
    }

    private static void AssertEqual<T>(T expected, T actual, string message)
    {
        if (!EqualityComparer<T>.Default.Equals(expected, actual))
            throw new InvalidOperationException($"{message} Expected=<{expected}> Actual=<{actual}>");
    }

    private static void AssertTrue(bool condition, string message)
    {
        if (!condition)
            throw new InvalidOperationException(message);
    }

    private sealed class ProbeOutput
    {
        [JsonPropertyName("argv")]
        public string[]? Argv { get; set; }

        [JsonPropertyName("stdinBase64")]
        public string? StdinBase64 { get; set; }
    }

    private sealed class OneByteReadStream : Stream
    {
        private readonly byte[] _data;
        private int _pos;

        public OneByteReadStream(byte[] data) => _data = data;
        public override bool CanRead => true;
        public override bool CanSeek => false;
        public override bool CanWrite => false;
        public override long Length => _data.Length;
        public override long Position { get => _pos; set => throw new NotSupportedException(); }
        public override void Flush() { }
        public override long Seek(long offset, SeekOrigin origin) => throw new NotSupportedException();
        public override void SetLength(long value) => throw new NotSupportedException();
        public override void Write(byte[] buffer, int offset, int count) => throw new NotSupportedException();

        public override int Read(byte[] buffer, int offset, int count)
        {
            if (count <= 0 || _pos >= _data.Length) return 0;
            buffer[offset] = _data[_pos++];
            return 1;
        }

        public override ValueTask<int> ReadAsync(Memory<byte> buffer, CancellationToken cancellationToken = default)
        {
            if (buffer.Length == 0 || _pos >= _data.Length) return ValueTask.FromResult(0);
            buffer.Span[0] = _data[_pos++];
            return ValueTask.FromResult(1);
        }
    }

    private sealed class BlockingNeverEndingStream : Stream
    {
        public override bool CanRead => true;
        public override bool CanSeek => false;
        public override bool CanWrite => false;
        public override long Length => 0;
        public override long Position { get => 0; set => throw new NotSupportedException(); }
        public override void Flush() { }
        public override long Seek(long offset, SeekOrigin origin) => throw new NotSupportedException();
        public override void SetLength(long value) => throw new NotSupportedException();
        public override void Write(byte[] buffer, int offset, int count) => throw new NotSupportedException();

        public override int Read(byte[] buffer, int offset, int count)
        {
            Thread.Sleep(Timeout.InfiniteTimeSpan);
            return 0;
        }

        public override async ValueTask<int> ReadAsync(Memory<byte> buffer, CancellationToken cancellationToken = default)
        {
            await Task.Delay(Timeout.InfiniteTimeSpan, cancellationToken).ConfigureAwait(false);
            return 0;
        }
    }
}
