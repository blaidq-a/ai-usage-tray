using System;
using System.Collections.Generic;
using System.IO;
using System.Reflection;
using System.Windows;
using System.Windows.Controls;
using System.Windows.Controls.Primitives;
using System.Windows.Data;
using System.Windows.Input;
using System.Windows.Media;
using System.Windows.Media.Imaging;
using System.Windows.Shapes;

namespace AIUsageTray
{
    public static class Palette
    {
        public static readonly Brush BgWindow = Hex("#19191B");
        public static readonly Brush BgSidebar = Hex("#141416");
        public static readonly Brush BgCard = Hex("#202024");
        public static readonly Brush BgInput = Hex("#131315");
        public static readonly Brush BgPill = Hex("#2B2B30");
        public static readonly Brush BgHover = Hex("#2A2A2F");
        public static readonly Brush BgSelected = Hex("#2E2E34");
        public static readonly Brush Divider = Hex("#27272B");
        public static readonly Brush BorderWindow = Hex("#323238");
        public static readonly Brush BorderInput = Hex("#2E2E34");
        public static readonly Brush BorderFocus = Hex("#63636E");

        public static readonly Brush TextPrimary = Hex("#F4F4F6");
        public static readonly Brush TextSecondary = Hex("#A1A1AA");
        public static readonly Brush TextMuted = Hex("#71717A");

        public static readonly Brush BarFillNormal = Hex("#E4E4E7");
        public static readonly Brush BarTrackNormal = Hex("#323237");
        public static readonly Brush BarFillLow = Hex("#F97316");
        public static readonly Brush BarTrackLow = Hex("#472617");
        public static readonly Brush BarFillCritical = Hex("#EF4444");
        public static readonly Brush BarTrackCritical = Hex("#451A1A");

        public static readonly Brush Orange = Hex("#F97316");
        public static readonly Brush Green = Hex("#34D399");
        public static readonly Brush GreenBg = Hex("#132A22");
        public static readonly Brush Red = Hex("#F87171");
        public static readonly Brush RedBg = Hex("#2E191B");
        public static readonly Brush Amber = Hex("#FBBF24");
        public static readonly Brush AmberBg = Hex("#2D2414");
        public static readonly Brush ClaudeCoral = Hex("#D97757");
        public static readonly Brush Blue = Hex("#60A5FA");
        public static readonly Brush Purple = Hex("#A855F7");
        public static readonly Brush Teal = Hex("#2DD4BF");

        public static SolidColorBrush Hex(string hex)
        {
            SolidColorBrush b = (SolidColorBrush)(new BrushConverter().ConvertFrom(hex));
            if (b.CanFreeze) b.Freeze();
            return b;
        }

        public static void ApplyCrispRendering(DependencyObject obj)
        {
            TextOptions.SetTextFormattingMode(obj, TextFormattingMode.Display);
            TextOptions.SetTextRenderingMode(obj, TextRenderingMode.ClearType);
            FrameworkElement fe = obj as FrameworkElement;
            if (fe != null)
            {
                fe.UseLayoutRounding = true;
                fe.SnapsToDevicePixels = true;
            }
        }

        public static Brush GetWindowBg(string themeMode)
        {
            string m = (themeMode ?? "charcoal").ToLowerInvariant();
            if (m == "oled") return Hex("#0B0B0D");
            if (m == "glass") return Hex("#E6161619");
            return BgWindow;
        }

        public static Brush GetSidebarBg(string themeMode)
        {
            string m = (themeMode ?? "charcoal").ToLowerInvariant();
            if (m == "oled") return Hex("#060608");
            if (m == "glass") return Hex("#DC111114");
            return BgSidebar;
        }
    }

    public class ToggleSwitch : Border
    {
        private bool _isOn;
        private readonly Border _thumb;
        public event Action<bool> Toggled;

        public bool IsOn
        {
            get { return _isOn; }
            set
            {
                if (_isOn != value)
                {
                    _isOn = value;
                    UpdateVisual();
                }
            }
        }

