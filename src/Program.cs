using System;
using System.Collections.Generic;
using System.Drawing;
using System.Runtime.InteropServices;
using System.Threading;
using System.Threading.Tasks;
using System.Windows;
using System.Windows.Forms;
using System.Windows.Threading;

namespace AIUsageTray
{
    public class DarkMenuColorTable : ProfessionalColorTable
    {
        public override Color MenuBorder { get { return Color.FromArgb(50, 50, 56); } }
        public override Color MenuItemBorder { get { return Color.Transparent; } }
        public override Color MenuItemSelected { get { return Color.FromArgb(46, 46, 52); } }
        public override Color ToolStripDropDownBackground { get { return Color.FromArgb(25, 25, 28); } }
        public override Color ImageMarginGradientBegin { get { return Color.FromArgb(25, 25, 28); } }
        public override Color ImageMarginGradientMiddle { get { return Color.FromArgb(25, 25, 28); } }
        public override Color ImageMarginGradientEnd { get { return Color.FromArgb(25, 25, 28); } }
        public override Color SeparatorDark { get { return Color.FromArgb(44, 44, 50); } }
        public override Color SeparatorLight { get { return Color.FromArgb(44, 44, 50); } }
        public override Color CheckBackground { get { return Color.FromArgb(46, 46, 52); } }
        public override Color CheckSelectedBackground { get { return Color.FromArgb(60, 60, 68); } }
    }

    public class DarkTrayMenuRenderer : ToolStripProfessionalRenderer
    {
        public DarkTrayMenuRenderer() : base(new DarkMenuColorTable())
        {
            RoundedEdges = false;
        }

        protected override void OnRenderItemText(ToolStripItemTextRenderEventArgs e)
        {
            e.TextColor = e.Item.Enabled ? Color.FromArgb(240, 240, 244) : Color.FromArgb(120, 120, 130);
            base.OnRenderItemText(e);
        }

        protected override void OnRenderItemCheck(ToolStripItemImageRenderEventArgs e)
        {
            Graphics g = e.Graphics;
            g.SmoothingMode = System.Drawing.Drawing2D.SmoothingMode.AntiAlias;
            Rectangle r = new Rectangle(e.ImageRectangle.X + 4, e.ImageRectangle.Y + 4, 8, 8);
            using (SolidBrush b = new SolidBrush(Color.FromArgb(52, 211, 153)))
            {
                g.FillEllipse(b, r);
            }
        }
    }

    public static class MemoryTrimmer
    {
        [DllImport("psapi.dll", SetLastError = true)]
        private static extern bool EmptyWorkingSet(IntPtr hProcess);

        [DllImport("kernel32.dll", SetLastError = true)]
        private static extern bool SetProcessWorkingSetSize(IntPtr hProcess, IntPtr dwMinimumWorkingSetSize, IntPtr dwMaximumWorkingSetSize);

        private static DateTime _lastTrimUtc = DateTime.MinValue;

        public static void ScheduleTrim()
        {
            if ((DateTime.UtcNow - _lastTrimUtc).TotalSeconds < 4.0) return;
            _lastTrimUtc = DateTime.UtcNow;
            Task.Run(delegate
            {
                try
                {
                    Thread.Sleep(400);
                    TrimNow();
                }
                catch { }
            });
        }

        public static void TrimNow()
        {
            try
            {
                System.Runtime.GCSettings.LargeObjectHeapCompactionMode = System.Runtime.GCLargeObjectHeapCompactionMode.CompactOnce;
                GC.Collect(GC.MaxGeneration, GCCollectionMode.Forced, true, true);
                GC.WaitForPendingFinalizers();
                GC.Collect(GC.MaxGeneration, GCCollectionMode.Forced, true, true);
                IntPtr h = System.Diagnostics.Process.GetCurrentProcess().Handle;
                if (!EmptyWorkingSet(h))
                {
                    SetProcessWorkingSetSize(h, new IntPtr(-1), new IntPtr(-1));
                }
            }
            catch { }
        }
    }

    public class GlobalHotkeyWindow : NativeWindow, IDisposable
    {
        private const int WM_HOTKEY = 0x0312;
        private const uint MOD_ALT = 0x0001;
        private const uint MOD_CONTROL = 0x0002;
        private const uint VK_U = 0x55;
        private const int HOTKEY_ID = 9001;

