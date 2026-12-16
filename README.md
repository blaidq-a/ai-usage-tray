<div align="center">

<img src="assets/icons/app.png" width="96" height="96" alt="AI Usage Tray Logo" />

# AI Usage Tray

**Lightweight native Windows 10/11 system tray monitor for AI usage quotas, reset countdowns, and daily token estimates.**

[![Windows](https://img.shields.io/badge/Windows-10%20%2F%2011-0078D6?style=flat-square&logo=windows&logoColor=white)](#download--run)
[![Rust](https://img.shields.io/badge/Rust-Native%20Win32-DEA584?style=flat-square&logo=rust&logoColor=black)](#download--run)
[![RAM](https://img.shields.io/badge/RAM-~5%20MB-34D399?style=flat-square)](#download--run)
[![License: MIT](https://img.shields.io/badge/License-MIT-F97316?style=flat-square)](LICENSE)

*Track **Claude**, **Antigravity**, **OpenAI Codex**, **Gemini CLI**, **GitHub Copilot**, **Cursor**, and **OpenRouter** right from your taskbar — ultra-lightweight native Rust + Win32 (~5 MB RAM, single ~980 KB executable, zero runtime dependencies).*

</div>

---

## Preview

### Taskbar Flyout — Detailed & Compact Modes
<p align="center">
  <img src="assets/screenshots/preview-flyout.png" alt="AI Usage Tray — Detailed & Compact Flyout" width="100%" />
</p>

### Settings — Providers & General Customization
<p align="center">
  <img src="assets/screenshots/preview-settings-providers.png" alt="AI Usage Tray — Providers Settings" width="49%" />
  <img src="assets/screenshots/preview-settings-general.png" alt="AI Usage Tray — General Settings" width="49%" />
</p>

---

## Features

- **Minimalist AgentMeter-Inspired UI:** Crisp ClearType Display typography, 3 dark themes (`Charcoal`, `OLED Black`, `Translucent Glass`), instant zero-flicker open, subtle shimmer refresh bar, custom dark tray right-click menu, and built-in **English / Türkçe** language switcher (English by default).
- **Pace Markers & Early Depletion Warnings:** Vertical time-pace ticks show where your quota should be linearly, and orange pace alerts warn when your current burn rate will run out before reset.
- **Local Token & API Cost Estimates:** Automatically scans local session JSONL logs (Claude Code `~/.claude/projects`, Codex `~/.codex/sessions`) and local Antigravity session history to display daily/7-day token counts, estimated API value, and an expandable **7-day mini activity bar chart**.
- **Antigravity Model Group Filtering:** Independently toggle **Gemini models** and **Claude & GPT models** right from the flyout drawer, Settings, or the tray right-click menu.
- **Pin & HUD Mode (`⌖`) + Global Hotkey (`Ctrl + Alt + U`):** Pin and drag the card anywhere on screen as an always-on-top mini HUD, or toggle it instantly from any app or game.
- **Dynamic System Tray Icon & Notifications:** 4 tray icon styles (`Lowest %`, `Dual Bar`, `Claude %`, `Minimal Dot`) plus optional low-limit threshold and quota-reset Windows notifications.
- **Rate-Limit Guard (all providers):** Honors `Retry-After`, backs off exponentially on HTTP 429, never polls a provider more than once every 2 minutes, and keeps showing the last values greyed out with a countdown instead of an error.
- **Use Reset Credits In-App:** When Claude or Codex grants you rate-limit reset credits, a **Reset** button appears in the flyout; after a confirmation it redeems the credit directly through the official endpoints.
- **Playful Logos:** Click a provider logo for mood lines, combos and celebrations; drag it anywhere on screen and it flies home by parachute or jetpack. Now and then a clicked logo takes a joyride across every connected monitor.
- **Zero Console Window Flash:** Background CLI queries (`agy`, `gh`) run via native Win32 `CreateProcessW` with `CREATE_NO_WINDOW` + `SW_HIDE` redirected pipes.

---

## Supported Providers

| Provider | How It Connects | Metrics Shown |
|---|---|---|
| **Claude** | Auto-reads `~/.claude/.credentials.json` (or manual OAuth token) | `5H`, `WK`, Sonnet/Opus/Extra limits, real plan badge, local JSONL token & cost stats |
| **Antigravity** | Auto-runs official `agy usage --json` CLI (zero token required) + manual fallback | `5H` & `WK` for Gemini models and Claude/GPT models (toggleable), local session chart |
| **OpenAI Codex** | Auto-reads `~/.codex/auth.json` (or manual token) | `5H`, `WK`, real plan badge, credit balance, local JSONL stats |
| **GitHub Copilot** | Auto via `gh auth token` (or GitHub PAT) | Monthly Premium Requests, Chat, Completions, real plan badge |
| **Gemini CLI** | `~/.gemini/oauth_creds.json` (for Workspace/enterprise accounts) | Pro & Flash model quotas |
| **Cursor** | `WorkosCursorSessionToken` session cookie | Monthly Fast/Premium request quota |
| **OpenRouter** | OpenRouter API key | Credit limit, remaining balance, daily & weekly spend |

---

## Download & Run

Download the ready-to-run single-file executable from the [**Latest Release**](https://github.com/blaidq-a/ai-usage-tray/releases/latest) (`AIUsageTray.exe`, ~980 KB — no installation or runtime required), or build from source with Rust (`cargo`):

```powershell
git clone https://github.com/blaidq-a/ai-usage-tray.git
cd ai-usage-tray
.\build.ps1
```

Then double-click the generated `AIUsageTray.exe`.

### Installer (optional)

`AIUsageTray-Setup-<version>.exe` installs per-user (no admin rights) to `%LOCALAPPDATA%\Programs\AIUsageTray`, adds a Start menu entry and an optional "Start with Windows" entry, and registers an uninstaller. To build it yourself (requires [Inno Setup 6](https://jrsoftware.org/isinfo.php)):

```powershell
.\build-installer.ps1 -Build   # output: dist\AIUsageTray-Setup-<version>.exe
```

> **Tip:** Drag the tray icon out of the Windows `^` overflow menu onto your taskbar to keep your live remaining percentage always visible.

---

## Privacy & Security

- **100% Local & Direct:** All quota requests go directly from your PC to the respective provider endpoints over HTTPS (TLS 1.2). No intermediary server, no analytics, no telemetry.
- **Optional Price List Updates:** When **Auto-update model prices** is enabled (on by default), the app downloads the public [LiteLLM model price list](https://raw.githubusercontent.com/BerriAI/litellm/main/model_prices_and_context_window.json) from `raw.githubusercontent.com` once a day to keep local token cost estimates up to date. The request goes over HTTPS (TLS version per Windows defaults), does not follow redirects, sends no user data, and prices outside a sane range are ignored. The option can be turned off anytime in **Settings → General**.
- **Encrypted Storage:** Any manually entered tokens or API keys are stored locally in `%LOCALAPPDATA%\AIUsageTray\settings.json` encrypted with **Windows DPAPI (`DataProtectionScope.CurrentUser`)**.
- **Clean Native Architecture:** Written in pure Rust + Win32/GDI+/WinHTTP (~5 MB private RAM, no Electron, no WebView2, no .NET CLR) under [`src/`](src/).

---

## License

MIT — see [LICENSE](LICENSE).
