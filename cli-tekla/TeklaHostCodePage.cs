using System;
using System.Runtime.InteropServices;
using System.Text;
using System.Text.Json.Nodes;

namespace AwareTekla;

/// <summary>Windows ANSI code page of the machine running the bridge and Tekla.</summary>
public static class TeklaHostCodePage
{
    const int Utf8 = 65001;
    const uint MbErrInvalidChars = 0x00000008;

    // Bake read-back and its outer receipt use the same measurement.
    static readonly Lazy<int> HostCodePage = new(() => (int)GetACP());

    public static int Read() => HostCodePage.Value;

    internal static void AddToReceipt(JsonObject receipt, int codePage)
    {
        string? name;
        try { name = Encoding.GetEncoding(codePage).WebName; }
        catch (ArgumentException) { name = null; }
        catch (NotSupportedException) { name = null; }

        receipt["ansi_code_page"] = codePage;
        receipt["ansi_code_page_name"] = name;
        receipt["ansi_code_page_is_utf8"] = codePage == Utf8;
    }

    internal static bool MatchesBestFitFold(int codePage, string input, string observed)
    {
        if (codePage <= 0 || codePage == Utf8 || input.Length == 0 || input == observed)
            return false;

        // Flags 0 allows the Windows best-fit table and the code page's default character.
        // Pass explicit lengths so embedded NULs still participate in the comparison.
        int byteCount = WideCharToMultiByte((uint)codePage, 0, input, input.Length, null, 0, IntPtr.Zero, IntPtr.Zero);
        if (byteCount == 0) return false;
        var bytes = new byte[byteCount];
        if (WideCharToMultiByte((uint)codePage, 0, input, input.Length, bytes, bytes.Length, IntPtr.Zero, IntPtr.Zero) != byteCount)
            return false;

        int charCount = MultiByteToWideChar((uint)codePage, MbErrInvalidChars, bytes, bytes.Length, null, 0);
        if (charCount == 0 || charCount != observed.Length) return false;
        var chars = new char[charCount];
        return MultiByteToWideChar((uint)codePage, MbErrInvalidChars, bytes, bytes.Length, chars, chars.Length) == charCount
            && string.Equals(new string(chars), observed, StringComparison.Ordinal);
    }

    [DllImport("kernel32.dll", ExactSpelling = true)]
    static extern uint GetACP();

    [DllImport("kernel32.dll", CharSet = CharSet.Unicode, ExactSpelling = true)]
    static extern int WideCharToMultiByte(uint codePage, uint flags, string text, int textLength,
        [Out] byte[]? bytes, int byteCapacity, IntPtr defaultChar, IntPtr usedDefaultChar);

    [DllImport("kernel32.dll", CharSet = CharSet.Unicode, ExactSpelling = true)]
    static extern int MultiByteToWideChar(uint codePage, uint flags, byte[] bytes, int byteCount,
        [Out] char[]? chars, int charCapacity);
}