        [DllImport("user32.dll")]
        private static extern bool RegisterHotKey(IntPtr hWnd, int id, uint fsModifiers, uint vk);

        [DllImport("user32.dll")]
        private static extern bool UnregisterHotKey(IntPtr hWnd, int id);

        private readonly Action _onPressed;
        private bool _registered = false;

        public GlobalHotkeyWindow(Action onPressed)
        {
            _onPressed = onPressed;
            // HWND_MESSAGE (-3): 100% invisible message-only window, zero visual footprint
            CreateParams cp = new CreateParams();
            cp.Parent = new IntPtr(-3);
            CreateHandle(cp);
        }

        public void SetEnabled(bool enabled)
        {
            if (enabled && !_registered)
            {
                try { _registered = RegisterHotKey(Handle, HOTKEY_ID, MOD_CONTROL | MOD_ALT, VK_U); }
                catch { _registered = false; }
            }
            else if (!enabled && _registered)
            {
                try { UnregisterHotKey(Handle, HOTKEY_ID); }
                catch { }
                _registered = false;
            }
        }

        protected override void WndProc(ref Message m)
        {
            if (m.Msg == WM_HOTKEY && m.WParam.ToInt32() == HOTKEY_ID)
            {
                if (_onPressed != null) _onPressed();
            }
            base.WndProc(ref m);
        }

        public void Dispose()
        {
            SetEnabled(false);
            try { DestroyHandle(); } catch { }
        }
    }

    public class TrayAppController
    {
        private readonly AppSettings _settings;
        private readonly List<IUsageProvider> _allProviders;
        private readonly AntigravityUsageService _antigravityService;
        private readonly NotifyIcon _notifyIcon;
        private readonly FlyoutWindow _flyout;
        private readonly DispatcherTimer _refreshTimer;
        private readonly DispatcherTimer _countdownTimer;
        private readonly ToolStripMenuItem _openMenuItem;
        private readonly ToolStripMenuItem _refreshMenuItem;
        private readonly ToolStripMenuItem _settingsMenuItem;
        private readonly ToolStripMenuItem _startupMenuItem;
        private readonly ToolStripMenuItem _agClaudeGptMenuItem;
        private readonly ToolStripMenuItem _exitMenuItem;
        private readonly CredentialWatcher _credWatcher;
        private readonly GlobalHotkeyWindow _hotkeyWindow;

        private SettingsWindow _settingsWindow;
        private List<ProviderUsage> _latestUsages = new List<ProviderUsage>();
        private readonly Dictionary<string, bool> _notifiedLowState = new Dictionary<string, bool>();
        private readonly Dictionary<string, double> _lastBucketRemaining = new Dictionary<string, double>();
        private string _lastTrayVisualKey = "";
        private bool _isFetching = false;

