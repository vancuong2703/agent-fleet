using System.Drawing;
using System.Drawing.Drawing2D;
using System.Drawing.Imaging;
using System.Reflection;
using System.Runtime.InteropServices;

namespace AgyAccountManager;

internal static class AppIconHelper
{
    private static Icon? _appIcon;
    private static IntPtr _hIcon;

    [DllImport("user32.dll")]
    private static extern bool DestroyIcon(IntPtr handle);

    public static Icon AppIcon
    {
        get
        {
            if (_appIcon != null)
                return _appIcon;

            try
            {
                Assembly asm = Assembly.GetExecutingAssembly();
                string? resourceName = asm.GetManifestResourceNames()
                    .FirstOrDefault(n => n.EndsWith(".assets.anti-cli-tool.ico", StringComparison.OrdinalIgnoreCase));
                if (resourceName != null)
                {
                    using Stream? stream = asm.GetManifestResourceStream(resourceName);
                    if (stream != null)
                    {
                        _appIcon = new Icon(stream);
                        return _appIcon;
                    }
                }
            }
            catch
            {
                // Fall back to GDI-drawn icon if embedded .ico is missing or unreadable.
            }

            using var bmp = new Bitmap(32, 32, PixelFormat.Format32bppArgb);
            using (Graphics g = Graphics.FromImage(bmp))
            {
                g.Clear(Color.Transparent);
                g.SmoothingMode = SmoothingMode.AntiAlias;
                g.PixelOffsetMode = PixelOffsetMode.HighQuality;

                using var bgPath = RoundRect(new RectangleF(1f, 1f, 30f, 30f), 7f);
                using var bgBrush = new SolidBrush(Color.FromArgb(0x18, 0x18, 0x1B));
                using var borderPen = new Pen(Color.FromArgb(0x3F, 0x3F, 0x46), 1.2f);
                g.FillPath(bgBrush, bgPath);
                g.DrawPath(borderPen, bgPath);

                using var layerPen = new Pen(Color.FromArgb(0x10, 0xB9, 0x81), 2f)
                {
                    StartCap = LineCap.Round,
                    EndCap = LineCap.Round,
                    LineJoin = LineJoin.Round,
                };
                // Crisp stacked diamond layers glyph centered inside the tile.
                g.DrawPolygon(layerPen, new[]
                {
                    new PointF(16f, 7.5f),
                    new PointF(24f, 12f),
                    new PointF(16f, 16.5f),
                    new PointF(8f, 12f),
                });
                g.DrawLines(layerPen, new[] { new PointF(8f, 16.5f), new PointF(16f, 21f), new PointF(24f, 16.5f) });
                g.DrawLines(layerPen, new[] { new PointF(8f, 20.5f), new PointF(16f, 25f), new PointF(24f, 20.5f) });
            }

            _hIcon = bmp.GetHicon();
            _appIcon = Icon.FromHandle(_hIcon);
            AppDomain.CurrentDomain.ProcessExit += (_, _) =>
            {
                if (_hIcon != IntPtr.Zero)
                {
                    DestroyIcon(_hIcon);
                    _hIcon = IntPtr.Zero;
                }
            };
            return _appIcon;
        }
    }

    private static GraphicsPath RoundRect(RectangleF r, float radius)
    {
        float d = radius * 2f;
        var path = new GraphicsPath();
        path.AddArc(r.X, r.Y, d, d, 180, 90);
        path.AddArc(r.Right - d, r.Y, d, d, 270, 90);
        path.AddArc(r.Right - d, r.Bottom - d, d, d, 0, 90);
        path.AddArc(r.X, r.Bottom - d, d, d, 90, 90);
        path.CloseFigure();
        return path;
    }
}