        public ToggleSwitch(bool initial)
        {
            _isOn = initial;
            Width = 36;
            Height = 20;
            CornerRadius = new CornerRadius(10);
            Cursor = Cursors.Hand;
            VerticalAlignment = VerticalAlignment.Center;
            Padding = new Thickness(2);

            _thumb = new Border
            {
                Width = 16,
                Height = 16,
                CornerRadius = new CornerRadius(8),
                Background = Brushes.White
            };
            Child = _thumb;

            MouseLeftButtonUp += delegate(object s, MouseButtonEventArgs e)
            {
                _isOn = !_isOn;
                UpdateVisual();
                if (Toggled != null) Toggled(_isOn);
            };

            UpdateVisual();
        }

        private void UpdateVisual()
        {
            Background = _isOn ? Palette.Green : Palette.Hex("#38383E");
            _thumb.HorizontalAlignment = _isOn ? HorizontalAlignment.Right : HorizontalAlignment.Left;
        }
    }

    public class SegmentedControl : Border
    {
        private readonly List<Button> _buttons = new List<Button>();
        private int _selectedIndex = 0;
        public event Action<int> SelectionChanged;

        public int SelectedIndex
        {
            get { return _selectedIndex; }
            set
            {
                if (value >= 0 && value < _buttons.Count)
                {
                    _selectedIndex = value;
                    UpdateSelection();
                }
            }
        }

        public SegmentedControl(string[] labels, int initialIndex)
        {
            Background = Palette.BgInput;
            BorderBrush = Palette.BorderInput;
            BorderThickness = new Thickness(1);
            CornerRadius = new CornerRadius(7);
            Padding = new Thickness(2);
            HorizontalAlignment = HorizontalAlignment.Left;

            StackPanel sp = new StackPanel { Orientation = Orientation.Horizontal };
            for (int i = 0; i < labels.Length; i++)
            {
                int idx = i;
                Button btn = new Button
                {
                    Content = labels[i],
                    FontFamily = new FontFamily("Segoe UI"),
                    FontSize = 11.5,
                    Padding = new Thickness(10, 4, 10, 4),
                    BorderThickness = new Thickness(0),
                    Cursor = Cursors.Hand
                };
                btn.Template = UiFactory.CreateRoundedTemplate(5, null);
                btn.Click += delegate(object s, RoutedEventArgs e)
                {
                    if (_selectedIndex != idx)
                    {
                        _selectedIndex = idx;
                        UpdateSelection();
                        if (SelectionChanged != null) SelectionChanged(_selectedIndex);
                    }
                };
                _buttons.Add(btn);
                sp.Children.Add(btn);
            }

            Child = sp;
            _selectedIndex = (initialIndex >= 0 && initialIndex < labels.Length) ? initialIndex : 0;
            UpdateSelection();
        }

        private void UpdateSelection()
        {
            for (int i = 0; i < _buttons.Count; i++)
            {
                bool sel = (i == _selectedIndex);
                _buttons[i].Background = sel ? Palette.BgSelected : Brushes.Transparent;
                _buttons[i].Foreground = sel ? Palette.TextPrimary : Palette.TextMuted;
                _buttons[i].FontWeight = sel ? FontWeights.SemiBold : FontWeights.Normal;
            }
        }
    }

    public class ModernInput : Border
    {
        private readonly TextBox _box;
        private readonly TextBlock _placeholder;
        private bool _isSecret;
        private bool _revealed = false;
        private string _realValue = "";
        private bool _suppressEvent = false;

        public event Action<string> TextChanged;

        public string Value
        {
            get { return _isSecret && !_revealed ? _realValue : (_box.Text ?? ""); }
            set
            {
                _suppressEvent = true;
                _realValue = value ?? "";
                _box.Text = (_isSecret && !_revealed && _realValue.Length > 0) ? MaskString(_realValue) : _realValue;
                UpdatePlaceholder();
                _suppressEvent = false;
            }
        }

        public ModernInput(string placeholderText, bool isSecret)
        {
            _isSecret = isSecret;
            Background = Palette.BgInput;
            BorderBrush = Palette.BorderInput;
            BorderThickness = new Thickness(1);
            CornerRadius = new CornerRadius(7);
            Padding = new Thickness(8, 0, 6, 0);
            Height = 30;

            Grid g = new Grid();
            g.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
            if (isSecret)
            {
                g.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });
            }