        public TrayAppController()
        {
            _settings = SettingsStore.Load();
            _antigravityService = new AntigravityUsageService();

            _allProviders = new List<IUsageProvider>
            {
                new ClaudeUsageService(),
                _antigravityService,
                new CodexUsageService(),
                new GeminiCliUsageService(),
                new CopilotUsageService(),
                new CursorUsageService(),
                new OpenRouterUsageService()
            };

            _flyout = new FlyoutWindow(
                _settings,
                delegate { TriggerRefresh(); },
                delegate(string tab) { OpenSettingsWindow(tab); },
                delegate { OnQuickPreferenceChanged(); },
                delegate { ExitApplication(); });

            // Modern Dark Tray Context Menu
            ContextMenuStrip menu = new ContextMenuStrip();
            menu.Renderer = new DarkTrayMenuRenderer();
            menu.Font = new Font("Segoe UI", 9.5f);
            menu.ShowImageMargin = true;

            _openMenuItem = new ToolStripMenuItem("");
            _openMenuItem.Click += delegate(object s, EventArgs e) { ToggleFlyout(); };
            menu.Items.Add(_openMenuItem);

            _refreshMenuItem = new ToolStripMenuItem("");
            _refreshMenuItem.Click += delegate(object s, EventArgs e) { TriggerRefresh(); };
            menu.Items.Add(_refreshMenuItem);

            _settingsMenuItem = new ToolStripMenuItem("");
            _settingsMenuItem.Click += delegate(object s, EventArgs e) { OpenSettingsWindow("general"); };
            menu.Items.Add(_settingsMenuItem);

            menu.Items.Add(new ToolStripSeparator());

            _agClaudeGptMenuItem = new ToolStripMenuItem("");
            _agClaudeGptMenuItem.CheckOnClick = true;
            _agClaudeGptMenuItem.Checked = _settings.AntigravityShowClaudeGpt;
            _agClaudeGptMenuItem.Click += delegate(object s, EventArgs e)
            {
                _settings.AntigravityShowClaudeGpt = _agClaudeGptMenuItem.Checked;
                SettingsStore.Save(_settings);
                OnQuickPreferenceChanged();
            };
            menu.Items.Add(_agClaudeGptMenuItem);

            _startupMenuItem = new ToolStripMenuItem("");
            _startupMenuItem.CheckOnClick = true;
            _startupMenuItem.Checked = _settings.StartWithWindows;
            _startupMenuItem.Click += delegate(object s, EventArgs e)
            {
                _settings.StartWithWindows = _startupMenuItem.Checked;
                SettingsStore.Save(_settings);
            };
            menu.Items.Add(_startupMenuItem);

            menu.Items.Add(new ToolStripSeparator());

            _exitMenuItem = new ToolStripMenuItem("");
            _exitMenuItem.Click += delegate(object s, EventArgs e) { ExitApplication(); };
            menu.Items.Add(_exitMenuItem);

            ApplyMenuLanguage();

            _notifyIcon = new NotifyIcon();
            _notifyIcon.Visible = true;
            _notifyIcon.Text = L.Pick("AI Usage — Loading...", "AI Usage — Yükleniyor...");
            _notifyIcon.ContextMenuStrip = menu;
            _notifyIcon.Icon = TrayIconHelper.CreateStatusIcon(null, _settings);
            _notifyIcon.MouseClick += delegate(object sender, MouseEventArgs e)
            {
                if (e.Button == MouseButtons.Left)
                {
                    ToggleFlyout();
                }
            };

            // Global Hotkey (Ctrl + Alt + U)
            _hotkeyWindow = new GlobalHotkeyWindow(delegate
            {
                System.Windows.Application.Current.Dispatcher.BeginInvoke(new Action(ToggleFlyout));
            });
            _hotkeyWindow.SetEnabled(_settings.EnableGlobalHotkey);

            // Auto-detect new credential files written by CLI/browser logins
            _credWatcher = new CredentialWatcher(delegate
            {
                System.Windows.Application.Current.Dispatcher.BeginInvoke(new Action(delegate
                {
                    TriggerRefresh();
                }));
            });

            _refreshTimer = new DispatcherTimer();
            _refreshTimer.Interval = TimeSpan.FromMinutes(Math.Max(1, _settings.RefreshIntervalMinutes));
            _refreshTimer.Tick += delegate(object s, EventArgs e) { TriggerRefresh(); };
            _refreshTimer.Start();

            // Countdown refresh every 30s
            _countdownTimer = new DispatcherTimer();
            _countdownTimer.Interval = TimeSpan.FromSeconds(30);
            _countdownTimer.Tick += delegate(object s, EventArgs e)
            {
                RefreshLocalCountdowns();
            };
            _countdownTimer.Start();

            TriggerRefresh();
        }

        private void ApplyMenuLanguage()
        {
            _openMenuItem.Text = L.Pick("Show Panel (Ctrl+Alt+U)", "Paneli Göster (Ctrl+Alt+U)");
            _refreshMenuItem.Text = L.Pick("Refresh Now", "Şimdi Yenile");
            _settingsMenuItem.Text = L.Pick("Settings...", "Ayarlar...");
            _agClaudeGptMenuItem.Text = "Antigravity: Claude & GPT";
            _startupMenuItem.Text = L.Pick("Start with Windows", "Windows ile Başlat");
            _exitMenuItem.Text = L.Pick("Exit", "Çıkış");
        }

        private void OnQuickPreferenceChanged()
        {
            L.CurrentLanguage = _settings.Language;
            ApplyMenuLanguage();
            _agClaudeGptMenuItem.Checked = _settings.AntigravityShowClaudeGpt;
            _startupMenuItem.Checked = _settings.StartWithWindows;
            RefreshLocalCountdowns();
        }

