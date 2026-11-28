using System;
using System.Collections.Generic;
using System.Windows;
using System.Windows.Controls;
using System.Windows.Input;
using System.Windows.Media;

namespace AIUsageTray
{
    public class SettingsWindow : Window
    {
        private readonly AppSettings _settings;
        private readonly List<IUsageProvider> _providers;
        private readonly AntigravityUsageService _antigravityService;
        private readonly Action _onApplied;

        private readonly Dictionary<string, Button> _navButtons = new Dictionary<string, Button>();
        private Border _outerBorder;
        private Border _titleBarBorder;
        private Border _sidebarBorder;
        private Border _footerBorder;
        private TextBlock _titleText;
        private TextBlock _footerHintText;
        private Button _doneBtn;
        private ContentControl _pageHost;
        private string _activeTab = "general";

        public SettingsWindow(
            AppSettings settings,
            List<IUsageProvider> providers,
            AntigravityUsageService antigravityService,
            Action onApplied)
        {
            _settings = settings;
            _providers = providers;
            _antigravityService = antigravityService;
            _onApplied = onApplied;

            Title = L.Pick("AI Usage — Settings", "AI Usage — Ayarlar");
            Width = 668;
            Height = 588;
            WindowStyle = WindowStyle.None;
            AllowsTransparency = true;
            Background = Brushes.Transparent;
            WindowStartupLocation = WindowStartupLocation.CenterScreen;
            ResizeMode = ResizeMode.NoResize;
            Topmost = true;

            Palette.ApplyCrispRendering(this);
            Icon = ProviderGlyphs.GetAppWindowIcon();
            BuildUi();
            SwitchTab("general");

            KeyDown += delegate(object s, KeyEventArgs e)
            {
                if (e.Key == Key.Escape) Close();
            };
        }

        private void BuildUi()
        {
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
                Background = Palette.Hex("#44000000"),
                Padding = new Thickness(1.5)
            };

            _outerBorder = new Border
            {
                CornerRadius = new CornerRadius(12),
                Background = Palette.GetWindowBg(_settings.ThemeMode),
                BorderBrush = Palette.BorderWindow,
                BorderThickness = new Thickness(1)
            };

            Grid shell = new Grid();
            shell.RowDefinitions.Add(new RowDefinition { Height = GridLength.Auto });
            shell.RowDefinitions.Add(new RowDefinition { Height = new GridLength(1, GridUnitType.Star) });
            shell.RowDefinitions.Add(new RowDefinition { Height = GridLength.Auto });

            // Draggable Titlebar
            _titleBarBorder = new Border
            {
                Background = Palette.GetSidebarBg(_settings.ThemeMode),
                CornerRadius = new CornerRadius(12, 12, 0, 0),
                BorderBrush = Palette.Divider,
                BorderThickness = new Thickness(0, 0, 0, 1),
                Padding = new Thickness(16, 10, 10, 10)
            };
            _titleBarBorder.MouseLeftButtonDown += delegate(object s, MouseButtonEventArgs e)
            {
                if (e.ButtonState == MouseButtonState.Pressed) DragMove();
            };