            _placeholder = new TextBlock
            {
                Text = placeholderText ?? "",
                FontSize = 11.5,
                Foreground = Palette.TextMuted,
                VerticalAlignment = VerticalAlignment.Center,
                IsHitTestVisible = false,
                TextTrimming = TextTrimming.CharacterEllipsis,
                Margin = new Thickness(2, 0, 8, 0)
            };
            Grid.SetColumn(_placeholder, 0);
            g.Children.Add(_placeholder);

            _box = new TextBox
            {
                Background = Brushes.Transparent,
                BorderThickness = new Thickness(0),
                Foreground = Palette.TextPrimary,
                CaretBrush = Palette.TextPrimary,
                FontSize = 11.5,
                VerticalContentAlignment = VerticalAlignment.Center,
                Padding = new Thickness(0, 0, 6, 0)
            };

            _box.GotFocus += delegate(object s, RoutedEventArgs e)
            {
                BorderBrush = Palette.BorderFocus;
                if (_isSecret && !_revealed)
                {
                    _suppressEvent = true;
                    _box.Text = _realValue;
                    _box.CaretIndex = _box.Text.Length;
                    _revealed = true;
                    _suppressEvent = false;
                }
            };

            _box.LostFocus += delegate(object s, RoutedEventArgs e)
            {
                BorderBrush = Palette.BorderInput;
                if (_isSecret && _revealed)
                {
                    _realValue = _box.Text ?? "";
                    _suppressEvent = true;
                    _box.Text = _realValue.Length > 0 ? MaskString(_realValue) : "";
                    _revealed = false;
                    _suppressEvent = false;
                }
            };

            _box.TextChanged += delegate(object s, TextChangedEventArgs e)
            {
                if (_suppressEvent) return;
                _realValue = _box.Text ?? "";
                UpdatePlaceholder();
                if (TextChanged != null) TextChanged(_realValue);
            };

            Grid.SetColumn(_box, 0);
            g.Children.Add(_box);

            if (isSecret)
            {
                Button eye = UiFactory.CreateGhostButton(L.Pick("Show", "Göster"));
                eye.FontSize = 10.5;
                eye.Padding = new Thickness(6, 2, 6, 2);
                eye.Click += delegate(object s, RoutedEventArgs e)
                {
                    _revealed = !_revealed;
                    _suppressEvent = true;
                    _box.Text = (_revealed || _realValue.Length == 0) ? _realValue : MaskString(_realValue);
                    eye.Content = _revealed ? L.Pick("Hide", "Gizle") : L.Pick("Show", "Göster");
                    _suppressEvent = false;
                };
                Grid.SetColumn(eye, 1);
                g.Children.Add(eye);
            }