        private void OpenSettingsWindow(string initialTab)
        {
            if (_settingsWindow != null && _settingsWindow.IsLoaded)
            {
                _settingsWindow.SwitchTab(initialTab ?? "general");
                _settingsWindow.Activate();
                return;
            }

            _settingsWindow = new SettingsWindow(
                _settings,
                _allProviders,
                _antigravityService,
                delegate
                {
                    L.CurrentLanguage = _settings.Language;
                    ApplyMenuLanguage();
                    _refreshTimer.Interval = TimeSpan.FromMinutes(Math.Max(1, _settings.RefreshIntervalMinutes));
                    _startupMenuItem.Checked = _settings.StartWithWindows;
                    _agClaudeGptMenuItem.Checked = _settings.AntigravityShowClaudeGpt;
                    _hotkeyWindow.SetEnabled(_settings.EnableGlobalHotkey);
                    _flyout.ApplyTheme();
                    RefreshLocalCountdowns();
                    TriggerRefresh();
                });

            _settingsWindow.Closed += delegate(object s, EventArgs e)
            {
                _settingsWindow = null;
                MemoryTrimmer.ScheduleTrim();
            };
            _settingsWindow.Show();
            _settingsWindow.SwitchTab(initialTab ?? "general");
            _settingsWindow.Activate();
        }

        private void ToggleFlyout()
        {
            if (_flyout.IsVisible)
            {
                _flyout.HideAndTrim();
            }
            else
            {
                SyncLocalAntigravityInMemory();
                // Pass latest usages once and let ShowNearTray() render a single time for zero stutter
                _flyout.SetDataWithoutRender(_latestUsages);
                _flyout.ShowNearTray();
            }
        }

        private void SyncLocalAntigravityInMemory()
        {
            for (int i = 0; i < _latestUsages.Count; i++)
            {
                if (string.Equals(_latestUsages[i].ProviderId, "antigravity", StringComparison.OrdinalIgnoreCase))
                {
                    ProviderUsage localAg = _antigravityService.GetLocalUsage(_settings);
                    localAg.LocalStats = _latestUsages[i].LocalStats;
                    _latestUsages[i] = localAg;
                }
            }
        }

        private void RefreshLocalCountdowns()
        {
            SyncLocalAntigravityInMemory();
            if (_flyout.IsVisible)
            {
                _flyout.UpdateData(_latestUsages);
            }
            else
            {
                _flyout.SetDataWithoutRender(_latestUsages);
            }
            UpdateTrayVisuals();
        }

        private async void TriggerRefresh()
        {
            if (_isFetching) return;
            _isFetching = true;
            _flyout.SetRefreshing(true);

            try
            {
                _settings.EnsureDefaultProviders();
                List<IUsageProvider> enabledProviders = new List<IUsageProvider>();

                for (int i = 0; i < _settings.Providers.Count; i++)
                {
                    ProviderConfig cfg = _settings.Providers[i];
                    if (!cfg.Enabled) continue;
                    IUsageProvider prov = FindProvider(cfg.Id);
                    if (prov != null) enabledProviders.Add(prov);
                }

                List<Task<ProviderUsage>> tasks = new List<Task<ProviderUsage>>();
                for (int i = 0; i < enabledProviders.Count; i++)
                {
                    tasks.Add(SafeFetchAsync(enabledProviders[i]));
                }

                ProviderUsage[] results = await Task.WhenAll(tasks);
                _latestUsages = new List<ProviderUsage>(results);

                CheckNotifications(_latestUsages);
                _flyout.SetRefreshing(false);
                if (_flyout.IsVisible)
                {
                    _flyout.UpdateData(_latestUsages);
                }
                else
                {
                    _flyout.SetDataWithoutRender(_latestUsages);
                }
                UpdateTrayVisuals();
                if (!_flyout.IsVisible && _settingsWindow == null)
                {
                    MemoryTrimmer.ScheduleTrim();
                }
            }
            catch
            {
                _flyout.SetRefreshing(false);
            }
            finally
            {
                _isFetching = false;
            }
        }

        private async Task<ProviderUsage> SafeFetchAsync(IUsageProvider provider)
        {
            try
            {
                return await provider.FetchUsageAsync(_settings);
            }
            catch (Exception ex)
            {
                return new ProviderUsage
                {
                    ProviderId = provider.Id,
                    ProviderName = provider.DisplayName,
                    IsConnected = false,
                    StatusBadge = "Hata",
                    ErrorMessage = ex.Message
                };
            }
        }

