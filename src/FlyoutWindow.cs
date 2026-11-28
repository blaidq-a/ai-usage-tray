using System;
using System.Collections.Generic;
using System.Windows;
using System.Windows.Controls;
using System.Windows.Input;
using System.Windows.Media;
using System.Windows.Media.Animation;
using System.Windows.Media.Effects;
using System.Windows.Shapes;

namespace AIUsageTray
{
    public class FlyoutWindow : Window
    {
        private readonly AppSettings _settings;
        private readonly Action _onRefreshRequested;
        private readonly Action<string> _onOpenSettingsTab;
        private readonly Action _onSettingsQuickChanged;
        private readonly Action _onExitRequested;

        private List<ProviderUsage> _currentUsages = new List<ProviderUsage>();
        private readonly HashSet<string> _expandedIds = new HashSet<string>(StringComparer.OrdinalIgnoreCase);

        private Border _outerBorder;
        private TranslateTransform _slideTransform;
        private TextBlock _agoText;
        private Border _loadingTrack;
        private Border _loadingBar;
        private TranslateTransform _loadingTransform;
        private TextBlock _summaryLeftText;
        private TextBlock _summaryRightText;
        private Border _summaryStrip;
        private StackPanel _providersHost;
        private TextBlock _footerLeftText;
        private Button _refreshBtn;
        private Button _densityBtn;
        private Button _pinBtn;
        private Button _settingsBtn;
        private Button _addProvBtn;
        private Button _exitBtn;
        private bool _isPinned = false;
        private bool _isRefreshing = false;

        public FlyoutWindow(
            AppSettings settings,
            Action onRefreshRequested,
            Action<string> onOpenSettingsTab,
            Action onSettingsQuickChanged,
            Action onExitRequested)
        {
            _settings = settings;
            _onRefreshRequested = onRefreshRequested;
            _onOpenSettingsTab = onOpenSettingsTab;
            _onSettingsQuickChanged = onSettingsQuickChanged;
            _onExitRequested = onExitRequested;

            Title = "AI Usage";
            Width = 368;
            SizeToContent = SizeToContent.Manual;
            WindowStyle = WindowStyle.None;
            AllowsTransparency = true;
            Background = Brushes.Transparent;
            ShowInTaskbar = false;
            Topmost = true;
            ResizeMode = ResizeMode.NoResize;
            WindowStartupLocation = WindowStartupLocation.Manual;

            Palette.ApplyCrispRendering(this);
            Icon = ProviderGlyphs.GetAppWindowIcon();
            BuildUi();

            Deactivated += delegate(object sender, EventArgs e)
            {
                if (!_isPinned) HideAndTrim();
            };

            KeyDown += delegate(object sender, KeyEventArgs e)
            {
                if (e.Key == Key.Escape)
                {
                    _isPinned = false;
                    UpdatePinVisual();
                    HideAndTrim();
                }
            };
        }

        public void HideAndTrim()
        {
            Hide();
            if (_providersHost != null) _providersHost.Children.Clear();
            MemoryTrimmer.ScheduleTrim();
        }

        private void BuildUi()
        {
            // Zero-CPU-cost layered subtle shadow frame (replaces DropShadowEffect which caused stutter on transparent WPF windows)
            Border shadowOuter = new Border
            {
                Margin = new Thickness(6),
                CornerRadius = new CornerRadius(14),
                Background = Palette.Hex("#26000000"),
                Padding = new Thickness(2)
            };

            Border shadowInner = new Border
            {
                CornerRadius = new CornerRadius(13),
                Background = Palette.Hex("#42000000"),
                Padding = new Thickness(1.5)
            };

            _slideTransform = new TranslateTransform(0, 0);
            _outerBorder = new Border
            {
                CornerRadius = new CornerRadius(12),
                Background = Palette.GetWindowBg(_settings.ThemeMode),
                BorderBrush = Palette.BorderWindow,
                BorderThickness = new Thickness(1),
                RenderTransform = _slideTransform
            };

            StackPanel shell = new StackPanel();

            // Header
            shell.Children.Add(BuildHeader());

            // Subtle 1.5px accent shimmer bar (replaces static divider while refreshing)
            Grid divHost = new Grid { Height = 1.5, ClipToBounds = true };
            divHost.Children.Add(new Border { Background = Palette.Divider });
            _loadingTransform = new TranslateTransform(-120, 0);
            LinearGradientBrush shimmerBrush = new LinearGradientBrush();
            shimmerBrush.StartPoint = new Point(0, 0.5);
            shimmerBrush.EndPoint = new Point(1, 0.5);
            shimmerBrush.GradientStops.Add(new GradientStop(Colors.Transparent, 0.0));
            shimmerBrush.GradientStops.Add(new GradientStop((Color)ColorConverter.ConvertFromString("#F97316"), 0.5));
            shimmerBrush.GradientStops.Add(new GradientStop(Colors.Transparent, 1.0));
            _loadingBar = new Border
            {
                Width = 120,
                Height = 1.5,
                HorizontalAlignment = HorizontalAlignment.Left,
                Background = shimmerBrush,
                RenderTransform = _loadingTransform,
                Visibility = Visibility.Collapsed
            };
            _loadingTrack = new Border { Child = _loadingBar };
            divHost.Children.Add(_loadingTrack);
            shell.Children.Add(divHost);

            // Smart Summary Strip (Today total tokens + Next critical reset)
            Grid sumGrid = new Grid();
            sumGrid.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
            sumGrid.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });
            _summaryLeftText = new TextBlock { Text = "", FontSize = 10.5, Foreground = Palette.TextSecondary, TextTrimming = TextTrimming.CharacterEllipsis };
            _summaryRightText = new TextBlock { Text = "", FontSize = 10.5, Foreground = Palette.TextMuted, Margin = new Thickness(8, 0, 0, 0) };
            Grid.SetColumn(_summaryLeftText, 0);
            Grid.SetColumn(_summaryRightText, 1);
            sumGrid.Children.Add(_summaryLeftText);
            sumGrid.Children.Add(_summaryRightText);

