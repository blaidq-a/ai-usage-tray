using System;
using System.Collections.Generic;
using System.Diagnostics;
using System.IO;
using System.Windows;

namespace AIUsageTray
{
    public class AuthLinkAction
    {
        public string Label { get; set; }
        public string Tooltip { get; set; }
        public bool IsPrimary { get; set; }
        public Action Execute { get; set; }
    }

    public static class AuthHelper
    {
        public static void OpenUrl(string url)
        {
            try
            {
                if (string.IsNullOrWhiteSpace(url) || !url.StartsWith("https://", StringComparison.OrdinalIgnoreCase))
                {
                    return;
                }
                Process.Start(new ProcessStartInfo(url) { UseShellExecute = true });
            }
            catch { }
        }

        public static void RunInteractiveTerminalCommand(string title, string command)
        {
            try
            {
                string psArgs = string.Format("-NoExit -Command \"$host.UI.RawUI.WindowTitle='{0}'; Write-Host 'Giris tamamlandiginda AI Usage uygulamasi oturumu otomatik algilayacaktir.' -ForegroundColor Cyan; {1}\"",
                    title.Replace("'", ""),
                    command);
                Process.Start(new ProcessStartInfo("powershell.exe", psArgs) { UseShellExecute = true });
            }
            catch { }
        }

        public static string ReadClipboardTrimmed()
        {
            try
            {
                if (Clipboard.ContainsText())
                {
                    return (Clipboard.GetText() ?? "").Trim();
                }
            }
            catch { }
            return "";
        }

        public static List<AuthLinkAction> GetActionsForProvider(string providerId, Action<string> onClipboardPaste, Action onRescan)
        {
            List<AuthLinkAction> list = new List<AuthLinkAction>();
            switch ((providerId ?? "").ToLowerInvariant())
            {
                case "claude":
                    list.Add(new AuthLinkAction
                    {
                        Label = L.Pick("⚡ Sign in via Claude CLI (Auto)", "⚡ Claude Giriş (Oto)"),
                        Tooltip = L.Pick("Opens 'claude' in terminal; ~/.claude/.credentials.json is detected automatically", "Terminalde 'claude' açar; giriş yapınca ~/.claude/.credentials.json otomatik algılanır"),
                        IsPrimary = true,
                        Execute = delegate { RunInteractiveTerminalCommand("Claude Login", "claude"); }
                    });
                    list.Add(new AuthLinkAction
                    {
                        Label = "↗ claude.ai/settings/usage",
                        Tooltip = L.Pick("Open Claude usage page in browser", "Claude kullanım sayfasını tarayıcıda aç"),
                        Execute = delegate { OpenUrl("https://claude.ai/settings/usage"); }
                    });
                    break;

                case "antigravity":
                    list.Add(new AuthLinkAction
                    {
                        Label = L.Pick("↻ Fetch Quota Now (agy /usage)", "↻ Kotayı Şimdi Oku (agy /usage)"),
                        Tooltip = L.Pick("Runs the official agy /usage command to refresh quotas", "Resmi agy CLI'ın /usage komutunu çalıştırıp kotayı yeniler"),
                        IsPrimary = true,
                        Execute = delegate { if (onRescan != null) onRescan(); }
                    });
                    list.Add(new AuthLinkAction
                    {
                        Label = L.Pick("⚡ Open agy Login", "⚡ agy Giriş Aç"),
                        Tooltip = L.Pick("Launches agy in terminal; sign in once with Google, then it works automatically", "Terminalde agy'yi açar; Google ile bir kez giriş yap, sonrası otomatik"),
                        Execute = delegate { RunInteractiveTerminalCommand("Antigravity CLI", "agy"); }
                    });
                    list.Add(new AuthLinkAction
                    {
                        Label = "↗ antigravity.google",
                        Tooltip = L.Pick("Antigravity CLI download & install page", "Antigravity CLI indirme / kurulum sayfası"),
                        Execute = delegate { OpenUrl("https://antigravity.google/download"); }
                    });
                    break;

                case "codex":
                    list.Add(new AuthLinkAction
                    {
                        Label = L.Pick("⚡ Codex Login (Auto)", "⚡ Codex Giriş (Oto)"),
                        Tooltip = L.Pick("Sign in via Codex CLI; ~/.codex/auth.json is detected automatically", "Codex CLI ile tarayıcıdan giriş yapar; ~/.codex/auth.json oluşunca otomatik algılanır"),
                        IsPrimary = true,
                        Execute = delegate
                        {
                            string cmd = "if (Get-Command codex -ErrorAction SilentlyContinue) { codex login } else { npx -y @openai/codex login }";
                            RunInteractiveTerminalCommand("OpenAI Codex Login", cmd);
                        }
                    });
                    list.Add(new AuthLinkAction
                    {
                        Label = "↗ chatgpt.com/codex",
                        Tooltip = L.Pick("Open ChatGPT Codex usage page", "ChatGPT Codex kullanım sayfasını aç"),
                        Execute = delegate { OpenUrl("https://chatgpt.com/codex/settings/usage"); }
                    });
                    break;

                case "gemini":
                    list.Add(new AuthLinkAction
                    {
                        Label = L.Pick("↗ Switch to Antigravity", "↗ Antigravity'ye Geç"),
                        Tooltip = L.Pick("Google migrated individual Gemini quotas to Antigravity.", "Google, bireysel hesaplarda Gemini CLI girişini kapattı. Gemini kotaların artık Antigravity kartında görünür."),
                        IsPrimary = true,
                        Execute = delegate { OpenUrl("https://antigravity.google"); }
                    });
                    break;

                case "copilot":
                    list.Add(new AuthLinkAction
                    {
                        Label = L.Pick("⚡ GitHub CLI Login (Auto)", "⚡ GitHub CLI Giriş (Oto)"),
                        Tooltip = L.Pick("Runs gh auth login in browser; token is fetched automatically", "gh auth login ile tarayıcıdan giriş yapar; uygulama token'ı otomatik alır"),
                        IsPrimary = true,
                        Execute = delegate { RunInteractiveTerminalCommand("GitHub Copilot Login", "gh auth login"); }
                    });
                    list.Add(new AuthLinkAction
                    {
                        Label = L.Pick("↗ Copilot Settings", "↗ Copilot Ayarları"),
                        Tooltip = L.Pick("Open GitHub Copilot subscription & usage page", "GitHub Copilot kullanım ve abonelik sayfasını aç"),
                        Execute = delegate { OpenUrl("https://github.com/settings/copilot"); }
                    });
                    list.Add(new AuthLinkAction
                    {
                        Label = L.Pick("↗ Create Token", "↗ Token Oluştur"),
                        Tooltip = L.Pick("Open GitHub Personal Access Tokens page", "GitHub kişisel erişim anahtarı sayfasını aç"),
                        Execute = delegate { OpenUrl("https://github.com/settings/tokens"); }
                    });
                    break;

                case "cursor":
                    list.Add(new AuthLinkAction
                    {
                        Label = L.Pick("↗ cursor.com Usage", "↗ cursor.com Kullanım"),
                        Tooltip = L.Pick("Open Cursor dashboard (DevTools > Application > Cookies > WorkosCursorSessionToken)", "Cursor dashboard'unu aç (DevTools > Application > Cookies > WorkosCursorSessionToken)"),
                        IsPrimary = true,
                        Execute = delegate { OpenUrl("https://cursor.com/dashboard?tab=usage"); }
                    });
                    list.Add(new AuthLinkAction
                    {
                        Label = L.Pick("📋 Paste from Clipboard", "📋 Panodan Yapıştır"),
                        Tooltip = L.Pick("Paste the copied cookie value and test immediately", "Kopyaladığın çerez değerini direkt yapıştır ve test et"),
                        Execute = delegate { if (onClipboardPaste != null) onClipboardPaste(ReadClipboardTrimmed()); }
                    });
                    break;

                case "openrouter":
                    list.Add(new AuthLinkAction
                    {
                        Label = L.Pick("↗ Get API Key", "↗ API Anahtarı Al"),
                        Tooltip = L.Pick("Open OpenRouter API Keys page in browser", "OpenRouter API Keys sayfasını tarayıcıda aç"),
                        IsPrimary = true,
                        Execute = delegate { OpenUrl("https://openrouter.ai/settings/keys"); }
                    });
                    list.Add(new AuthLinkAction
                    {
                        Label = L.Pick("📋 Paste from Clipboard", "📋 Panodan Yapıştır"),
                        Tooltip = L.Pick("Paste your copied API key and test immediately", "Kopyaladığın API anahtarını direkt yapıştır ve test et"),
                        Execute = delegate { if (onClipboardPaste != null) onClipboardPaste(ReadClipboardTrimmed()); }
                    });
                    break;
            }
            return list;
        }
    }

