# XtraPlus Desktop

A fast, lightweight, feature-rich native Windows desktop client for Twitch, built with **Electron (Chromium)** and a native **Rust** backend — inspired by [XtraPlus](https://github.com/razeNFR/XtraPlus) for Android.

[![Platform](https://img.shields.io/badge/platform-Windows%20x64-0078D6?logo=windows)](https://github.com/razeNFR/XtraPlus-Desktop/releases)
[![Release](https://img.shields.io/github/v/release/razeNFR/XtraPlus-Desktop?label=latest%20release&color=9146ff)](https://github.com/razeNFR/XtraPlus-Desktop/releases/latest)
[![Android & TV](https://img.shields.io/badge/Android%20%26%20TV-XtraPlus-3DDC84?logo=android&logoColor=white)](https://github.com/razeNFR/XtraPlus)
[![License: AGPL-3.0](https://img.shields.io/badge/license-AGPL--3.0-blue.svg)](LICENSE)

### XtraPlus Ecosystem

| Platform | Repository | Description |
|---|---|---|
| 💻 **Windows (PC)** | [**XtraPlus Desktop**](https://github.com/razeNFR/XtraPlus-Desktop) *(current)* | Native Windows client (adblock, 1440p/4K, multi-stream, popout windows, full chat) |
| 📱📺 **Android Mobile & TV** | [**XtraPlus**](https://github.com/razeNFR/XtraPlus) | Native Android phone, tablet & Android TV client |

---

## Screenshots

### Home & Discovery
![Home Dashboard](docs/screenshots/home.png)

### Live Player, HUD & Full Twitch Chat
![Live Player and Chat](docs/screenshots/player-chat.png)

### BetterTTV-Style Emote Picker (Twitch, 7TV, BTTV, FFZ & Emoji)
![Emote Picker](docs/screenshots/emote-picker.png)

### Audio-Only Mode (0% GPU Video Decode)
![Audio-Only Mode](docs/screenshots/audio-only.png)

### Integrated Multi-Stream & Chat Switcher
![Multi-Stream](docs/screenshots/multistream.png)

### Hardware Codecs, Playback & Adblock Settings
![Settings](docs/screenshots/settings.png)

---

## Download (Windows)

Grab the ready-to-use Windows installer from the **[Releases](https://github.com/razeNFR/XtraPlus-Desktop/releases/latest)** page:

- **`XtraPlus-Desktop-Setup-0.3.4.exe`** — standard Windows installer (custom install folder, optional Desktop & Start Menu shortcuts, live install progress log).
- **Built-in auto-updater:** automatically checks GitHub Releases on startup (or manually in **Settings → About**), verifies download integrity (SHA-256), and launches the installer seamlessly while preserving your Twitch account, settings, and local watch statistics.

> [!NOTE]
> Because this is a community open-source build without a paid Windows code-signing certificate, Windows SmartScreen may show a warning on first launch. Click **More info → Run anyway** (or build directly from source below).

---

## Download (macOS — this fork)

This fork adds **macOS (Apple Silicon)** support on top of upstream XtraPlus Desktop. Download the macOS zip (`XtraPlus-Desktop-<version>-mac-arm64.zip`) from this fork's **[Releases](../../releases)** page, unzip it, and move `XtraPlus-Desktop.app` to your **Applications** folder.

The app is **not code-signed** with a paid Apple Developer certificate, so macOS Gatekeeper will warn on first launch. Either right-click the app and choose **Open**, or remove the quarantine flag in Terminal:

```bash
xattr -dr com.apple.quarantine /Applications/XtraPlus-Desktop.app
```

Notes for the macOS build:

- Apple Silicon (arm64) only; the Windows auto-updater is disabled on macOS — grab new versions from Releases manually.
- Windows-only extras do not apply on macOS: the NVIDIA DRS G-SYNC profile and Windows live notifications are not available.
- To build from source on a Mac (Node.js 20+ and Rust stable required):

```bash
git clone https://github.com/3-pr/XtraPlus-Desktop-MacOS.git
cd XtraPlus-Desktop-MacOS
npm ci
sips -z 1024 1024 electron/icons/icon.png --out electron/icons/icon-mac.png
npm run build:backend
npm run dist:mac   # unsigned zip in dist/
```

---

## Key Features

### Playback & Video Engine
- **Hardware-Accelerated Decoding:** Native **H.264**, **HEVC (H.265)**, and **AV1** up to **1440p60 / 4K60** via Chromium GPU acceleration, plus automatic NVIDIA DRS G-SYNC Fix profile for stutter-free 60 fps playback.
- **Built-in Local Rust HLS Proxy & Ad-Blocking:**
  - **Swap** — Full 1440p/4K HEVC/AV1 support with clean backup stream failover and automatic regional proxy fallback during ad breaks.
  - **Live VOD** — Plays the live CDN archive with zero server ads when channel VODs are enabled.
  - Optional custom **HLS Proxy** (Luminous / Nadeko / PerfProd / custom) and **HTTP / SOCKS** network proxy support.
- **Audio-Only Mode (0% GPU Video Decode):** Native Twitch `audio_only` AAC track with a dedicated frosted Audio stage screen and a compact Spotify-style floating mini-bar when browsing the app.
- **Live DVR & 160p Hover Previews:** Rewind live broadcasts directly on the timeline with decoded 160p thumbnail previews on hover.
- **VOD Enhancements:** Subscriber-only VOD playback via CloudFront, automatic DMCA muted-audio segment recovery, playback speed control, and optional Twitch resume sync.
- **Audio Processing:** Calibrated audio normalization (compressor) and per-streamer saved volume levels.

### Multi-Tasking
- **Multi-Window Popout (Multi-Monitor):** Open any live stream in its own independent Windows window (via the **New window** button, right-click menu, hover button, or middle-click) with the full XtraPlus player, audio normalization, Swap ad-blocking, Always-on-Top pin, collapsible independent chat, and smooth zero-gap handoff back and forth.
- **Multi-Stream:** Watch up to 6 live streams simultaneously in flexible layouts (Auto Grid, Focus, Cinema, Side-by-Side, Stacked) with Smart Auto quality, saved channel groups, double-click expand/swap, and instant chat switching.
- **Overlay PiP & Frameless Windows PiP:** Pin 1–2 draggable/resizable overlay streams directly on top of the main player (double-click to swap), or pop out a frameless Always-On-Top Windows PiP window.
- **Floating Cinema Mini-Player:** Draggable, corner-snapping mini-player while browsing Home, Categories, or Following.

### Full Twitch Chat & Interactions
- **Complete Emote Ecosystem:** Native Twitch (Channel, Follower, Unlocked & Global), **7TV**, **BetterTTV**, **FrankerFaceZ**, and classic emojis in a continuous BetterTTV-style emote picker with `Alt+Click` favorites, `:emote` / `Tab` / `@user` autocomplete, and inline emote rendering inside the chat box.
- **Real-Time Twitch Events (PubSub):** Live **Polls**, **Predictions** (with betting), **Hype Train** (with level sync & completion banner), **Pinned Messages**, **Raids**, **Announcements**, and **Whispers**.
- **Channel Points & Drops:** Automatic `+50` bonus chest claiming, custom streamer & automatic Twitch reward redemption, and full **Drops** progress tracking & claiming (including multi-day campaigns).
- **Rich Moderation & Filtering:** Custom keyword filters, user hiding, reply threads, viewer cards, high-contrast username readability mode, and optional chat history loading.

### Interface & Privacy
- **15 Languages** (English, French, German, Spanish, Italian, Portuguese, Polish, Russian, Turkish, Japanese, Simplified/Traditional Chinese, Arabic, Indonesian, Galician), Dark/Light themes, and custom accent colors.
- **100% Local & Private:** All settings, accounts, and watch statistics are stored locally in SQLite on your machine — no external telemetry or third-party tracking servers.

---

## Build from Source

### Prerequisites
- **Windows 10 / 11 (x64)**
- **Node.js 20+** and **npm**
- **Rust toolchain** (`rustup` / `cargo` stable)

### Steps
```bash
git clone https://github.com/razeNFR/XtraPlus-Desktop.git
cd XtraPlus-Desktop

# 1. Install Electron & build dependencies
npm install

# 2. Build the native Rust backend (strips local debug paths automatically)
npm run build:backend

# 3. Run the application in development mode
npm start

# 4. (Optional) Build the Windows NSIS installer into dist-installer/
npm run dist:installer
```

---

## Architecture

| Component | Stack | Role |
|---|---|---|
| Desktop Shell & UI | Electron 45 (Chromium 156) + Vanilla JS/CSS + `hls.js` | Hardware video decoding, player HUD, chat, Multi-Stream, PiP |
| Native Backend | Rust (`xtra-backend`) | Local JSON-RPC IPC, SQLite storage, NVIDIA DRS profile |
| HLS Proxy | Rust (`xtra-hls-proxy`) | Local playlist interception, Swap ad-blocking, Live DVR, Audio-Only, DMCA recovery |
| Twitch Client | Rust (`xtra-twitch`) | GraphQL, Usher v2, Drops, Channel Points, Polls/Predictions, Hype Train |
| Chat Engine | Rust (`xtra-chat`) | IRCv3 WebSocket, PubSub events, 7TV / BTTV / FFZ / Twitch emotes & badges |

---

## License

This project is licensed under the **GNU Affero General Public License v3.0 (AGPL-3.0)** — see the [LICENSE](LICENSE) file for details.

Inspired by **Xtra** and **XtraPlus** for Android. Twitch is a trademark of Twitch Interactive, Inc.; this project is an independent open-source client and is not affiliated with Twitch.