            _summaryStrip = new Border
            {
                Background = Palette.GetSidebarBg(_settings.ThemeMode),
                BorderBrush = Palette.Divider,
                BorderThickness = new Thickness(0, 0, 0, 1),
                Padding = new Thickness(14, 5.5, 14, 5.5),
                Visibility = Visibility.Collapsed,
                Child = sumGrid
            };
            shell.Children.Add(_summaryStrip);

            // Scrollable provider list
            _providersHost = new StackPanel();
            ScrollViewer sv = UiFactory.CreateDarkScrollViewer(_providersHost, 540);
            shell.Children.Add(sv);

            shell.Children.Add(CreateDivider());

            // Minimal Footer
            shell.Children.Add(BuildFooter());

            _outerBorder.Child = shell;
            shadowInner.Child = _outerBorder;
            shadowOuter.Child = shadowInner;
            Content = shadowOuter;
        }

        private UIElement BuildHeader()
        {
            Grid grid = new Grid { Margin = new Thickness(14, 10, 10, 10), Background = Brushes.Transparent };
            grid.MouseLeftButtonDown += delegate(object s, MouseButtonEventArgs e)
            {
                if (_isPinned && e.ButtonState == MouseButtonState.Pressed)
                {
                    try { DragMove(); } catch { }
                }
            };
            grid.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
            grid.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });

            StackPanel left = new StackPanel { Orientation = Orientation.Horizontal, VerticalAlignment = VerticalAlignment.Center };
            UIElement appGlyph = ProviderGlyphs.CreateAppLogo(18);
            FrameworkElement glyphFe = appGlyph as FrameworkElement;
            if (glyphFe != null) glyphFe.Margin = new Thickness(0, 0, 8, 0);
            TextBlock title = new TextBlock
            {
                Text = "AI Usage",
                FontFamily = new FontFamily("Segoe UI Semibold"),
                FontSize = 13.5,
                Foreground = Palette.TextPrimary,
                VerticalAlignment = VerticalAlignment.Center
            };
            left.Children.Add(appGlyph);
            left.Children.Add(title);
            Grid.SetColumn(left, 0);
            grid.Children.Add(left);

            StackPanel right = new StackPanel { Orientation = Orientation.Horizontal, VerticalAlignment = VerticalAlignment.Center };
            _agoText = new TextBlock
            {
                Text = "...",
                FontSize = 11,
                Foreground = Palette.TextMuted,
                VerticalAlignment = VerticalAlignment.Center,
                Margin = new Thickness(0, 0, 6, 0)
            };

            _refreshBtn = UiFactory.CreateIconButton("↻", L.Pick("Refresh now", "Şimdi yenile"));
            _refreshBtn.Click += delegate(object s, RoutedEventArgs e)
            {
                if (_onRefreshRequested != null) _onRefreshRequested();
            };

            _pinBtn = UiFactory.CreateIconButton("⌖", L.Pick("Pin / drag as HUD", "Sabitle / HUD olarak sürükle"));
            _pinBtn.Click += delegate(object s, RoutedEventArgs e)
            {
                _isPinned = !_isPinned;
                UpdatePinVisual();
            };

            _densityBtn = UiFactory.CreateIconButton("▤", L.Pick("Toggle Compact / Detailed", "Kompakt / Detaylı görünüm"));
            _densityBtn.Click += delegate(object s, RoutedEventArgs e)
            {
                _settings.CompactMode = !_settings.CompactMode;
                SettingsStore.Save(_settings);
                RenderAll();
                if (!_isPinned) PositionNearTray();
                if (_onSettingsQuickChanged != null) _onSettingsQuickChanged();
            };

            _settingsBtn = UiFactory.CreateIconButton("⚙", L.Pick("Settings", "Ayarlar"));
            _settingsBtn.Click += delegate(object s, RoutedEventArgs e)
            {
                if (!_isPinned) Hide();
                if (_onOpenSettingsTab != null) _onOpenSettingsTab("general");
            };

            right.Children.Add(_agoText);
            right.Children.Add(_refreshBtn);
            right.Children.Add(_pinBtn);
            right.Children.Add(_densityBtn);
            right.Children.Add(_settingsBtn);
            Grid.SetColumn(right, 1);
            grid.Children.Add(right);

            return grid;
        }

        private void UpdatePinVisual()
        {
            if (_pinBtn == null) return;
            _pinBtn.Foreground = _isPinned ? Palette.Orange : Palette.TextSecondary;
            _pinBtn.Background = _isPinned ? Palette.Hex("#2E1F16") : Brushes.Transparent;
            _pinBtn.ToolTip = _isPinned
                ? L.Pick("Pinned (drag header to move — click to unpin)", "Sabitlendi (sürükleyebilirsin — çözmek için tıkla)")
                : L.Pick("Pin / drag as HUD", "Sabitle / HUD olarak sürükle");
        }

        public void SetRefreshing(bool refreshing)
        {
            _isRefreshing = refreshing;
            if (_agoText != null)
            {
                if (refreshing)
                {
                    _agoText.Text = L.Pick("refreshing...", "yenileniyor...");
                    _agoText.Foreground = Palette.Orange;
                }
                else
                {
                    _agoText.Foreground = Palette.TextMuted;
                }
            }

            if (_loadingBar != null && _loadingTransform != null)
            {
                if (refreshing)
                {
                    _loadingBar.Visibility = Visibility.Visible;
                    DoubleAnimation anim = new DoubleAnimation(-120, 380, new Duration(TimeSpan.FromMilliseconds(1250)));
                    anim.RepeatBehavior = RepeatBehavior.Forever;
                    _loadingTransform.BeginAnimation(TranslateTransform.XProperty, anim);
                }
                else
                {
                    _loadingTransform.BeginAnimation(TranslateTransform.XProperty, null);
                    _loadingBar.Visibility = Visibility.Collapsed;
                }
            }
        }

        public void ApplyTheme()
        {
            if (_outerBorder != null) _outerBorder.Background = Palette.GetWindowBg(_settings.ThemeMode);
            if (_summaryStrip != null) _summaryStrip.Background = Palette.GetSidebarBg(_settings.ThemeMode);
        }

        private UIElement BuildFooter()
        {
            Grid grid = new Grid { Margin = new Thickness(14, 7, 10, 8) };
            grid.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
            grid.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });

            _footerLeftText = new TextBlock
            {
                Text = "5dk oto",
                FontSize = 11,
                Foreground = Palette.TextMuted,
                VerticalAlignment = VerticalAlignment.Center
            };
            Grid.SetColumn(_footerLeftText, 0);
            grid.Children.Add(_footerLeftText);

            StackPanel right = new StackPanel { Orientation = Orientation.Horizontal };
            _addProvBtn = UiFactory.CreateGhostButton(L.Pick("+ Providers", "+ Sağlayıcılar"));
            _addProvBtn.FontSize = 11;
            _addProvBtn.Padding = new Thickness(7, 2, 7, 2);
            _addProvBtn.Margin = new Thickness(0, 0, 4, 0);
            _addProvBtn.Click += delegate(object s, RoutedEventArgs e)
            {
                if (!_isPinned) Hide();
                if (_onOpenSettingsTab != null) _onOpenSettingsTab("providers");
            };

            _exitBtn = UiFactory.CreateGhostButton(L.Pick("Exit", "Çıkış"));
            _exitBtn.FontSize = 11;
            _exitBtn.Padding = new Thickness(7, 2, 7, 2);
            _exitBtn.Foreground = Palette.TextMuted;
            _exitBtn.Click += delegate(object s, RoutedEventArgs e)
            {
                if (_onExitRequested != null) _onExitRequested();
            };

            right.Children.Add(_addProvBtn);
            right.Children.Add(_exitBtn);
            Grid.SetColumn(right, 1);
            grid.Children.Add(right);

            return grid;
        }

        public void SetDataWithoutRender(List<ProviderUsage> usages)
        {
            _currentUsages = usages ?? new List<ProviderUsage>();
        }

        public void UpdateData(List<ProviderUsage> usages)
        {
            _currentUsages = usages ?? new List<ProviderUsage>();
            ApplyTheme();
            RenderAll();
            if (IsVisible && !_isPinned)
            {
                PositionNearTray();
            }
        }

        private void RenderAll()
        {
            _providersHost.Children.Clear();

            // Compute smart summary strip (Today tokens + Earliest upcoming reset among active/used buckets)
            long totalTodayTokens = 0;
            double totalTodayCost = 0.0;
            bool hasTokenStats = false;
            DateTime? latestUpdate = null;

            DateTime? earliestResetUtc = null;
            string earliestResetLabel = null;

            for (int i = 0; i < _currentUsages.Count; i++)
            {
                ProviderUsage u = _currentUsages[i];
                if (u.LastUpdatedUtc.HasValue && (!latestUpdate.HasValue || u.LastUpdatedUtc.Value > latestUpdate.Value))
                {
                    latestUpdate = u.LastUpdatedUtc.Value;
                }
                if (u.LocalStats != null && u.LocalStats.HasData && u.LocalStats.IsTokenBased && u.LocalStats.TodayTokens > 0)
                {
                    hasTokenStats = true;
                    totalTodayTokens += u.LocalStats.TodayTokens;
                    totalTodayCost += u.LocalStats.TodayCostUsd;
                }
                if (u.IsConnected && u.Buckets != null)
                {
                    for (int j = 0; j < u.Buckets.Count; j++)
                    {
                        UsageBucket b = u.Buckets[j];
                        if (b == null || !b.IsAvailable || !b.ResetsAtUtc.HasValue) continue;
                        if (b.UtilizationPercent < 25.0) continue; // Only highlight meaningful used quotas
                        if (b.ResetsAtUtc.Value <= DateTime.UtcNow) continue;
                        if (!earliestResetUtc.HasValue || b.ResetsAtUtc.Value < earliestResetUtc.Value)
                        {
                            earliestResetUtc = b.ResetsAtUtc.Value;
                            string shortP = u.ProviderName == "Antigravity" ? "AGY" : u.ProviderName;
                            earliestResetLabel = string.Format("{0} {1} · {2}", shortP, b.ShortLabel, b.FormatShortCountdown());
                        }
                    }
                }
            }

            if (_refreshBtn != null) _refreshBtn.ToolTip = L.Pick("Refresh now", "Şimdi yenile");
            if (_densityBtn != null) _densityBtn.ToolTip = L.Pick("Toggle Compact / Detailed", "Kompakt / Detaylı görünüm");
            if (_settingsBtn != null) _settingsBtn.ToolTip = L.Pick("Settings", "Ayarlar");
            if (_addProvBtn != null) _addProvBtn.Content = L.Pick("+ Providers", "+ Sağlayıcılar");
            if (_exitBtn != null) _exitBtn.Content = L.Pick("Exit", "Çıkış");
            UpdatePinVisual();

            if (!_settings.CompactMode && ((hasTokenStats && _settings.ShowLocalStats) || !string.IsNullOrEmpty(earliestResetLabel)))
            {
                if (hasTokenStats && _settings.ShowLocalStats)
                {
                    _summaryLeftText.Text = string.Format(L.Pick("Today: {0} tok · {1}", "Bugün: {0} tok · {1}"),
                        LocalUsageStats.FormatTokens(totalTodayTokens),
                        LocalUsageStats.FormatUsd(totalTodayCost));
                    _summaryRightText.Text = !string.IsNullOrEmpty(earliestResetLabel) ? ("⏱ " + earliestResetLabel) : "";
                }
                else
                {
                    _summaryLeftText.Text = L.Pick("⏱ Next reset", "⏱ Sıradaki yenilenme");
                    _summaryRightText.Text = earliestResetLabel;
                }
                _summaryStrip.Visibility = Visibility.Visible;
            }
            else
            {
                _summaryStrip.Visibility = Visibility.Collapsed;
            }

            if (_currentUsages.Count == 0)
            {
                StackPanel empty = new StackPanel { Margin = new Thickness(18, 22, 18, 22), HorizontalAlignment = HorizontalAlignment.Center };
                empty.Children.Add(new TextBlock
                {
                    Text = L.Pick("No providers enabled.", "Aktif sağlayıcı seçili değil."),
                    FontSize = 12.5,
                    Foreground = Palette.TextSecondary,
                    HorizontalAlignment = HorizontalAlignment.Center,
                    Margin = new Thickness(0, 0, 0, 8)
                });
                Button openProv = UiFactory.CreatePrimaryButton(L.Pick("Select Providers", "Sağlayıcı Seç"));
                openProv.HorizontalAlignment = HorizontalAlignment.Center;
                openProv.Click += delegate(object s, RoutedEventArgs e)
                {
                    Hide();
                    if (_onOpenSettingsTab != null) _onOpenSettingsTab("providers");
                };
                empty.Children.Add(openProv);
                _providersHost.Children.Add(empty);
            }
            else
            {
                for (int i = 0; i < _currentUsages.Count; i++)
                {
                    if (i > 0) _providersHost.Children.Add(CreateDivider());
                    _providersHost.Children.Add(BuildProviderSection(_currentUsages[i]));
                }
            }

            // Header ago text
            if (!_isRefreshing)
            {
                _agoText.Foreground = Palette.TextMuted;
                if (latestUpdate.HasValue)
                {
                    TimeSpan elapsed = DateTime.UtcNow - latestUpdate.Value;
                    if (elapsed.TotalSeconds < 45) _agoText.Text = L.Pick("just now", "az önce");
                    else if (elapsed.TotalMinutes < 60) _agoText.Text = string.Format(L.Pick("{0}m ago", "{0}dk önce"), (int)Math.Floor(elapsed.TotalMinutes));
                    else _agoText.Text = latestUpdate.Value.ToLocalTime().ToString("HH:mm");
                }
                else
                {
                    _agoText.Text = "--";
                }
            }

            _footerLeftText.Text = string.Format(L.Pick("{0}m auto · {1} active", "{0}dk oto · {1} servis"), _settings.RefreshIntervalMinutes, _currentUsages.Count);
        }

        private UIElement BuildProviderSection(ProviderUsage usage)
        {
            string pid = usage.ProviderId ?? "";
            bool isExpanded = _expandedIds.Contains(pid);

            StackPanel sp = new StackPanel
            {
                Margin = new Thickness(14, _settings.CompactMode ? 9 : 11, 14, _settings.CompactMode ? 9 : 11)
            };

            // Clickable Provider Header Row
            Grid head = new Grid { Margin = new Thickness(0, 0, 0, _settings.CompactMode ? 7 : 9), Cursor = Cursors.Hand };
            head.Background = Brushes.Transparent;
            head.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
            head.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });
            head.MouseLeftButtonUp += delegate(object s, MouseButtonEventArgs e)
            {
                if (_expandedIds.Contains(pid)) _expandedIds.Remove(pid);
                else _expandedIds.Add(pid);
                RenderAll();
                if (!_isPinned) PositionNearTray();
            };

            StackPanel left = new StackPanel { Orientation = Orientation.Horizontal, VerticalAlignment = VerticalAlignment.Center };
            left.Children.Add(ProviderGlyphs.Create(pid, 16));
            left.Children.Add(new TextBlock
            {
                Text = usage.ProviderName ?? pid,
                FontFamily = new FontFamily("Segoe UI Semibold"),
                FontSize = 13.5,
                Foreground = Palette.TextPrimary,
                VerticalAlignment = VerticalAlignment.Center,
                Margin = new Thickness(8, 0, 6, 0)
            });

            if (!string.IsNullOrWhiteSpace(usage.PlanTag))
            {
                left.Children.Add(new Border
                {
                    Background = Palette.BgPill,
                    CornerRadius = new CornerRadius(4),
                    Padding = new Thickness(6, 1, 6, 1.5),
                    VerticalAlignment = VerticalAlignment.Center,
                    Child = new TextBlock
                    {
                        Text = usage.PlanTag,
                        FontSize = 10,
                        Foreground = Palette.TextSecondary
                    }
                });
            }
            Grid.SetColumn(left, 0);
            head.Children.Add(left);

            StackPanel right = new StackPanel { Orientation = Orientation.Horizontal, VerticalAlignment = VerticalAlignment.Center };
            Brush statusBrush = Palette.TextMuted;
            if (usage.IsConnected && string.IsNullOrEmpty(usage.ErrorMessage))
            {
                bool isLiveBadge = (usage.StatusBadge == "Live" || usage.StatusBadge == "Canlı");
                statusBrush = isLiveBadge ? Palette.Green : Palette.TextSecondary;
            }
            else
            {
                statusBrush = Palette.Orange;
            }

            right.Children.Add(new Ellipse
            {
                Width = 6,
                Height = 6,
                Fill = statusBrush,
                Margin = new Thickness(0, 1, 5, 0),
                VerticalAlignment = VerticalAlignment.Center
            });
            right.Children.Add(new TextBlock
            {
                Text = usage.StatusBadge ?? "--",
                FontSize = 11,
                Foreground = statusBrush,
                VerticalAlignment = VerticalAlignment.Center
            });
            right.Children.Add(new TextBlock
            {
                Text = isExpanded ? " ▴" : " ▾",
                FontSize = 10,
                Foreground = Palette.TextMuted,
                VerticalAlignment = VerticalAlignment.Center,
                Margin = new Thickness(3, 0, 0, 0)
            });
            Grid.SetColumn(right, 1);
            head.Children.Add(right);
            sp.Children.Add(head);

            // Quota Buckets with refined colored group headers
            if (usage.Buckets != null && usage.Buckets.Count > 0)
            {
                string lastGroup = null;
                bool isFirstGroup = true;
                for (int i = 0; i < usage.Buckets.Count; i++)
                {
                    UsageBucket b = usage.Buckets[i];
                    if (b == null || !b.IsAvailable) continue;
                    if (!string.IsNullOrEmpty(b.GroupLabel) && b.GroupLabel != lastGroup)
                    {
                        lastGroup = b.GroupLabel;
                        sp.Children.Add(BuildGroupHeader(b.GroupLabel, isFirstGroup));
                        isFirstGroup = false;
                    }
                    sp.Children.Add(BuildMeterRow(b));
                }
            }
            else if (!string.IsNullOrEmpty(usage.ErrorMessage))
            {
                Grid errRow = new Grid { Margin = new Thickness(0, 0, 0, 4) };
                errRow.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
                errRow.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });

                TextBlock errTxt = new TextBlock
                {
                    Text = usage.ErrorMessage,
                    FontSize = 11,
                    Foreground = Palette.TextMuted,
                    TextWrapping = TextWrapping.Wrap,
                    Margin = new Thickness(0, 0, 8, 0)
                };
                Grid.SetColumn(errTxt, 0);
                errRow.Children.Add(errTxt);

                Button cfgBtn = UiFactory.CreateSecondaryButton(L.Pick("Setup", "Ayarla"));
                cfgBtn.FontSize = 10.5;
                cfgBtn.Padding = new Thickness(8, 3, 8, 3);
                cfgBtn.VerticalAlignment = VerticalAlignment.Top;
                cfgBtn.Click += delegate(object s, RoutedEventArgs e)
                {
                    if (!_isPinned) Hide();
                    if (_onOpenSettingsTab != null) _onOpenSettingsTab(pid == "antigravity" ? "providers" : "connections");
                };
                Grid.SetColumn(cfgBtn, 1);
                errRow.Children.Add(cfgBtn);
                sp.Children.Add(errRow);
            }

            // Inline warning if connected with cache/rate-limit error
            if (usage.Buckets != null && usage.Buckets.Count > 0 && !string.IsNullOrEmpty(usage.ErrorMessage))
            {
                sp.Children.Add(new TextBlock
                {
                    Text = "▲ " + usage.ErrorMessage,
                    FontSize = 10.5,
                    Foreground = Palette.Orange,
                    TextWrapping = TextWrapping.Wrap,
                    Margin = new Thickness(0, 0, 0, 4)
                });
            }

            if (!string.IsNullOrEmpty(usage.ExtraSummary) && !_settings.CompactMode)
            {
                sp.Children.Add(new TextBlock
                {
                    Text = usage.ExtraSummary,
                    FontSize = 11,
                    Foreground = Palette.TextSecondary,
                    Margin = new Thickness(0, 1, 0, 2)
                });
            }

            if (_settings.ShowLocalStats && !_settings.CompactMode && usage.LocalStats != null && usage.LocalStats.HasData)
            {
                sp.Children.Add(BuildLocalStatsRow(usage.LocalStats));
            }

            // Expanded Detail Drawer
            if (isExpanded)
            {
                StackPanel drawer = new StackPanel { Margin = new Thickness(0, 7, 0, 2) };

                // Quick Antigravity model group filter pills directly in the panel!
                if (string.Equals(pid, "antigravity", StringComparison.OrdinalIgnoreCase))
                {
                    drawer.Children.Add(BuildAntigravityFilterChips());
                }

                if (usage.LocalStats != null && usage.LocalStats.HasData)
                {
                    drawer.Children.Add(UiFactory.CreateMini7DayChart(usage.LocalStats));
                }

                Grid metaRow = new Grid { Margin = new Thickness(0, 7, 0, 0) };
                metaRow.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
                metaRow.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });

                string srcTxt = L.Pick("Source: ", "Kaynak: ") + (string.IsNullOrEmpty(usage.SourceLabel) ? "--" : usage.SourceLabel);
                if (!string.IsNullOrEmpty(usage.AccountLabel)) srcTxt += " (" + usage.AccountLabel + ")";
                metaRow.Children.Add(new TextBlock
                {
                    Text = srcTxt,
                    FontSize = 10.5,
                    Foreground = Palette.TextMuted,
                    VerticalAlignment = VerticalAlignment.Center,
                    TextTrimming = TextTrimming.CharacterEllipsis
                });

                StackPanel actStack = new StackPanel { Orientation = Orientation.Horizontal };

                Button copyBtn = UiFactory.CreateGhostButton(L.Pick("📋 Copy", "📋 Kopyala"));
                copyBtn.FontSize = 10.5;
                copyBtn.Padding = new Thickness(6, 2, 6, 2);
                copyBtn.Margin = new Thickness(0, 0, 4, 0);
                ProviderUsage capturedUsage = usage;
                copyBtn.Click += delegate(object s, RoutedEventArgs e)
                {
                    try
                    {
                        Clipboard.SetText(BuildShareSummary(capturedUsage));
                        copyBtn.Content = L.Pick("✓ Copied", "✓ Kopyalandı");
                        copyBtn.Foreground = Palette.Green;
                    }
                    catch { }
                };

                Button manageBtn = UiFactory.CreateGhostButton(L.Pick("Settings →", "Ayar →"));
                manageBtn.FontSize = 10.5;
                manageBtn.Padding = new Thickness(6, 2, 6, 2);
                manageBtn.Click += delegate(object s, RoutedEventArgs e)
                {
                    if (!_isPinned) Hide();
                    if (_onOpenSettingsTab != null) _onOpenSettingsTab("connections");
                };

                actStack.Children.Add(copyBtn);
                actStack.Children.Add(manageBtn);
                Grid.SetColumn(actStack, 1);
                metaRow.Children.Add(actStack);

                drawer.Children.Add(metaRow);
                sp.Children.Add(drawer);
            }

            return sp;
        }

        private UIElement BuildGroupHeader(string groupLabel, bool isFirst)
        {
            Grid g = new Grid { Margin = new Thickness(0, isFirst ? 0 : 6, 0, 6) };
            g.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });
            g.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });

            string low = (groupLabel ?? "").ToLowerInvariant();
            Brush dotColor = low.Contains("gemini") ? Palette.Blue : (low.Contains("claude") ? Palette.ClaudeCoral : Palette.TextMuted);

            StackPanel left = new StackPanel { Orientation = Orientation.Horizontal, VerticalAlignment = VerticalAlignment.Center };
            left.Children.Add(new Ellipse
            {
                Width = 5,
                Height = 5,
                Fill = dotColor,
                Margin = new Thickness(0, 1, 6, 0),
                VerticalAlignment = VerticalAlignment.Center
            });
            left.Children.Add(new TextBlock
            {
                Text = groupLabel,
                FontSize = 10.5,
                FontWeight = FontWeights.Medium,
                Foreground = Palette.TextSecondary
            });
            Grid.SetColumn(left, 0);
            g.Children.Add(left);

            Border line = new Border
            {
                Height = 1,
                Background = Palette.Hex("#252529"),
                VerticalAlignment = VerticalAlignment.Center,
                Margin = new Thickness(8, 1, 0, 0)
            };
            Grid.SetColumn(line, 1);
            g.Children.Add(line);

            return g;
        }

        private UIElement BuildAntigravityFilterChips()
        {
            Border box = new Border
            {
                Background = Palette.BgInput,
                BorderBrush = Palette.Divider,
                BorderThickness = new Thickness(1),
                CornerRadius = new CornerRadius(7),
                Padding = new Thickness(9, 6, 9, 6),
                Margin = new Thickness(0, 0, 0, 4)
            };

            Grid g = new Grid();
            g.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
            g.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });

            g.Children.Add(new TextBlock
            {
                Text = L.Pick("Visible groups:", "Gösterilen gruplar:"),
                FontSize = 10.5,
                Foreground = Palette.TextMuted,
                VerticalAlignment = VerticalAlignment.Center
            });

            StackPanel chips = new StackPanel { Orientation = Orientation.Horizontal };
            chips.Children.Add(CreateFilterChip("Gemini", Palette.Blue, _settings.AntigravityShowGemini, delegate(bool next)
            {
                _settings.AntigravityShowGemini = next;
                SettingsStore.Save(_settings);
                if (_onSettingsQuickChanged != null) _onSettingsQuickChanged();
            }));
            chips.Children.Add(CreateFilterChip("Claude & GPT", Palette.ClaudeCoral, _settings.AntigravityShowClaudeGpt, delegate(bool next)
            {
                _settings.AntigravityShowClaudeGpt = next;
                SettingsStore.Save(_settings);
                if (_onSettingsQuickChanged != null) _onSettingsQuickChanged();
            }));

            Grid.SetColumn(chips, 1);
            g.Children.Add(chips);
            box.Child = g;
            return box;
        }

        private Button CreateFilterChip(string label, Brush dotColor, bool active, Action<bool> onToggle)
        {
            StackPanel content = new StackPanel { Orientation = Orientation.Horizontal, VerticalAlignment = VerticalAlignment.Center };
            content.Children.Add(new Ellipse
            {
                Width = 5,
                Height = 5,
                Fill = active ? dotColor : Palette.TextMuted,
                Margin = new Thickness(0, 1, 5, 0)
            });
            content.Children.Add(new TextBlock
            {
                Text = label,
                FontSize = 10.5,
                Foreground = active ? Palette.TextPrimary : Palette.TextMuted
            });

            Button btn = new Button
            {
                Content = content,
                Background = active ? Palette.BgSelected : Brushes.Transparent,
                BorderBrush = active ? Palette.BorderWindow : Palette.Divider,
                BorderThickness = new Thickness(1),
                Padding = new Thickness(7, 2.5, 8, 2.5),
                Margin = new Thickness(5, 0, 0, 0),
                Cursor = Cursors.Hand,
                ToolTip = active ? L.Pick("Click to hide", "Gizlemek için tıkla") : L.Pick("Click to show", "Göstermek için tıkla")
            };
            btn.Template = UiFactory.CreateRoundedTemplate(10, Palette.BgHover);
            btn.Click += delegate(object s, RoutedEventArgs e)
            {
                if (onToggle != null) onToggle(!active);
            };
            return btn;
        }

        private string BuildShareSummary(ProviderUsage u)
        {
            List<string> parts = new List<string>();
            string head = u.ProviderName + (!string.IsNullOrEmpty(u.PlanTag) ? (" (" + u.PlanTag + ")") : "");
            if (u.Buckets != null)
            {
                for (int i = 0; i < u.Buckets.Count; i++)
                {
                    UsageBucket b = u.Buckets[i];
                    if (b == null || !b.IsAvailable) continue;
                    int val = (int)Math.Round(_settings.ShowUsedInsteadOfRemaining ? b.UtilizationPercent : b.RemainingPercent);
                    string sfx = _settings.ShowUsedInsteadOfRemaining ? "% kull." : "% kaldı";
                    string grp = !string.IsNullOrEmpty(b.GroupLabel) ? (b.GroupLabel + " ") : "";
                    parts.Add(string.Format("{0}{1}: {2}{3} ({4})", grp, b.ShortLabel, val, sfx, b.FormatShortCountdown()));
                }
            }
            return head + " — " + (parts.Count > 0 ? string.Join(" | ", parts.ToArray()) : u.StatusBadge);
        }

        private UIElement BuildMeterRow(UsageBucket bucket)
        {
            Grid row = new Grid { Margin = new Thickness(0, 0, 0, _settings.CompactMode ? 6 : 8) };
            row.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(36) });
            row.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
            row.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(76) });

            TextBlock lbl = new TextBlock
            {
                Text = bucket.ShortLabel ?? "--",
                ToolTip = bucket.Title,
                FontSize = 11.5,
                Foreground = Palette.TextSecondary,
                VerticalAlignment = VerticalAlignment.Top,
                Margin = new Thickness(0, 1, 0, 0)
            };
            Grid.SetColumn(lbl, 0);
            row.Children.Add(lbl);

            StackPanel mid = new StackPanel();
            Grid barHost = new Grid { Height = 14, Margin = new Thickness(0, 1, 8, 1) };

            double remPct = bucket.RemainingPercent;
            bool isCritical = remPct <= 10.0;
            bool isLow = remPct <= 25.0;

            Brush fillBrush = isCritical ? Palette.BarFillCritical : (isLow ? Palette.BarFillLow : Palette.BarFillNormal);
            Brush trackBrush = isCritical ? Palette.BarTrackCritical : (isLow ? Palette.BarTrackLow : Palette.BarTrackNormal);

            double barValue = _settings.ShowUsedInsteadOfRemaining ? bucket.UtilizationPercent : remPct;
            barValue = Math.Max(0.0, Math.Min(100.0, barValue));

            Border track = new Border
            {
                Height = 6,
                CornerRadius = new CornerRadius(3),
                Background = trackBrush,
                VerticalAlignment = VerticalAlignment.Center,
                ClipToBounds = true
            };

            Grid barGrid = new Grid();
            barGrid.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(barValue, GridUnitType.Star) });
            barGrid.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(100.0 - barValue, GridUnitType.Star) });
            if (barValue > 0.2)
            {
                Border fill = new Border { CornerRadius = new CornerRadius(3), Background = fillBrush };
                Grid.SetColumn(fill, 0);
                barGrid.Children.Add(fill);
            }
            track.Child = barGrid;
            barHost.Children.Add(track);

            // Vertical Time Pace Tick with crisp contrast halo
            if (_settings.ShowPaceMarkers)
            {
                double? remFrac = bucket.RemainingTimeFraction();
                if (remFrac.HasValue && remFrac.Value > 0.02 && remFrac.Value < 0.98)
                {
                    double tickFrac = _settings.ShowUsedInsteadOfRemaining ? (1.0 - remFrac.Value) : remFrac.Value;
                    Canvas tickCanvas = new Canvas { IsHitTestVisible = false };
                    Border tick = new Border
                    {
                        Width = 3,
                        Height = 11,
                        CornerRadius = new CornerRadius(1),
                        Background = Palette.Hex("#E4E4E7"),
                        BorderBrush = Palette.Hex("#141416"),
                        BorderThickness = new Thickness(0.6)
                    };
                    Canvas.SetTop(tick, 1.5);
                    tickCanvas.Children.Add(tick);
                    double capturedFrac = tickFrac;
                    tickCanvas.SizeChanged += delegate(object s, SizeChangedEventArgs e)
                    {
                        double w = tickCanvas.ActualWidth;
                        if (w > 6)
                        {
                            double x = (w * capturedFrac) - 1.5;
                            if (x < 1) x = 1;
                            if (x > w - 4) x = w - 4;
                            Canvas.SetLeft(tick, x);
                        }
                    };
                    barHost.Children.Add(tickCanvas);
                }
            }

            mid.Children.Add(barHost);

            if (!_settings.CompactMode)
            {
                string sub = bucket.FormatResetCountdown(_settings.ShowClockInReset);
                if (!string.IsNullOrEmpty(bucket.DetailText))
                {
                    sub = string.IsNullOrEmpty(sub) ? bucket.DetailText : (bucket.DetailText + " · " + sub);
                }
                if (!string.IsNullOrEmpty(sub))
                {
                    mid.Children.Add(new TextBlock
                    {
                        Text = sub,
                        FontSize = 10.5,
                        Foreground = Palette.TextMuted,
                        Margin = new Thickness(0, 1, 0, 0)
                    });
                }

                if (_settings.ShowPaceWarnings)
                {
                    string paceWarn = bucket.FormatPaceWarning();
                    if (!string.IsNullOrEmpty(paceWarn))
                    {
                        mid.Children.Add(new TextBlock
                        {
                            Text = "▲ " + paceWarn,
                            FontFamily = new FontFamily("Segoe UI Semibold"),
                            FontSize = 10.5,
                            Foreground = Palette.Orange,
                            Margin = new Thickness(0, 2, 0, 0)
                        });
                    }
                }
            }

            Grid.SetColumn(mid, 1);
            row.Children.Add(mid);

            int displayPct = (int)Math.Round(_settings.ShowUsedInsteadOfRemaining ? bucket.UtilizationPercent : remPct);
            string suffix = _settings.ShowUsedInsteadOfRemaining ? L.Pick(" used", " kull.") : L.Pick(" left", " kaldı");
            Brush pctBrush = isCritical ? Palette.Red : (isLow ? Palette.Orange : Palette.TextPrimary);

            StackPanel right = new StackPanel
            {
                Orientation = Orientation.Horizontal,
                HorizontalAlignment = HorizontalAlignment.Right,
                VerticalAlignment = VerticalAlignment.Top
            };
            right.Children.Add(new TextBlock
            {
                Text = displayPct.ToString() + "%",
                FontFamily = new FontFamily("Segoe UI Semibold"),
                FontSize = 13,
                Foreground = pctBrush,
                VerticalAlignment = VerticalAlignment.Bottom
            });
            right.Children.Add(new TextBlock
            {
                Text = suffix,
                FontSize = 10.5,
                Foreground = (isLow || isCritical) ? pctBrush : Palette.TextMuted,
                VerticalAlignment = VerticalAlignment.Bottom,
                Margin = new Thickness(1, 0, 0, 1)
            });
            Grid.SetColumn(right, 2);
            row.Children.Add(right);

            return row;
        }

        private UIElement BuildLocalStatsRow(LocalUsageStats stats)
        {
            StackPanel sp = new StackPanel { Orientation = Orientation.Horizontal, Margin = new Thickness(0, 2, 0, 0) };

            if (stats.IsTokenBased)
            {
                if (stats.TodayTokens > 0)
                {
                    sp.Children.Add(new TextBlock { Text = L.Pick("Today  ", "Bugün  "), FontSize = 11, Foreground = Palette.TextMuted });
                    sp.Children.Add(new TextBlock
                    {
                        Text = LocalUsageStats.FormatTokens(stats.TodayTokens),
                        FontFamily = new FontFamily("Segoe UI Semibold"),
                        FontSize = 11,
                        Foreground = Palette.TextPrimary
                    });
                    sp.Children.Add(new TextBlock { Text = L.Pick(" tokens  ·  ", " token  ·  "), FontSize = 11, Foreground = Palette.TextMuted });
                    sp.Children.Add(new TextBlock
                    {
                        Text = LocalUsageStats.FormatUsd(stats.TodayCostUsd),
                        FontFamily = new FontFamily("Segoe UI Semibold"),
                        FontSize = 11,
                        Foreground = Palette.TextPrimary
                    });
                    sp.Children.Add(new TextBlock { Text = L.Pick(" API est.", " API tahm."), FontSize = 11, Foreground = Palette.TextMuted });
                }
                else
                {
                    sp.Children.Add(new TextBlock { Text = L.Pick("Today 0  ·  7d:  ", "Bugün 0  ·  7 gün:  "), FontSize = 11, Foreground = Palette.TextMuted });
                    sp.Children.Add(new TextBlock
                    {
                        Text = LocalUsageStats.FormatTokens(stats.WeekTokens),
                        FontFamily = new FontFamily("Segoe UI Semibold"),
                        FontSize = 11,
                        Foreground = Palette.TextPrimary
                    });
                    sp.Children.Add(new TextBlock { Text = L.Pick(" tokens · ", " token · "), FontSize = 11, Foreground = Palette.TextMuted });
                    sp.Children.Add(new TextBlock
                    {
                        Text = LocalUsageStats.FormatUsd(stats.WeekCostUsd),
                        FontFamily = new FontFamily("Segoe UI Semibold"),
                        FontSize = 11,
                        Foreground = Palette.TextPrimary
                    });
                }
            }
            else
            {
                sp.Children.Add(new TextBlock { Text = L.Pick("Today  ", "Bugün  "), FontSize = 11, Foreground = Palette.TextMuted });
                sp.Children.Add(new TextBlock
                {
                    Text = stats.TodayEvents.ToString(),
                    FontFamily = new FontFamily("Segoe UI Semibold"),
                    FontSize = 11,
                    Foreground = Palette.TextPrimary
                });
                sp.Children.Add(new TextBlock
                {
                    Text = string.Format(L.Pick(" local sessions  ·  7d: {0}", " yerel oturum  ·  7g: {0} oturum"), stats.WeekEvents),
                    FontSize = 11,
                    Foreground = Palette.TextMuted
                });
            }

            return sp;
        }

        public void ShowNearTray()
        {
            ApplyTheme();
            RenderAll();

            // Measure exact final size BEFORE Show() and show directly at Opacity = 1.0 (zero flicker / zero teleport!)
            double finalHeight = MeasureExactHeight();
            Height = finalHeight;

            if (!_isPinned)
            {
                PlaceOnActiveTrayScreen(Width, finalHeight);
            }

            BeginAnimation(Window.OpacityProperty, null);
            Opacity = 1.0;
            Show();
            Activate();
        }

        public void PositionNearTray()
        {
            double finalHeight = MeasureExactHeight();
            Height = finalHeight;
            if (!_isPinned)
            {
                PlaceOnActiveTrayScreen(Width, finalHeight);
            }
        }

        private double MeasureExactHeight()
        {
            FrameworkElement root = Content as FrameworkElement;
            if (root == null) return 380.0;
            root.Measure(new Size(Width, 720.0));
            double h = Math.Ceiling(root.DesiredSize.Height);
            if (h < 180.0) h = 180.0;
            if (h > 700.0) h = 700.0;
            return h;
        }

        private void PlaceOnActiveTrayScreen(double winW, double winH)
        {
            // Determine the exact monitor where the user clicked the tray icon (multi-monitor safe!)
            System.Drawing.Point cursorPx = System.Windows.Forms.Cursor.Position;
            System.Windows.Forms.Screen screen = System.Windows.Forms.Screen.FromPoint(cursorPx);
            if (screen == null) screen = System.Windows.Forms.Screen.PrimaryScreen;
            System.Drawing.Rectangle waPx = screen.WorkingArea;

            double scaleX = 1.0;
            double scaleY = 1.0;
            try
            {
                PresentationSource src = PresentationSource.FromVisual(this);
                if (src != null && src.CompositionTarget != null)
                {
                    Matrix m = src.CompositionTarget.TransformFromDevice;
                    scaleX = m.M11;
                    scaleY = m.M22;
                }
                else
                {
                    using (System.Drawing.Graphics g = System.Drawing.Graphics.FromHwnd(IntPtr.Zero))
                    {
                        scaleX = 96.0 / g.DpiX;
                        scaleY = 96.0 / g.DpiY;
                    }
                }
            }
            catch { }

            double waLeft = waPx.Left * scaleX;
            double waTop = waPx.Top * scaleY;
            double waRight = waPx.Right * scaleX;
            double waBottom = waPx.Bottom * scaleY;

            // Anchor cleanly to bottom-right of the clicked screen, clamped strictly inside that screen's bounds
            double targetLeft = waRight - winW - 4.0;
            double targetTop = waBottom - winH - 4.0;

            if (targetLeft < waLeft + 4.0) targetLeft = waLeft + 4.0;
            if (targetLeft + winW > waRight - 2.0) targetLeft = waRight - winW - 2.0;
            if (targetTop < waTop + 4.0) targetTop = waTop + 4.0;
            if (targetTop + winH > waBottom - 2.0) targetTop = waBottom - winH - 2.0;

            Left = Math.Round(targetLeft);
            Top = Math.Round(targetTop);
        }

        private static Border CreateDivider()
        {
            return new Border { Height = 1, Background = Palette.Divider };
        }
    }
}