            Child = g;
            UpdatePlaceholder();
        }

        private void UpdatePlaceholder()
        {
            _placeholder.Visibility = string.IsNullOrEmpty(_box.Text) ? Visibility.Visible : Visibility.Collapsed;
        }

        private static string MaskString(string s)
        {
            if (s.Length <= 8) return new string('•', s.Length);
            return s.Substring(0, 4) + new string('•', Math.Min(18, s.Length - 8)) + s.Substring(s.Length - 4);
        }
    }

    public static class UiFactory
    {
        public static ScrollViewer CreateDarkScrollViewer(UIElement content, double maxHeight)
        {
            ScrollViewer sv = new ScrollViewer
            {
                Content = content,
                VerticalScrollBarVisibility = ScrollBarVisibility.Auto,
                HorizontalScrollBarVisibility = ScrollBarVisibility.Disabled,
                CanContentScroll = false
            };
            if (maxHeight > 0) sv.MaxHeight = maxHeight;

            // Inject ultra-slim dark scrollbar style
            Style sbStyle = CreateSlimScrollBarStyle();
            sv.Resources.Add(typeof(ScrollBar), sbStyle);
            return sv;
        }

        private static Style CreateSlimScrollBarStyle()
        {
            string xaml =
                "<Style xmlns='http://schemas.microsoft.com/winfx/2006/xaml/presentation' " +
                "xmlns:x='http://schemas.microsoft.com/winfx/2006/xaml' TargetType='ScrollBar'>" +
                "<Setter Property='Width' Value='6'/>" +
                "<Setter Property='MinWidth' Value='6'/>" +
                "<Setter Property='Background' Value='Transparent'/>" +
                "<Setter Property='Template'>" +
                "<Setter.Value>" +
                "<ControlTemplate TargetType='ScrollBar'>" +
                "<Grid Background='Transparent'>" +
                "<Track x:Name='PART_Track' IsDirectionReversed='True'>" +
                "<Track.Thumb>" +
                "<Thumb>" +
                "<Thumb.Template>" +
                "<ControlTemplate TargetType='Thumb'>" +
                "<Border Background='#3A3A42' CornerRadius='3' Margin='1,2,1,2'/>" +
                "</ControlTemplate>" +
                "</Thumb.Template>" +
                "</Thumb>" +
                "</Track.Thumb>" +
                "</Track>" +
                "</Grid>" +
                "</ControlTemplate>" +
                "</Setter.Value>" +
                "</Setter>" +
                "</Style>";
            return (Style)System.Windows.Markup.XamlReader.Parse(xaml);
        }

        public static Button CreateIconButton(string glyph, string tooltip)
        {
            Button btn = new Button
            {
                Content = glyph,
                ToolTip = tooltip,
                Width = 26,
                Height = 26,
                FontFamily = new FontFamily("Segoe UI Symbol"),
                FontSize = 13,
                Foreground = Palette.TextSecondary,
                Background = Brushes.Transparent,
                BorderThickness = new Thickness(0),
                Cursor = Cursors.Hand
            };
            btn.Template = CreateRoundedTemplate(6, Palette.BgHover);
            return btn;
        }

        public static Button CreateGhostButton(string text)
        {
            Button btn = new Button
            {
                Content = text,
                FontFamily = new FontFamily("Segoe UI"),
                FontSize = 11.5,
                Foreground = Palette.TextSecondary,
                Background = Brushes.Transparent,
                BorderThickness = new Thickness(0),
                Padding = new Thickness(8, 4, 8, 4),
                Cursor = Cursors.Hand
            };
            btn.Template = CreateRoundedTemplate(6, Palette.BgHover);
            return btn;
        }

        public static Button CreateSecondaryButton(string text)
        {
            Button btn = new Button
            {
                Content = text,
                FontFamily = new FontFamily("Segoe UI"),
                FontSize = 11.5,
                Foreground = Palette.TextPrimary,
                Background = Palette.BgPill,
                BorderBrush = Palette.BorderWindow,
                BorderThickness = new Thickness(1),
                Padding = new Thickness(10, 4, 10, 4),
                Cursor = Cursors.Hand
            };
            btn.Template = CreateRoundedTemplate(6, Palette.Hex("#37373E"));
            return btn;
        }

        public static Button CreatePrimaryButton(string text)
        {
            Button btn = new Button
            {
                Content = text,
                FontFamily = new FontFamily("Segoe UI Semibold"),
                FontSize = 11.5,
                Foreground = Palette.Hex("#111113"),
                Background = Palette.BarFillNormal,
                BorderThickness = new Thickness(0),
                Padding = new Thickness(12, 5, 12, 5),
                Cursor = Cursors.Hand
            };
            btn.Template = CreateRoundedTemplate(6, Brushes.White);
            return btn;
        }

        public static ControlTemplate CreateRoundedTemplate(double radius, Brush hoverBg)
        {
            ControlTemplate template = new ControlTemplate(typeof(Button));
            FrameworkElementFactory border = new FrameworkElementFactory(typeof(Border));
            border.Name = "bd";
            border.SetValue(Border.CornerRadiusProperty, new CornerRadius(radius));
            border.SetBinding(Border.BackgroundProperty, new Binding("Background") { RelativeSource = new RelativeSource(RelativeSourceMode.TemplatedParent) });
            border.SetBinding(Border.BorderBrushProperty, new Binding("BorderBrush") { RelativeSource = new RelativeSource(RelativeSourceMode.TemplatedParent) });
            border.SetBinding(Border.BorderThicknessProperty, new Binding("BorderThickness") { RelativeSource = new RelativeSource(RelativeSourceMode.TemplatedParent) });
            border.SetBinding(Border.PaddingProperty, new Binding("Padding") { RelativeSource = new RelativeSource(RelativeSourceMode.TemplatedParent) });

            FrameworkElementFactory cp = new FrameworkElementFactory(typeof(ContentPresenter));
            cp.SetValue(ContentPresenter.HorizontalAlignmentProperty, HorizontalAlignment.Center);
            cp.SetValue(ContentPresenter.VerticalAlignmentProperty, VerticalAlignment.Center);
            border.AppendChild(cp);

            if (hoverBg != null)
            {
                Trigger t = new Trigger { Property = UIElement.IsMouseOverProperty, Value = true };
                t.Setters.Add(new Setter(Border.BackgroundProperty, hoverBg, "bd"));
                template.Triggers.Add(t);
            }

            template.VisualTree = border;
            return template;
        }

        public static Border CreateMini7DayChart(LocalUsageStats stats)
        {
            Border box = new Border
            {
                Background = Palette.BgInput,
                BorderBrush = Palette.Divider,
                BorderThickness = new Thickness(1),
                CornerRadius = new CornerRadius(7),
                Padding = new Thickness(10, 8, 10, 7),
                Margin = new Thickness(0, 6, 0, 0)
            };

            if (stats == null || stats.Last7Days == null || stats.Last7Days.Count == 0)
            {
                box.Child = new TextBlock { Text = L.Pick("No local activity in the last 7 days.", "Son 7 gün yerel kayıt bulunamadı."), FontSize = 11, Foreground = Palette.TextMuted };
                return box;
            }

            long maxVal = 1;
            for (int i = 0; i < stats.Last7Days.Count; i++)
            {
                if (stats.Last7Days[i].Tokens > maxVal) maxVal = stats.Last7Days[i].Tokens;
            }

            StackPanel outer = new StackPanel();
            Grid head = new Grid { Margin = new Thickness(0, 0, 0, 6) };
            head.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
            head.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });
            head.Children.Add(new TextBlock { Text = L.Pick("Last 7 Days Activity", "Son 7 Gün Aktivite"), FontSize = 10.5, Foreground = Palette.TextMuted });

            string weekSummary = stats.IsTokenBased
                ? string.Format("{0} tok · {1}", LocalUsageStats.FormatTokens(stats.WeekTokens), LocalUsageStats.FormatUsd(stats.WeekCostUsd))
                : string.Format(L.Pick("{0} sessions", "{0} oturum"), stats.WeekEvents);
            TextBlock wSum = new TextBlock { Text = weekSummary, FontSize = 10.5, Foreground = Palette.TextSecondary };
            Grid.SetColumn(wSum, 1);
            head.Children.Add(wSum);
            outer.Children.Add(head);

            Grid bars = new Grid { Height = 44 };
            for (int i = 0; i < stats.Last7Days.Count; i++)
            {
                bars.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
                DailyStat ds = stats.Last7Days[i];
                double ratio = ds.Tokens > 0 ? (double)ds.Tokens / (double)maxVal : 0.0;
                double barH = ds.Tokens > 0 ? Math.Max(4.0, ratio * 26.0) : 2.0;
                bool isToday = (i == stats.Last7Days.Count - 1);

                StackPanel col = new StackPanel
                {
                    VerticalAlignment = VerticalAlignment.Bottom,
                    HorizontalAlignment = HorizontalAlignment.Center
                };
                string tip = stats.IsTokenBased
                    ? string.Format(L.Culture, L.Pick("{0:MMM dd}: {1} tokens ({2})", "{0:dd MMM}: {1} token ({2})"), ds.DateLocal, LocalUsageStats.FormatTokens(ds.Tokens), LocalUsageStats.FormatUsd(ds.CostUsd))
                    : string.Format(L.Culture, L.Pick("{0:MMM dd}: {1} sessions", "{0:dd MMM}: {1} oturum"), ds.DateLocal, ds.Events);
                col.ToolTip = tip;

                Border bar = new Border
                {
                    Width = 14,
                    Height = barH,
                    CornerRadius = new CornerRadius(3, 3, 1, 1),
                    Background = isToday ? Palette.BarFillNormal : (ds.Tokens > 0 ? Palette.Hex("#52525B") : Palette.Hex("#27272A")),
                    Margin = new Thickness(0, 0, 0, 4)
                };
                TextBlock dayLbl = new TextBlock
                {
                    Text = L.FormatShortDay(ds.DateLocal),
                    FontSize = 9.5,
                    Foreground = isToday ? Palette.TextPrimary : Palette.TextMuted,
                    HorizontalAlignment = HorizontalAlignment.Center
                };
                col.Children.Add(bar);
                col.Children.Add(dayLbl);
                Grid.SetColumn(col, i);
                bars.Children.Add(col);
            }
            outer.Children.Add(bars);

            if (stats.TopModels != null && stats.TopModels.Count > 0)
            {
                List<string> mParts = new List<string>();
                for (int i = 0; i < stats.TopModels.Count; i++)
                {
                    mParts.Add(string.Format("{0}: {1}", stats.TopModels[i].ModelName, LocalUsageStats.FormatTokens(stats.TopModels[i].Tokens)));
                }
                outer.Children.Add(new TextBlock
                {
                    Text = string.Join("  ·  ", mParts.ToArray()),
                    FontSize = 10,
                    Foreground = Palette.TextMuted,
                    Margin = new Thickness(0, 6, 0, 0),
                    TextTrimming = TextTrimming.CharacterEllipsis
                });
            }

            box.Child = outer;
            return box;
        }
    }

    public static class ProviderGlyphs
    {
        private static readonly Dictionary<string, BitmapImage> IconCache = new Dictionary<string, BitmapImage>(StringComparer.OrdinalIgnoreCase);

        public static UIElement Create(string providerId, double size)
        {
            BitmapImage bmp = LoadEmbeddedIcon(providerId);
            if (bmp != null)
            {
                Image img = new Image
                {
                    Source = bmp,
                    Width = size,
                    Height = size,
                    Stretch = Stretch.Uniform,
                    VerticalAlignment = VerticalAlignment.Center,
                    HorizontalAlignment = HorizontalAlignment.Center
                };
                RenderOptions.SetBitmapScalingMode(img, BitmapScalingMode.HighQuality);
                return img;
            }

            return new Ellipse { Width = size, Height = size, Fill = Palette.TextSecondary };
        }

        public static UIElement CreateAppLogo(double size)
        {
            BitmapImage bmp = LoadEmbeddedIcon("app");
            if (bmp != null)
            {
                Image img = new Image
                {
                    Source = bmp,
                    Width = size,
                    Height = size,
                    Stretch = Stretch.Uniform,
                    VerticalAlignment = VerticalAlignment.Center,
                    HorizontalAlignment = HorizontalAlignment.Center
                };
                RenderOptions.SetBitmapScalingMode(img, BitmapScalingMode.HighQuality);
                return img;
            }
            return new Border
            {
                Width = size,
                Height = size,
                CornerRadius = new CornerRadius(size * 0.25),
                Background = Palette.Orange
            };
        }

        public static ImageSource GetAppWindowIcon()
        {
            return LoadEmbeddedIcon("app");
        }

        private static BitmapImage LoadEmbeddedIcon(string providerId)
        {
            string id = (providerId ?? "").ToLowerInvariant();
            BitmapImage cached;
            if (IconCache.TryGetValue(id, out cached)) return cached;

            try
            {
                Assembly asm = Assembly.GetExecutingAssembly();
                string resName = "icon_" + id + ".png";
                using (Stream stream = asm.GetManifestResourceStream(resName))
                {
                    if (stream == null) return null;
                    BitmapImage bmp = new BitmapImage();
                    bmp.BeginInit();
                    bmp.CacheOption = BitmapCacheOption.OnLoad;
                    bmp.DecodePixelWidth = 64;
                    bmp.StreamSource = stream;
                    bmp.EndInit();
                    if (bmp.CanFreeze) bmp.Freeze();
                    IconCache[id] = bmp;
                    return bmp;
                }
            }
            catch
            {
                return null;
            }
        }
    }
}