    public class CredentialWatcher : IDisposable
    {
        private readonly List<FileSystemWatcher> _watchers = new List<FileSystemWatcher>();
        private readonly Action _onChange;
        private DateTime _lastTriggerUtc = DateTime.MinValue;

        public CredentialWatcher(Action onChange)
        {
            _onChange = onChange;
            string home = Environment.GetFolderPath(Environment.SpecialFolder.UserProfile);
            string appData = Environment.GetFolderPath(Environment.SpecialFolder.ApplicationData);

            TryWatch(Path.Combine(home, ".claude"));
            TryWatch(Path.Combine(home, ".gemini"));
            TryWatch(Path.Combine(home, ".codex"));
            TryWatch(Path.Combine(appData, "GitHub CLI"));
        }

        private void TryWatch(string dir)
        {
            try
            {
                if (!Directory.Exists(dir)) return;
                FileSystemWatcher w = new FileSystemWatcher(dir);
                w.NotifyFilter = NotifyFilters.LastWrite | NotifyFilters.FileName | NotifyFilters.CreationTime;
                w.IncludeSubdirectories = false;
                w.Changed += OnFsEvent;
                w.Created += OnFsEvent;
                w.Renamed += OnFsEvent;
                w.EnableRaisingEvents = true;
                _watchers.Add(w);
            }
            catch { }
        }

        private void OnFsEvent(object sender, FileSystemEventArgs e)
        {
            string name = (e.Name ?? "").ToLowerInvariant();
            if (!name.Contains("cred") && !name.Contains("auth") && !name.Contains("oauth") && !name.Contains("hosts"))
            {
                return;
            }

            if ((DateTime.UtcNow - _lastTriggerUtc).TotalSeconds < 2.0) return;
            _lastTriggerUtc = DateTime.UtcNow;

            if (_onChange != null) _onChange();
        }

        public void Dispose()
        {
            for (int i = 0; i < _watchers.Count; i++)
            {
                try
                {
                    _watchers[i].EnableRaisingEvents = false;
                    _watchers[i].Dispose();
                }
                catch { }
            }
            _watchers.Clear();
        }
    }
}
