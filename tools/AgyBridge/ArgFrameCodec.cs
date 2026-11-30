using System.Buffers.Binary;
using System.Diagnostics;
using System.Text;
using System.Text.Json;

namespace AgyBridge;

internal static class ArgFrameCodec
{
    public const int HeaderSize = 9;
    public const byte ProtocolVersion = 1;
    public const int MaxPayloadBytes = 1_048_576;
    public static readonly TimeSpan DefaultReadTimeout = TimeSpan.FromSeconds(10);

    private static ReadOnlySpan<byte> Magic => "AGYF"u8;

    public static byte[] EncodePayload(IReadOnlyList<string> args)
    {
        ArgumentNullException.ThrowIfNull(args);
        byte[] payload = JsonSerializer.SerializeToUtf8Bytes(args);
        if (payload.Length > MaxPayloadBytes)
            throw new InvalidDataException($"Encoded argument frame exceeds maximum size ({payload.Length} > {MaxPayloadBytes} bytes).");
        return payload;
    }

    public static byte[] BuildFrame(IReadOnlyList<string> args)
    {
        byte[] payload = EncodePayload(args);
        byte[] frame = new byte[HeaderSize + payload.Length];
        Magic.CopyTo(frame);
        frame[4] = ProtocolVersion;
        BinaryPrimitives.WriteInt32LittleEndian(frame.AsSpan(5, 4), payload.Length);
        payload.CopyTo(frame, HeaderSize);
        return frame;
    }

    public static void WriteFrame(Stream dst, IReadOnlyList<string> args)
    {
        ArgumentNullException.ThrowIfNull(dst);
        byte[] frame = BuildFrame(args);
        dst.Write(frame, 0, frame.Length);
        dst.Flush();
    }

    public static string[] ReadFrame(Stream src, TimeSpan? timeout = null)
    {
        ArgumentNullException.ThrowIfNull(src);
        TimeSpan effectiveTimeout = timeout ?? DefaultReadTimeout;
        var sw = Stopwatch.StartNew();

        byte[] header = new byte[HeaderSize];
        ReadExact(src, header, sw, effectiveTimeout);

        if (!header.AsSpan(0, 4).SequenceEqual(Magic))
            throw new InvalidDataException("Invalid argument frame magic header.");

        if (header[4] != ProtocolVersion)
            throw new InvalidDataException($"Unsupported argument frame version: {header[4]}.");

        int payloadLen = BinaryPrimitives.ReadInt32LittleEndian(header.AsSpan(5, 4));
        if (payloadLen < 1 || payloadLen > MaxPayloadBytes)
            throw new InvalidDataException($"Invalid argument frame payload length: {payloadLen}.");

        byte[] payload = new byte[payloadLen];
        ReadExact(src, payload, sw, effectiveTimeout);

        string json;
        try
        {
            json = new UTF8Encoding(false, throwOnInvalidBytes: true).GetString(payload);
        }
        catch (DecoderFallbackException ex)
        {
            throw new InvalidDataException("Argument frame payload contains invalid UTF-8.", ex);
        }

        try
        {
            using JsonDocument doc = JsonDocument.Parse(json);
            if (doc.RootElement.ValueKind != JsonValueKind.Array)
                throw new InvalidDataException("Argument frame JSON root must be an array.");

            int count = doc.RootElement.GetArrayLength();
            string[] result = new string[count];
            int i = 0;
            foreach (JsonElement elem in doc.RootElement.EnumerateArray())
            {
                if (elem.ValueKind != JsonValueKind.String)
                    throw new InvalidDataException($"Argument frame element at index {i} must be a string.");
                result[i++] = elem.GetString() ?? string.Empty;
            }
            return result;
        }
        catch (JsonException ex)
        {
            throw new InvalidDataException("Argument frame payload contains invalid JSON.", ex);
        }
    }

    private static void ReadExact(Stream src, byte[] buffer, Stopwatch sw, TimeSpan limit)
    {
        int offset = 0;
        while (offset < buffer.Length)
        {
            TimeSpan remaining = limit - sw.Elapsed;
            if (remaining <= TimeSpan.Zero)
                throw new TimeoutException($"Timed out reading argument frame after {limit.TotalMilliseconds:0}ms.");

            using var cts = new CancellationTokenSource();
            ValueTask<int> vt = src.ReadAsync(buffer.AsMemory(offset, buffer.Length - offset), cts.Token);
            int read;
            if (vt.IsCompletedSuccessfully)
            {
                read = vt.Result;
            }
            else
            {
                try
                {
                    read = vt.AsTask().WaitAsync(remaining).GetAwaiter().GetResult();
                }
                catch (TimeoutException)
                {
                    cts.Cancel();
                    throw;
                }
            }

            if (read == 0)
            {
                throw new EndOfStreamException(
                    offset == 0
                        ? "Unexpected end of stream while reading argument frame."
                        : $"Unexpected end of stream after reading {offset} of {buffer.Length} bytes.");
            }

            offset += read;
        }
    }
}