        private void CheckNotifications(List<ProviderUsage> usages)
        {
            if (usages == null) return;

            for (int i = 0; i < usages.Count; i++)
            {
                ProviderUsage u = usages[i];
                if (u == null || !u.IsConnected || u.Buckets == null) continue;

                for (int j = 0; j < u.Buckets.Count; j++)
                {
                    UsageBucket b = u.Buckets[j];
                    if (b == null || !b.IsAvailable) continue;

                    string groupTag = !string.IsNullOrEmpty(b.GroupLabel) ? (" · " + b.GroupLabel) : "";
                    string key = u.ProviderId + ":" + (b.GroupLabel ?? "") + ":" + b.ShortLabel;
                    double rem = b.RemainingPercent;

                    if (_settings.NotifyLowLimit)
                    {
                        bool alreadyNotified;
                        _notifiedLowState.TryGetValue(key, out alreadyNotified);
                        if (rem <= _settings.LowLimitThresholdPercent && !alreadyNotified)
                        {
                            _notifiedLowState[key] = true;
                            ShowBalloon(
                                string.Format(L.Pick("{0}{1} ({2}) limit is low", "{0}{1} ({2}) limiti azaldı"), u.ProviderName, groupTag, b.ShortLabel),
                                string.Format(L.Pick("Remaining: {0}%. {1}", "Kalan limit: %{0}. {1}"), (int)Math.Round(rem), b.FormatResetCountdown(true)),
                                ToolTipIcon.Warning);
                        }
                        else if (rem > _settings.LowLimitThresholdPercent + 5)
                        {
                            _notifiedLowState[key] = false;
                        }
                    }

                    if (_settings.NotifyOnReset)
                    {
                        double prev;
                        if (_lastBucketRemaining.TryGetValue(key, out prev) && prev <= 15.0 && rem >= 95.0)
                        {
                            ShowBalloon(
                                string.Format(L.Pick("{0}{1} ({2}) has reset!", "{0}{1} ({2}) yenilendi!"), u.ProviderName, groupTag, b.ShortLabel),
                                string.Format(L.Pick("Your quota is full again ({0}% left).", "Limitin tekrar doldu (%{0} kaldı)."), (int)Math.Round(rem)),
                                ToolTipIcon.Info);
                        }
                    }

                    _lastBucketRemaining[key] = rem;
                }
            }
        }

        private void ShowBalloon(string title, string text, ToolTipIcon icon)
        {
            try
            {
                _notifyIcon.BalloonTipTitle = title;
                _notifyIcon.BalloonTipText = text;
                _notifyIcon.BalloonTipIcon = icon;
                _notifyIcon.ShowBalloonTip(4000);
            }
            catch { }
        }

        private IUsageProvider FindProvider(string id)
        {
            for (int i = 0; i < _allProviders.Count; i++)
            {
                if (string.Equals(_allProviders[i].Id, id, StringComparison.OrdinalIgnoreCase)) return _allProviders[i];
            }
            return null;
        }

        private void UpdateTrayVisuals()
        {
            try
            {
                string tip = TrayIconHelper.BuildTooltipText(_latestUsages);
                string key = (_settings.TrayIconMode ?? "lowest") + "|" + tip;
                if (key == _lastTrayVisualKey) return;
                _lastTrayVisualKey = key;

                Icon oldIcon = _notifyIcon.Icon;
                _notifyIcon.Icon = TrayIconHelper.CreateStatusIcon(_latestUsages, _settings);
                if (oldIcon != null) oldIcon.Dispose();
                _notifyIcon.Text = tip;
            }
            catch { }
        }

        public void ExitApplication()
        {
            _refreshTimer.Stop();
            _countdownTimer.Stop();
            if (_credWatcher != null) _credWatcher.Dispose();
            if (_hotkeyWindow != null) _hotkeyWindow.Dispose();
            if (_settingsWindow != null) { try { _settingsWindow.Close(); } catch { } }
            _notifyIcon.Visible = false;
            _notifyIcon.Dispose();
            System.Windows.Application.Current.Shutdown();
        }
    }

    public static class Program
    {
        private static Mutex _singleInstanceMutex;

        [STAThread]
        public static void Main(string[] args)
        {
            bool createdNew;
            _singleInstanceMutex = new Mutex(true, "AIUsageTray_SingleInstance_Mutex", out createdNew);
            if (!createdNew)
            {
                return;
            }

            System.Windows.Application app = new System.Windows.Application();
            app.ShutdownMode = ShutdownMode.OnExplicitShutdown;

            TrayAppController controller = new TrayAppController();
            app.Run();
        }
    }
}