            Grid tbGrid = new Grid();
            tbGrid.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
            tbGrid.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });

            StackPanel tbLeft = new StackPanel { Orientation = Orientation.Horizontal, VerticalAlignment = VerticalAlignment.Center };
            UIElement tbGlyph = ProviderGlyphs.CreateAppLogo(18);
            FrameworkElement tbGlyphFe = tbGlyph as FrameworkElement;
            if (tbGlyphFe != null) tbGlyphFe.Margin = new Thickness(0, 0, 8, 0);
            tbLeft.Children.Add(tbGlyph);
            _titleText = new TextBlock
            {
                Text = L.Pick("AI Usage Settings", "AI Usage Ayarları"),
                FontFamily = new FontFamily("Segoe UI Semibold"),
                FontSize = 13.5,
                Foreground = Palette.TextPrimary
            };
            tbLeft.Children.Add(_titleText);
            Grid.SetColumn(tbLeft, 0);
            tbGrid.Children.Add(tbLeft);

            Button closeBtn = UiFactory.CreateIconButton("✕", L.Pick("Close", "Kapat"));
            closeBtn.FontSize = 11.5;
            closeBtn.Click += delegate(object s, RoutedEventArgs e) { Close(); };
            Grid.SetColumn(closeBtn, 1);
            tbGrid.Children.Add(closeBtn);

            _titleBarBorder.Child = tbGrid;
            Grid.SetRow(_titleBarBorder, 0);
            shell.Children.Add(_titleBarBorder);

            // Body: Sidebar + Page Host
            Grid body = new Grid();
            body.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(160) });
            body.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });

            _sidebarBorder = new Border
            {
                Background = Palette.GetSidebarBg(_settings.ThemeMode),
                BorderBrush = Palette.Divider,
                BorderThickness = new Thickness(0, 0, 1, 0),
                Padding = new Thickness(8, 12, 8, 12)
            };

            StackPanel navStack = new StackPanel();
            AddNavItem(navStack, "general", "");
            AddNavItem(navStack, "providers", "");
            AddNavItem(navStack, "connections", "");
            AddNavItem(navStack, "notifications", "");
            _sidebarBorder.Child = navStack;
            Grid.SetColumn(_sidebarBorder, 0);
            body.Children.Add(_sidebarBorder);

            _pageHost = new ContentControl { Margin = new Thickness(0) };
            Grid.SetColumn(_pageHost, 1);
            body.Children.Add(_pageHost);

            Grid.SetRow(body, 1);
            shell.Children.Add(body);

            // Footer
            _footerBorder = new Border
            {
                Background = Palette.GetSidebarBg(_settings.ThemeMode),
                CornerRadius = new CornerRadius(0, 0, 12, 12),
                BorderBrush = Palette.Divider,
                BorderThickness = new Thickness(0, 1, 0, 0),
                Padding = new Thickness(16, 10, 14, 10)
            };
            Grid fGrid = new Grid();
            fGrid.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
            fGrid.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });

            _footerHintText = new TextBlock
            {
                Text = L.Pick("Changes are saved automatically to local settings.", "Değişiklikler otomatik olarak yerel ayarlara kaydedilir."),
                FontSize = 11,
                Foreground = Palette.TextMuted,
                VerticalAlignment = VerticalAlignment.Center
            };
            fGrid.Children.Add(_footerHintText);

            _doneBtn = UiFactory.CreatePrimaryButton(L.Pick("Apply & Refresh", "Uygula ve Yenile"));
            _doneBtn.Click += delegate(object s, RoutedEventArgs e)
            {
                SettingsStore.Save(_settings);
                if (_onApplied != null) _onApplied();
                Close();
            };
            Grid.SetColumn(_doneBtn, 1);
            fGrid.Children.Add(_doneBtn);

            _footerBorder.Child = fGrid;
            Grid.SetRow(_footerBorder, 2);
            shell.Children.Add(_footerBorder);

            _outerBorder.Child = shell;
            shadowInner.Child = _outerBorder;
            shadowOuter.Child = shadowInner;
            Content = shadowOuter;

            RefreshChromeLanguage();
        }

        private void RefreshChromeLanguage()
        {
            Title = L.Pick("AI Usage — Settings", "AI Usage — Ayarlar");
            if (_titleText != null) _titleText.Text = L.Pick("AI Usage Settings", "AI Usage Ayarları");
            if (_footerHintText != null) _footerHintText.Text = L.Pick("Changes are saved automatically to local settings.", "Değişiklikler otomatik olarak yerel ayarlara kaydedilir.");
            if (_doneBtn != null) _doneBtn.Content = L.Pick("Apply & Refresh", "Uygula ve Yenile");

            if (_navButtons.ContainsKey("general")) _navButtons["general"].Content = L.Pick("⚙  General", "⚙  Genel");
            if (_navButtons.ContainsKey("providers")) _navButtons["providers"].Content = L.Pick("◈  Providers", "◈  Sağlayıcılar");
            if (_navButtons.ContainsKey("connections")) _navButtons["connections"].Content = L.Pick("⚡  Connections", "⚡  Bağlantılar");
            if (_navButtons.ContainsKey("notifications")) _navButtons["notifications"].Content = L.Pick("🔔  Alerts & Icon", "🔔  Bildirim & İkon");
        }

        private void ApplyTheme()
        {
            Brush winBg = Palette.GetWindowBg(_settings.ThemeMode);
            Brush sideBg = Palette.GetSidebarBg(_settings.ThemeMode);
            if (_outerBorder != null) _outerBorder.Background = winBg;
            if (_titleBarBorder != null) _titleBarBorder.Background = sideBg;
            if (_sidebarBorder != null) _sidebarBorder.Background = sideBg;
            if (_footerBorder != null) _footerBorder.Background = sideBg;
        }

        private void AddNavItem(StackPanel parent, string key, string label)
        {
            Button btn = new Button
            {
                Content = label,
                FontFamily = new FontFamily("Segoe UI"),
                FontSize = 12,
                HorizontalContentAlignment = HorizontalAlignment.Left,
                Padding = new Thickness(10, 7, 10, 7),
                Margin = new Thickness(0, 0, 0, 3),
                BorderThickness = new Thickness(0),
                Cursor = Cursors.Hand
            };

            ControlTemplate tpl = new ControlTemplate(typeof(Button));
            FrameworkElementFactory bd = new FrameworkElementFactory(typeof(Border));
            bd.Name = "bd";
            bd.SetValue(Border.CornerRadiusProperty, new CornerRadius(7));
            bd.SetBinding(Border.BackgroundProperty, new System.Windows.Data.Binding("Background") { RelativeSource = new System.Windows.Data.RelativeSource(System.Windows.Data.RelativeSourceMode.TemplatedParent) });
            bd.SetBinding(Border.PaddingProperty, new System.Windows.Data.Binding("Padding") { RelativeSource = new System.Windows.Data.RelativeSource(System.Windows.Data.RelativeSourceMode.TemplatedParent) });
            FrameworkElementFactory cp = new FrameworkElementFactory(typeof(ContentPresenter));
            cp.SetValue(ContentPresenter.HorizontalAlignmentProperty, HorizontalAlignment.Left);
            cp.SetValue(ContentPresenter.VerticalAlignmentProperty, VerticalAlignment.Center);
            bd.AppendChild(cp);
            tpl.VisualTree = bd;
            btn.Template = tpl;

            btn.Click += delegate(object s, RoutedEventArgs e) { SwitchTab(key); };
            _navButtons[key] = btn;
            parent.Children.Add(btn);
        }

        public void SwitchTab(string key)
        {
            _activeTab = key;
            RefreshChromeLanguage();
            foreach (KeyValuePair<string, Button> kv in _navButtons)
            {
                bool active = kv.Key == key;
                kv.Value.Background = active ? Palette.BgSelected : Brushes.Transparent;
                kv.Value.Foreground = active ? Palette.TextPrimary : Palette.TextSecondary;
                kv.Value.FontWeight = active ? FontWeights.SemiBold : FontWeights.Normal;
            }

            UIElement content;
            if (key == "providers") content = BuildProvidersPage();
            else if (key == "connections") content = BuildConnectionsPage();
            else if (key == "notifications") content = BuildNotificationsPage();
            else content = BuildGeneralPage();

            _pageHost.Content = UiFactory.CreateDarkScrollViewer(content, 0);
        }

        private UIElement BuildGeneralPage()
        {
            StackPanel sp = new StackPanel { Margin = new Thickness(18, 16, 18, 16) };
            sp.Children.Add(PageTitle(
                L.Pick("General & Appearance", "Genel & Görünüm"),
                L.Pick("Language, display preferences, refresh schedule, and startup.", "Dil, panel davranışı, gösterim modu ve yenileme tercihleri.")));

            // Language selector (English default, Turkish 2nd)
            SegmentedControl langSeg = new SegmentedControl(new string[] { "English", "Türkçe" }, L.IsTr ? 1 : 0);
            langSeg.SelectionChanged += delegate(int i)
            {
                _settings.Language = (i == 1) ? "tr" : "en";
                L.CurrentLanguage = _settings.Language;
                RefreshChromeLanguage();
                SaveAndNotify();
                SwitchTab("general");
            };
            sp.Children.Add(SettingRow(
                L.Pick("Language", "Dil"),
                L.Pick("Switch interface language instantly.", "Uygulama dilini anında değiştir."),
                langSeg));

            // Refresh interval
            int intIdx = 1;
            if (_settings.RefreshIntervalMinutes <= 2) intIdx = 0;
            else if (_settings.RefreshIntervalMinutes <= 5) intIdx = 1;
            else if (_settings.RefreshIntervalMinutes <= 10) intIdx = 2;
            else intIdx = 3;

            string[] intLabels = L.IsTr
                ? new string[] { "2dk", "5dk", "10dk", "15dk" }
                : new string[] { "2m", "5m", "10m", "15m" };
            SegmentedControl intSeg = new SegmentedControl(intLabels, intIdx);
            intSeg.SelectionChanged += delegate(int i)
            {
                int[] map = new int[] { 2, 5, 10, 15 };
                _settings.RefreshIntervalMinutes = map[i];
                SaveAndNotify();
            };
            sp.Children.Add(SettingRow(
                L.Pick("Refresh Interval", "Yenileme Sıklığı"),
                L.Pick("5 minutes is recommended to avoid API rate limits.", "API hız sınırına takılmamak için 5dk önerilir."),
                intSeg));

            // Remaining vs Used
            SegmentedControl pctSeg = new SegmentedControl(
                new string[] { L.Pick("Remaining %", "Kalan %"), L.Pick("Used %", "Kullanılan %") },
                _settings.ShowUsedInsteadOfRemaining ? 1 : 0);
            pctSeg.SelectionChanged += delegate(int i)
            {
                _settings.ShowUsedInsteadOfRemaining = (i == 1);
                SaveAndNotify();
            };
            sp.Children.Add(SettingRow(
                L.Pick("Percentage Display", "Yüzde Gösterimi"),
                L.Pick("Show quota remaining or quota consumed on bars.", "Barlar ve rakamlar kalan mı yoksa harcanan % mi göstersin."),
                pctSeg));

            // Density
            SegmentedControl densSeg = new SegmentedControl(
                new string[] { L.Pick("Detailed", "Detaylı"), L.Pick("Compact", "Kompakt") },
                _settings.CompactMode ? 1 : 0);
            densSeg.SelectionChanged += delegate(int i)
            {
                _settings.CompactMode = (i == 1);
                SaveAndNotify();
            };
            sp.Children.Add(SettingRow(
                L.Pick("Panel Density", "Görünüm Yoğunluğu"),
                L.Pick("Compact mode hides subtitles for an ultra-clean layout.", "Kompakt modda alt satırlar gizlenerek daha sade görünür."),
                densSeg));

            // Theme
            string[] themeIds = new string[] { "charcoal", "oled", "glass" };
            int tIdx = 0;
            for (int i = 0; i < themeIds.Length; i++)
            {
                if (string.Equals(_settings.ThemeMode, themeIds[i], StringComparison.OrdinalIgnoreCase)) { tIdx = i; break; }
            }
            SegmentedControl themeSeg = new SegmentedControl(
                new string[] { "Charcoal", "OLED", L.Pick("Glass", "Saydam") },
                tIdx);
            themeSeg.SelectionChanged += delegate(int i)
            {
                _settings.ThemeMode = themeIds[i];
                ApplyTheme();
                SaveAndNotify();
            };
            sp.Children.Add(SettingRow(
                L.Pick("Panel Theme", "Panel Teması"),
                L.Pick("Neutral charcoal, pure OLED black, or translucent glass.", "Koyu nötr charcoal, saf siyah OLED veya yarı saydam cam."),
                themeSeg));

            sp.Children.Add(SectionDivider());

            ToggleSwitch paceSw = new ToggleSwitch(_settings.ShowPaceMarkers);
            paceSw.Toggled += delegate(bool v) { _settings.ShowPaceMarkers = v; SaveAndNotify(); };
            sp.Children.Add(SettingRow(
                L.Pick("Time Pace Marker", "Zaman Pace Çizgisi"),
                L.Pick("Vertical tick showing how much of the quota window has elapsed.", "Bar üstünde pencerenin ne kadarının geçtiğini gösteren çentik."),
                paceSw));

            ToggleSwitch warnSw = new ToggleSwitch(_settings.ShowPaceWarnings);
            warnSw.Toggled += delegate(bool v) { _settings.ShowPaceWarnings = v; SaveAndNotify(); };
            sp.Children.Add(SettingRow(
                L.Pick("Burn Rate Warning", "Erken Bitiş Uyarısı"),
                L.Pick("Warn when your current pace will exhaust quota before reset.", "Mevcut harcama hızı yenilenmeden önce bitecekse uyarı göster."),
                warnSw));

            ToggleSwitch localSw = new ToggleSwitch(_settings.ShowLocalStats);
            localSw.Toggled += delegate(bool v) { _settings.ShowLocalStats = v; SaveAndNotify(); };
            sp.Children.Add(SettingRow(
                L.Pick("Daily Token & API Estimate", "Günlük Token & Maliyet"),
                L.Pick("Read local JSONL logs for today's token count and API cost.", "Yerel JSONL loglarından bugünkü token ve API maliyet tahmini."),
                localSw));

            ToggleSwitch clockSw = new ToggleSwitch(_settings.ShowClockInReset);
            clockSw.Toggled += delegate(bool v) { _settings.ShowClockInReset = v; SaveAndNotify(); };
            sp.Children.Add(SettingRow(
                L.Pick("Show Exact Reset Clock", "Yenilenme Saatini Göster"),
                L.Pick("Show reset time next to countdown (e.g. Tue 06:59).", "Geri sayımın yanında tam saati (örn. Sal 06:59) göster."),
                clockSw));

            sp.Children.Add(SectionDivider());

            ToggleSwitch hkSw = new ToggleSwitch(_settings.EnableGlobalHotkey);
            hkSw.Toggled += delegate(bool v) { _settings.EnableGlobalHotkey = v; SaveAndNotify(); };
            sp.Children.Add(SettingRow(
                L.Pick("Global Hotkey (Ctrl + Alt + U)", "Global Kısayol (Ctrl + Alt + U)"),
                L.Pick("Toggle the panel from any app or game with the keyboard.", "Hangi uygulamada olursan ol paneli klavyeden anında aç/kapat."),
                hkSw));

            ToggleSwitch startSw = new ToggleSwitch(_settings.StartWithWindows);
            startSw.Toggled += delegate(bool v) { _settings.StartWithWindows = v; SaveAndNotify(); };
            sp.Children.Add(SettingRow(
                L.Pick("Start with Windows", "Windows ile Otomatik Başlat"),
                L.Pick("Launch quietly in the system tray on sign-in.", "Bilgisayar açıldığında görev çubuğunda arka planda başlasın."),
                startSw));

            return sp;
        }

        private UIElement BuildProvidersPage()
        {
            StackPanel sp = new StackPanel { Margin = new Thickness(18, 16, 18, 16) };
            sp.Children.Add(PageTitle(
                L.Pick("AI Providers", "AI Sağlayıcıları"),
                L.Pick("Enable, disable, and reorder the providers shown in your panel.", "Panelde görünmesini istediğin servisleri aç/kapa ve sırala.")));

            _settings.EnsureDefaultProviders();

            for (int i = 0; i < _settings.Providers.Count; i++)
            {
                int idx = i;
                ProviderConfig cfg = _settings.Providers[i];
                IUsageProvider prov = FindProvider(cfg.Id);
                if (prov == null) continue;

                Border card = new Border
                {
                    Background = Palette.BgCard,
                    BorderBrush = Palette.Divider,
                    BorderThickness = new Thickness(1),
                    CornerRadius = new CornerRadius(9),
                    Padding = new Thickness(12, 10, 12, 10),
                    Margin = new Thickness(0, 0, 0, 8)
                };

                Grid g = new Grid();
                g.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });
                g.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
                g.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });

                UIElement glyph = ProviderGlyphs.Create(prov.Id, 18);
                Border glyphWrap = new Border
                {
                    Width = 30, Height = 30, CornerRadius = new CornerRadius(7),
                    Background = Palette.BgInput, Margin = new Thickness(0, 0, 10, 0),
                    Child = glyph
                };
                Grid.SetColumn(glyphWrap, 0);
                g.Children.Add(glyphWrap);

                StackPanel info = new StackPanel { VerticalAlignment = VerticalAlignment.Center, Margin = new Thickness(0, 0, 10, 0) };
                StackPanel nameRow = new StackPanel { Orientation = Orientation.Horizontal };
                nameRow.Children.Add(new TextBlock
                {
                    Text = prov.DisplayName,
                    FontFamily = new FontFamily("Segoe UI Semibold"),
                    FontSize = 12.5,
                    Foreground = Palette.TextPrimary
                });

                bool detected = prov.IsDetectedLocally();
                Border badge = new Border
                {
                    Background = detected ? Palette.GreenBg : Palette.BgPill,
                    CornerRadius = new CornerRadius(4),
                    Padding = new Thickness(6, 1, 6, 1.5),
                    Margin = new Thickness(7, 0, 0, 0),
                    VerticalAlignment = VerticalAlignment.Center,
                    Child = new TextBlock
                    {
                        Text = detected ? L.Pick("Detected", "PC'de algılandı") : L.Pick("Manual", "Manuel"),
                        FontSize = 10,
                        Foreground = detected ? Palette.Green : Palette.TextMuted
                    }
                };
                nameRow.Children.Add(badge);
                info.Children.Add(nameRow);

                info.Children.Add(new TextBlock
                {
                    Text = prov.Description,
                    FontSize = 10.5,
                    Foreground = Palette.TextMuted,
                    TextWrapping = TextWrapping.Wrap,
                    Margin = new Thickness(0, 2, 0, 0)
                });
                Grid.SetColumn(info, 1);
                g.Children.Add(info);

                StackPanel right = new StackPanel { Orientation = Orientation.Horizontal, VerticalAlignment = VerticalAlignment.Center };

                Button upBtn = UiFactory.CreateIconButton("↑", L.Pick("Move up", "Yukarı taşı"));
                upBtn.Width = 22; upBtn.Height = 22; upBtn.FontSize = 11;
                upBtn.IsEnabled = idx > 0;
                upBtn.Opacity = idx > 0 ? 1.0 : 0.3;
                upBtn.Click += delegate(object s, RoutedEventArgs e)
                {
                    if (idx > 0)
                    {
                        ProviderConfig tmp = _settings.Providers[idx - 1];
                        _settings.Providers[idx - 1] = _settings.Providers[idx];
                        _settings.Providers[idx] = tmp;
                        SaveAndNotify();
                        SwitchTab("providers");
                    }
                };

                Button downBtn = UiFactory.CreateIconButton("↓", L.Pick("Move down", "Aşağı taşı"));
                downBtn.Width = 22; downBtn.Height = 22; downBtn.FontSize = 11;
                downBtn.Margin = new Thickness(2, 0, 8, 0);
                downBtn.IsEnabled = idx < _settings.Providers.Count - 1;
                downBtn.Opacity = idx < _settings.Providers.Count - 1 ? 1.0 : 0.3;
                downBtn.Click += delegate(object s, RoutedEventArgs e)
                {
                    if (idx < _settings.Providers.Count - 1)
                    {
                        ProviderConfig tmp = _settings.Providers[idx + 1];
                        _settings.Providers[idx + 1] = _settings.Providers[idx];
                        _settings.Providers[idx] = tmp;
                        SaveAndNotify();
                        SwitchTab("providers");
                    }
                };

                ToggleSwitch sw = new ToggleSwitch(cfg.Enabled);
                sw.Toggled += delegate(bool val)
                {
                    cfg.Enabled = val;
                    SaveAndNotify();
                };

                right.Children.Add(upBtn);
                right.Children.Add(downBtn);
                right.Children.Add(sw);
                Grid.SetColumn(right, 2);
                g.Children.Add(right);

                if (prov.Id == "antigravity")
                {
                    StackPanel cardWrap = new StackPanel();
                    cardWrap.Children.Add(g);

                    Border subBox = new Border
                    {
                        Background = Palette.BgInput,
                        BorderBrush = Palette.Divider,
                        BorderThickness = new Thickness(1),
                        CornerRadius = new CornerRadius(7),
                        Padding = new Thickness(10, 7, 10, 7),
                        Margin = new Thickness(0, 9, 0, 0)
                    };
                    StackPanel subSp = new StackPanel();
                    subSp.Children.Add(new TextBlock
                    {
                        Text = L.Pick("Visible Antigravity model groups", "Gösterilecek Antigravity model grupları"),
                        FontSize = 10.5,
                        Foreground = Palette.TextMuted,
                        Margin = new Thickness(0, 0, 0, 6)
                    });

                    ToggleSwitch gemSw = new ToggleSwitch(_settings.AntigravityShowGemini);
                    gemSw.Toggled += delegate(bool v) { _settings.AntigravityShowGemini = v; SaveAndNotify(); };
                    subSp.Children.Add(MiniToggleRow(L.Pick("Gemini models (5H & WK)", "Gemini modelleri (5H & WK)"), Palette.Blue, gemSw, new Thickness(0, 0, 0, 6)));

                    ToggleSwitch cgSw = new ToggleSwitch(_settings.AntigravityShowClaudeGpt);
                    cgSw.Toggled += delegate(bool v) { _settings.AntigravityShowClaudeGpt = v; SaveAndNotify(); };
                    subSp.Children.Add(MiniToggleRow(L.Pick("Claude & GPT models (5H & WK)", "Claude ve GPT modelleri (5H & WK)"), Palette.ClaudeCoral, cgSw, new Thickness(0)));

                    subBox.Child = subSp;
                    cardWrap.Children.Add(subBox);
                    card.Child = cardWrap;
                }
                else
                {
                    card.Child = g;
                }
                sp.Children.Add(card);
            }

            return sp;
        }

        private UIElement BuildConnectionsPage()
        {
            StackPanel sp = new StackPanel { Margin = new Thickness(18, 16, 18, 16) };
            sp.Children.Add(PageTitle(
                L.Pick("Connections & Authentication", "Bağlantılar & Kimlik Doğrulama"),
                L.Pick("Test auto-detected sessions or configure optional tokens and cookies.", "Otomatik algılanan oturumları test et veya opsiyonel token/çerez ekle.")));

            for (int i = 0; i < _settings.Providers.Count; i++)
            {
                ProviderConfig cfg = _settings.Providers[i];
                IUsageProvider prov = FindProvider(cfg.Id);
                if (prov == null) continue;

                Border card = new Border
                {
                    Background = Palette.BgCard,
                    BorderBrush = Palette.Divider,
                    BorderThickness = new Thickness(1),
                    CornerRadius = new CornerRadius(9),
                    Padding = new Thickness(12, 10, 12, 10),
                    Margin = new Thickness(0, 0, 0, 10)
                };

                StackPanel cs = new StackPanel();

                // Header
                Grid head = new Grid { Margin = new Thickness(0, 0, 0, 7) };
                head.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
                head.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });

                StackPanel left = new StackPanel { Orientation = Orientation.Horizontal, VerticalAlignment = VerticalAlignment.Center };
                left.Children.Add(ProviderGlyphs.Create(prov.Id, 15));
                left.Children.Add(new TextBlock
                {
                    Text = prov.DisplayName,
                    FontFamily = new FontFamily("Segoe UI Semibold"),
                    FontSize = 12.5,
                    Foreground = Palette.TextPrimary,
                    Margin = new Thickness(7, 0, 0, 0),
                    VerticalAlignment = VerticalAlignment.Center
                });
                Grid.SetColumn(left, 0);
                head.Children.Add(left);

                TextBlock testStatus = new TextBlock
                {
                    Text = "",
                    FontSize = 11,
                    Foreground = Palette.TextMuted,
                    VerticalAlignment = VerticalAlignment.Center,
                    Margin = new Thickness(0, 0, 8, 0)
                };

                Button testBtn = UiFactory.CreateSecondaryButton(L.Pick("Test", "Test Et"));
                testBtn.FontSize = 11;
                testBtn.Padding = new Thickness(9, 3, 9, 3);
                IUsageProvider capturedProv = prov;
                testBtn.Click += async delegate(object s, RoutedEventArgs e)
                {
                    testBtn.IsEnabled = false;
                    testStatus.Text = L.Pick("Testing...", "Test ediliyor...");
                    testStatus.Foreground = Palette.TextMuted;
                    SettingsStore.Save(_settings);
                    try
                    {
                        ProviderUsage res = await capturedProv.FetchUsageAsync(_settings);
                        if (res.IsConnected)
                        {
                            string planPart = !string.IsNullOrEmpty(res.PlanTag) ? (res.PlanTag + " · ") : "";
                            UsageBucket b = res.PrimaryBucket();
                            string pctPart = b != null
                                ? string.Format(L.Pick("{0} {1}% left", "{0} %{1} kaldı"), b.ShortLabel, (int)Math.Round(b.RemainingPercent))
                                : res.StatusBadge;
                            testStatus.Text = "✓ " + planPart + pctPart;
                            testStatus.Foreground = Palette.Green;
                        }
                        else
                        {
                            testStatus.Text = "✕ " + (res.StatusBadge ?? L.Pick("Failed", "Bağlanamadı"));
                            testStatus.Foreground = Palette.Orange;
                        }
                    }
                    catch (Exception ex)
                    {
                        testStatus.Text = "✕ " + ex.Message;
                        testStatus.Foreground = Palette.Red;
                    }
                    finally
                    {
                        testBtn.IsEnabled = true;
                    }
                };

                StackPanel right = new StackPanel { Orientation = Orientation.Horizontal };
                right.Children.Add(testStatus);
                right.Children.Add(testBtn);
                Grid.SetColumn(right, 1);
                head.Children.Add(right);
                cs.Children.Add(head);

                bool isAgyReady = (prov.Id == "antigravity" && AntigravityUsageService.FindAgyPath() != null);
                ModernInput tokInput = null;
                ProviderConfig capturedCfg = cfg;
                if (isAgyReady)
                {
                    cs.Children.Add(new Border
                    {
                        Background = Palette.GreenBg,
                        BorderBrush = Palette.Hex("#1E4537"),
                        BorderThickness = new Thickness(1),
                        CornerRadius = new CornerRadius(6),
                        Padding = new Thickness(9, 6, 9, 6),
                        Child = new TextBlock
                        {
                            Text = L.Pick("✓ agy CLI detected — reading live quotas automatically via /usage without any token.", "✓ agy CLI algılandı — Token/çerez gerekmeden resmi /usage komutuyla otomatik okunuyor."),
                            FontSize = 11,
                            Foreground = Palette.Green,
                            TextWrapping = TextWrapping.Wrap
                        }
                    });
                }
                else
                {
                    tokInput = new ModernInput(prov.TokenHint, true);
                    tokInput.Value = cfg.Token ?? "";
                    tokInput.TextChanged += delegate(string val)
                    {
                        capturedCfg.Token = (val ?? "").Trim();
                        SettingsStore.Save(_settings);
                    };
                    cs.Children.Add(tokInput);
                }

                List<AuthLinkAction> authActions = AuthHelper.GetActionsForProvider(
                    prov.Id,
                    delegate(string clip)
                    {
                        if (!string.IsNullOrWhiteSpace(clip) && tokInput != null)
                        {
                            tokInput.Value = clip;
                            capturedCfg.Token = clip;
                            SettingsStore.Save(_settings);
                            testBtn.RaiseEvent(new RoutedEventArgs(Button.ClickEvent));
                        }
                        else
                        {
                            testStatus.Text = L.Pick("Clipboard empty", "Panoda metin yok");
                            testStatus.Foreground = Palette.TextMuted;
                        }
                    },
                    delegate
                    {
                        testBtn.RaiseEvent(new RoutedEventArgs(Button.ClickEvent));
                    });

                if (authActions.Count > 0)
                {
                    WrapPanel linksRow = new WrapPanel { Margin = new Thickness(0, 7, 0, 0) };
                    for (int k = 0; k < authActions.Count; k++)
                    {
                        AuthLinkAction act = authActions[k];
                        Button b = act.IsPrimary ? UiFactory.CreateSecondaryButton(act.Label) : UiFactory.CreateGhostButton(act.Label);
                        b.FontSize = 11;
                        b.Padding = new Thickness(8, 3, 8, 3);
                        b.Margin = new Thickness(0, 0, 6, 3);
                        b.ToolTip = act.Tooltip;
                        AuthLinkAction capAct = act;
                        b.Click += delegate(object s, RoutedEventArgs e)
                        {
                            if (capAct.Execute != null) capAct.Execute();
                        };
                        linksRow.Children.Add(b);
                    }
                    cs.Children.Add(linksRow);
                }

                if (prov.Id == "antigravity")
                {
                    UIElement syncPanel = BuildAntigravityQuickSyncInline(testStatus);
                    syncPanel.Visibility = isAgyReady ? Visibility.Collapsed : Visibility.Visible;

                    if (isAgyReady)
                    {
                        Button toggleSync = UiFactory.CreateGhostButton(L.Pick("Backup Manual Sync ▾", "Yedek Manuel Senkron ▾"));
                        toggleSync.FontSize = 10.5;
                        toggleSync.Foreground = Palette.TextMuted;
                        toggleSync.HorizontalAlignment = HorizontalAlignment.Left;
                        toggleSync.Margin = new Thickness(0, 4, 0, 0);
                        toggleSync.Click += delegate(object s, RoutedEventArgs e)
                        {
                            bool show = syncPanel.Visibility != Visibility.Visible;
                            syncPanel.Visibility = show ? Visibility.Visible : Visibility.Collapsed;
                            toggleSync.Content = show
                                ? L.Pick("Backup Manual Sync ▴", "Yedek Manuel Senkron ▴")
                                : L.Pick("Backup Manual Sync ▾", "Yedek Manuel Senkron ▾");
                        };
                        cs.Children.Add(toggleSync);
                    }
                    cs.Children.Add(syncPanel);
                }

                card.Child = cs;
                sp.Children.Add(card);
            }

            return sp;
        }

        private UIElement BuildAntigravityQuickSyncInline(TextBlock statusOut)
        {
            Border box = new Border
            {
                Background = Palette.BgInput,
                BorderBrush = Palette.Divider,
                BorderThickness = new Thickness(1),
                CornerRadius = new CornerRadius(7),
                Padding = new Thickness(10, 8, 10, 9),
                Margin = new Thickness(0, 8, 0, 0)
            };

            StackPanel sp = new StackPanel();
            sp.Children.Add(new TextBlock
            {
                Text = L.Pick("Manual Fallback Sync — enter your View Usage numbers to run a local live countdown:", "Hızlı Kota Senkronu — Antigravity View Usage değerlerini elle girersen geri sayım canlı işler:"),
                FontSize = 10.5,
                Foreground = Palette.TextMuted,
                TextWrapping = TextWrapping.Wrap,
                Margin = new Thickness(0, 0, 0, 8)
            });

            string init5hRem = _settings.AntigravityHasManualData ? ((int)Math.Round(_settings.AntigravityFiveHourRemaining)).ToString() : "45";
            string initWkRem = _settings.AntigravityHasManualData ? ((int)Math.Round(_settings.AntigravityWeeklyRemaining)).ToString() : "48";

            ModernInput b5Rem = MiniInput(init5hRem, 46);
            ModernInput b5H = MiniInput("2", 36);
            ModernInput b5M = MiniInput("17", 36);
            ModernInput bWRem = MiniInput(initWkRem, 46);
            ModernInput bWD = MiniInput("5", 36);
            ModernInput bWH = MiniInput("5", 36);

            StackPanel r1 = new StackPanel { Orientation = Orientation.Horizontal, Margin = new Thickness(0, 0, 0, 6), VerticalAlignment = VerticalAlignment.Center };
            r1.Children.Add(MiniLabel(L.Pick("5H left %:", "5H kalan %:"), 68));
            r1.Children.Add(b5Rem);
            r1.Children.Add(MiniLabel(L.Pick("resets in:", "yenilenme:"), 68, new Thickness(14, 0, 4, 0)));
            r1.Children.Add(b5H); r1.Children.Add(MiniLabel(L.Pick("h", "sa"), 20, new Thickness(4, 0, 6, 0)));
            r1.Children.Add(b5M); r1.Children.Add(MiniLabel(L.Pick("m", "dk"), 22, new Thickness(4, 0, 0, 0)));
            sp.Children.Add(r1);

            StackPanel r2 = new StackPanel { Orientation = Orientation.Horizontal, Margin = new Thickness(0, 0, 0, 8), VerticalAlignment = VerticalAlignment.Center };
            r2.Children.Add(MiniLabel(L.Pick("WK left %:", "WK kalan %:"), 68));
            r2.Children.Add(bWRem);
            r2.Children.Add(MiniLabel(L.Pick("resets in:", "yenilenme:"), 68, new Thickness(14, 0, 4, 0)));
            r2.Children.Add(bWD); r2.Children.Add(MiniLabel(L.Pick("d", "gün"), 24, new Thickness(4, 0, 6, 0)));
            r2.Children.Add(bWH); r2.Children.Add(MiniLabel(L.Pick("h", "sa"), 20, new Thickness(4, 0, 0, 0)));
            sp.Children.Add(r2);

            Grid r3 = new Grid();
            r3.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
            r3.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });

            r3.Children.Add(new TextBlock
            {
                Text = L.Pick("Automatically resets to 100% when the timer ends.", "Süre dolduğunda otomatik %100 olarak yenilenir."),
                FontSize = 10,
                Foreground = Palette.TextMuted,
                VerticalAlignment = VerticalAlignment.Center
            });

            Button syncBtn = UiFactory.CreatePrimaryButton(L.Pick("Sync", "Senkronize Et"));
            syncBtn.Padding = new Thickness(12, 4, 12, 4);
            syncBtn.FontSize = 11;
            syncBtn.Click += delegate(object s, RoutedEventArgs e)
            {
                double rem5 = 100, remW = 100;
                int h5 = 0, m5 = 0, dW = 0, hW = 0;
                double.TryParse(b5Rem.Value.Replace("%", "").Trim(), out rem5);
                int.TryParse(b5H.Value.Trim(), out h5);
                int.TryParse(b5M.Value.Trim(), out m5);
                double.TryParse(bWRem.Value.Replace("%", "").Trim(), out remW);
                int.TryParse(bWD.Value.Trim(), out dW);
                int.TryParse(bWH.Value.Trim(), out hW);

                int mins5 = Math.Max(0, h5 * 60 + m5);
                int hrsW = Math.Max(0, dW * 24 + hW);

                _antigravityService.UpdateManualRemaining(_settings, rem5, mins5 > 0 ? (int?)mins5 : null, remW, hrsW > 0 ? (int?)hrsW : null);
                statusOut.Text = L.Pick("✓ Synced", "✓ Senkronize edildi");
                statusOut.Foreground = Palette.Green;
                if (_onApplied != null) _onApplied();
            };
            Grid.SetColumn(syncBtn, 1);
            r3.Children.Add(syncBtn);
            sp.Children.Add(r3);

            box.Child = sp;
            return box;
        }

        private UIElement BuildNotificationsPage()
        {
            StackPanel sp = new StackPanel { Margin = new Thickness(18, 16, 18, 16) };
            sp.Children.Add(PageTitle(
                L.Pick("Alerts & System Tray Icon", "Bildirimler & Görev Çubuğu İkonu"),
                L.Pick("Get notified before hitting limits and customize your taskbar icon.", "Limit kritik seviyeye indiğinde bildirim al ve tray ikonunu özelleştir.")));

            ToggleSwitch lowSw = new ToggleSwitch(_settings.NotifyLowLimit);
            lowSw.Toggled += delegate(bool v) { _settings.NotifyLowLimit = v; SaveAndNotify(); };
            sp.Children.Add(SettingRow(
                L.Pick("Low Quota Alert", "Düşük Limit Bildirimi"),
                L.Pick("Show a Windows notification when any active quota drops below threshold.", "Herhangi bir aktif sağlayıcı eşiğin altına düştüğünde Windows bildirimi gönder."),
                lowSw));

            int thIdx = 1;
            if (_settings.LowLimitThresholdPercent <= 10) thIdx = 0;
            else if (_settings.LowLimitThresholdPercent <= 15) thIdx = 1;
            else if (_settings.LowLimitThresholdPercent <= 20) thIdx = 2;
            else thIdx = 3;

            SegmentedControl thSeg = new SegmentedControl(new string[] { "10%", "15%", "20%", "30%" }, thIdx);
            thSeg.SelectionChanged += delegate(int i)
            {
                int[] map = new int[] { 10, 15, 20, 30 };
                _settings.LowLimitThresholdPercent = map[i];
                SaveAndNotify();
            };
            sp.Children.Add(SettingRow(
                L.Pick("Alert Threshold (Remaining)", "Uyarı Eşiği (Kalan)"),
                L.Pick("Notify when remaining quota falls below this percentage.", "Kalan limit bu yüzdenin altına indiğinde uyarı tetiklenir."),
                thSeg));

            ToggleSwitch resetSw = new ToggleSwitch(_settings.NotifyOnReset);
            resetSw.Toggled += delegate(bool v) { _settings.NotifyOnReset = v; SaveAndNotify(); };
            sp.Children.Add(SettingRow(
                L.Pick("Quota Reset Notification", "Yenilenme Bildirimi"),
                L.Pick("Notify when a depleted quota refills back to 100%.", "Tükenen bir limit tekrar %100'e yenilendiğinde haber ver."),
                resetSw));

            sp.Children.Add(SectionDivider());

            string[] modes = new string[] { "lowest", "dual", "claude", "dot" };
            int modeIdx = 0;
            for (int i = 0; i < modes.Length; i++)
            {
                if (string.Equals(_settings.TrayIconMode, modes[i], StringComparison.OrdinalIgnoreCase))
                {
                    modeIdx = i;
                    break;
                }
            }

            string[] modeLabels = L.IsTr
                ? new string[] { "En Düşük %", "Çift Bar", "Claude %", "Minimal" }
                : new string[] { "Lowest %", "Dual Bar", "Claude %", "Minimal" };
            SegmentedControl iconSeg = new SegmentedControl(modeLabels, modeIdx);
            iconSeg.SelectionChanged += delegate(int i)
            {
                _settings.TrayIconMode = modes[i];
                SaveAndNotify();
            };
            sp.Children.Add(SettingRow(
                L.Pick("Tray Icon Style", "Görev Çubuğu İkon Stili"),
                L.Pick("Choose what indicator is rendered in the taskbar tray.", "Saat yanındaki simgede hangi göstergenin çizileceğini seç."),
                iconSeg));

            return sp;
        }

        private IUsageProvider FindProvider(string id)
        {
            for (int i = 0; i < _providers.Count; i++)
            {
                if (string.Equals(_providers[i].Id, id, StringComparison.OrdinalIgnoreCase)) return _providers[i];
            }
            return null;
        }

        private void SaveAndNotify()
        {
            SettingsStore.Save(_settings);
            if (_onApplied != null) _onApplied();
        }

        private static UIElement PageTitle(string title, string subtitle)
        {
            StackPanel sp = new StackPanel { Margin = new Thickness(0, 0, 0, 14) };
            sp.Children.Add(new TextBlock
            {
                Text = title,
                FontFamily = new FontFamily("Segoe UI Semibold"),
                FontSize = 15,
                Foreground = Palette.TextPrimary
            });
            sp.Children.Add(new TextBlock
            {
                Text = subtitle,
                FontSize = 11.5,
                Foreground = Palette.TextMuted,
                Margin = new Thickness(0, 3, 0, 0)
            });
            return sp;
        }

        private static UIElement SettingRow(string title, string desc, UIElement control)
        {
            Grid g = new Grid { Margin = new Thickness(0, 0, 0, 11) };
            g.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
            g.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });

            StackPanel left = new StackPanel { Margin = new Thickness(0, 0, 14, 0), VerticalAlignment = VerticalAlignment.Center };
            left.Children.Add(new TextBlock { Text = title, FontSize = 12.5, Foreground = Palette.TextPrimary });
            if (!string.IsNullOrEmpty(desc))
            {
                left.Children.Add(new TextBlock
                {
                    Text = desc,
                    FontSize = 10.5,
                    Foreground = Palette.TextMuted,
                    TextWrapping = TextWrapping.Wrap,
                    Margin = new Thickness(0, 1.5, 0, 0)
                });
            }
            Grid.SetColumn(left, 0);
            g.Children.Add(left);

            FrameworkElement fe = control as FrameworkElement;
            if (fe != null) fe.VerticalAlignment = VerticalAlignment.Center;
            Grid.SetColumn(control, 1);
            g.Children.Add(control);
            return g;
        }

        private static Border SectionDivider()
        {
            return new Border { Height = 1, Background = Palette.Divider, Margin = new Thickness(0, 2, 0, 11) };
        }

        private static ModernInput MiniInput(string initial, double width)
        {
            ModernInput mi = new ModernInput("", false);
            mi.Width = width;
            mi.Height = 24;
            mi.Value = initial;
            return mi;
        }

        private static UIElement MiniToggleRow(string label, Brush dotBrush, ToggleSwitch sw, Thickness margin)
        {
            Grid g = new Grid { Margin = margin };
            g.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
            g.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });

            StackPanel left = new StackPanel { Orientation = Orientation.Horizontal, VerticalAlignment = VerticalAlignment.Center };
            left.Children.Add(new System.Windows.Shapes.Ellipse
            {
                Width = 6, Height = 6, Fill = dotBrush,
                Margin = new Thickness(0, 1, 7, 0), VerticalAlignment = VerticalAlignment.Center
            });
            left.Children.Add(new TextBlock
            {
                Text = label, FontSize = 11.5, Foreground = Palette.TextSecondary, VerticalAlignment = VerticalAlignment.Center
            });
            Grid.SetColumn(left, 0);
            g.Children.Add(left);

            Grid.SetColumn(sw, 1);
            g.Children.Add(sw);
            return g;
        }

        private static TextBlock MiniLabel(string text, double width)
        {
            return MiniLabel(text, width, new Thickness(0));
        }

        private static TextBlock MiniLabel(string text, double width, Thickness margin)
        {
            return new TextBlock
            {
                Text = text,
                Width = width,
                Margin = margin,
                FontSize = 10.5,
                Foreground = Palette.TextSecondary,
                VerticalAlignment = VerticalAlignment.Center
            };
        }
    }
}
