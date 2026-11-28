using System;
using System.Collections.Generic;
using System.Drawing;
using System.Drawing.Drawing2D;
using System.Drawing.Text;
using System.Runtime.InteropServices;

namespace AIUsageTray
{
    public static class TrayIconHelper
    {
        [DllImport("user32.dll", SetLastError = true)]
        private static extern bool DestroyIcon(IntPtr hIcon);

        public static Icon CreateStatusIcon(List<ProviderUsage> usages, AppSettings settings)
        {
            string mode = (settings != null && !string.IsNullOrEmpty(settings.TrayIconMode))
                ? settings.TrayIconMode.ToLowerInvariant()
                : "lowest";

            double? lowestRem = null;
            double? claudeRem = null;
            double? secondRem = null;

            if (usages != null)
            {
                for (int i = 0; i < usages.Count; i++)
                {
                    ProviderUsage u = usages[i];
                    if (u == null || !u.IsConnected) continue;
                    double? crit = u.MostCriticalRemainingPercent();
                    if (!crit.HasValue) continue;

                    if (string.Equals(u.ProviderId, "claude", StringComparison.OrdinalIgnoreCase))
                    {
                        claudeRem = crit;
                    }
                    else if (!secondRem.HasValue)
                    {
                        secondRem = crit;
                    }

                    if (!lowestRem.HasValue || crit.Value < lowestRem.Value)
                    {
                        lowestRem = crit.Value;
                    }
                }
            }

            double? primary = (mode == "claude" && claudeRem.HasValue) ? claudeRem : lowestRem;

            int size = 32;
            using (Bitmap bmp = new Bitmap(size, size))
            using (Graphics g = Graphics.FromImage(bmp))
            {
                g.SmoothingMode = SmoothingMode.AntiAlias;
                g.TextRenderingHint = TextRenderingHint.AntiAliasGridFit;
                g.Clear(Color.Transparent);

                if (mode == "dual")
                {
                    DrawDualBarIcon(g, size, claudeRem, secondRem ?? lowestRem);
                }
                else if (mode == "dot")
                {
                    DrawMinimalDotIcon(g, size, primary);
                }
                else
                {
                    DrawRingPercentIcon(g, size, primary);
                }

                IntPtr hIcon = bmp.GetHicon();
                try
                {
                    return (Icon)Icon.FromHandle(hIcon).Clone();
                }
                finally
                {
                    DestroyIcon(hIcon);
                }
            }
        }

        private static Color ColorForRemaining(double? rem)
        {
            if (!rem.HasValue) return Color.FromArgb(148, 163, 184);
            if (rem.Value <= 15.0) return Color.FromArgb(239, 68, 68);
            if (rem.Value <= 30.0) return Color.FromArgb(249, 115, 22);
            return Color.FromArgb(228, 228, 231);
        }

        private static void DrawRingPercentIcon(Graphics g, int size, double? rem)
        {
            Color ringColor = ColorForRemaining(rem);
            using (SolidBrush bg = new SolidBrush(Color.FromArgb(248, 24, 24, 27)))
            {
                g.FillEllipse(bg, 1, 1, size - 2, size - 2);
            }
            using (Pen track = new Pen(Color.FromArgb(65, 255, 255, 255), 2.8f))
            {
                g.DrawEllipse(track, 3, 3, size - 6, size - 6);
            }

            float sweep = rem.HasValue ? (float)(360.0 * (rem.Value / 100.0)) : 360.0f;
            if (rem.HasValue && rem.Value > 0 && sweep < 14f) sweep = 14f;
            using (Pen arc = new Pen(ringColor, 3.0f))
            {
                arc.StartCap = LineCap.Round;
                arc.EndCap = LineCap.Round;
                g.DrawArc(arc, 3, 3, size - 6, size - 6, -90f, sweep);
            }

            string label = rem.HasValue ? ((int)Math.Round(rem.Value)).ToString() : "AI";
            float fs = label.Length >= 3 ? 8.0f : 9.5f;
            using (Font f = new Font("Segoe UI", fs, FontStyle.Bold, GraphicsUnit.Pixel))
            using (SolidBrush tb = new SolidBrush(Color.White))
            {
                StringFormat sf = new StringFormat { Alignment = StringAlignment.Center, LineAlignment = StringAlignment.Center };
                g.DrawString(label, f, tb, new RectangleF(0, 1, size, size), sf);
            }
        }

        private static void DrawDualBarIcon(Graphics g, int size, double? topRem, double? botRem)
        {
            using (SolidBrush bg = new SolidBrush(Color.FromArgb(248, 24, 24, 27)))
            {
                g.FillRectangle(bg, 2, 2, size - 4, size - 4);
            }
            using (Pen border = new Pen(Color.FromArgb(75, 255, 255, 255), 1.2f))
            {
                g.DrawRectangle(border, 2, 2, size - 5, size - 5);
            }

            DrawMiniBar(g, 6, 9, size - 12, 5, topRem, Color.FromArgb(217, 119, 87));
            DrawMiniBar(g, 6, 18, size - 12, 5, botRem, Color.FromArgb(96, 165, 250));
        }

        private static void DrawMiniBar(Graphics g, int x, int y, int w, int h, double? rem, Color defaultColor)
        {
            using (SolidBrush tr = new SolidBrush(Color.FromArgb(65, 255, 255, 255)))
            {
                g.FillRectangle(tr, x, y, w, h);
            }
            if (!rem.HasValue) return;
            int fw = Math.Max(2, (int)Math.Round(w * (rem.Value / 100.0)));
            Color fillCol = rem.Value <= 15 ? Color.FromArgb(239, 68, 68) : (rem.Value <= 30 ? Color.FromArgb(249, 115, 22) : defaultColor);
            using (SolidBrush fb = new SolidBrush(fillCol))
            {
                g.FillRectangle(fb, x, y, fw, h);
            }
        }

        private static void DrawMinimalDotIcon(Graphics g, int size, double? rem)
        {
            Color col = ColorForRemaining(rem);
            if (rem.HasValue && rem.Value > 30.0) col = Color.FromArgb(52, 211, 153);
            using (SolidBrush bg = new SolidBrush(Color.FromArgb(245, 24, 24, 27)))
            {
                g.FillEllipse(bg, 3, 3, size - 6, size - 6);
            }
            using (SolidBrush dot = new SolidBrush(col))
            {
                g.FillEllipse(dot, 9, 9, size - 18, size - 18);
            }
        }

        public static string BuildTooltipText(List<ProviderUsage> usages)
        {
            if (usages == null || usages.Count == 0) return "AI Usage";

            List<string> lines = new List<string>();
            for (int i = 0; i < usages.Count && lines.Count < 3; i++)
            {
                ProviderUsage u = usages[i];
                if (u == null) continue;
                UsageBucket b = u.PrimaryBucket();
                if (u.IsConnected && b != null)
                {
                    lines.Add(string.Format("{0}: %{1} ({2})",
                        ShortName(u.ProviderName),
                        (int)Math.Round(b.RemainingPercent),
                        b.FormatShortCountdown()));
                }
                else
                {
                    lines.Add(string.Format("{0}: {1}", ShortName(u.ProviderName), u.StatusBadge ?? "--"));
                }
            }

            string text = string.Join("\n", lines.ToArray());
            if (text.Length > 63) text = text.Substring(0, 60) + "...";
            return text;
        }

        private static string ShortName(string name)
        {
            if (string.IsNullOrEmpty(name)) return "AI";
            if (name == "Antigravity") return "AGY";
            if (name == "GitHub Copilot") return "Copilot";
            if (name == "Gemini CLI") return "Gemini";
            return name;
        }
    }
}
