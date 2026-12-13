<div align="center">

# MyMuse

**A sleek, ad-free desktop music player, YouTube Music library companion & MP3 exporter built with Tauri v2 and Pure Rust.**

[![Release macOS](https://github.com/RimceEL/MyMuseApp/actions/workflows/release-macos.yml/badge.svg)](https://github.com/RimceEL/MyMuseApp/actions/workflows/release-macos.yml)
[![Release Windows](https://github.com/RimceEL/MyMuseApp/actions/workflows/release-windows.yml/badge.svg)](https://github.com/RimceEL/MyMuseApp/actions/workflows/release-windows.yml)
![Version](https://img.shields.io/badge/Version-v1.1.0-10b981)
![Tauri v2](https://img.shields.io/badge/Tauri-v2-24C8DB?logo=tauri&logoColor=white)
![Rust](https://img.shields.io/badge/Backend-Pure%20Rust-DEA584?logo=rust&logoColor=white)
![Platforms](https://img.shields.io/badge/Desktop-macOS%20%7C%20Windows-blue)

<br />

<img src="docs/images/hero-3d-showcase.png" alt="MyMuse 3D Showcase — Home, Now Playing, and Artist View" width="960" />

</div>

---

## Introduction

**MyMuse** is a lightweight desktop music app designed for uninterrupted, **ad-free** listening. Built on a native OS WebView (`WKWebView` on macOS, `WebView2` on Windows) paired with a Pure Rust audio engine, it streams, caches, and syncs music across sources without Electron's memory overhead.

### Highlights

- **Ad-Free Multi-Source Streaming**
  - Resolves tracks seamlessly across **YouTube Music (InnerTube)**, **Audius**, **Internet Archive (lossless FLAC)**, **SoundCloud**, and **Bandcamp**, with automatic **`yt-dlp`** fallback when needed — completely free of ads.
- **YouTube Music Account Sign-In & Live Library Sync**
  - Sign in directly through the built-in desktop WebView window (with automatic domain-prioritized cookie extraction) or paste cookies manually to sync **Favorites**, **Listening History**, **Playlists**, **Followed Artists**, and **Saved Albums**.
  - When signed in, live account data takes priority so remote library collections are not duplicated into local JSON caches.
- **Personalized Discovery & Fast Lazy Loading**
  - Weighted recommendation engine generating **Listen Again**, **Today's Hits**, **Made for You**, **Music by Topic**, **Artists for You**, and endless personalized mixes.
  - Smooth horizontal lazy loading across shelves, automatic vertical bottom-loading for extra categories, a collapsible & lazy-loaded sidebar **Followed Artists** drawer, and one-click Home return or fast frosted-blur Home refresh on the **MyMuse** logo.
- **Instant Seeking, Offline Caching & One-Click MP3 Export**
  - Local authenticated HTTP Range server (`127.0.0.1:0`) with parallel HLS/PCM streaming, background queue prefetching, and Disk LRU caching.
  - Built-in Equalizer, Sound Check normalization, live audio visualizer, lyrics & Up Next Radio, bilingual **English / Vietnamese** UI, and one-click `128–320 kbps` MP3 export with embedded `544×544` artwork and ID3v2 tags straight to `Downloads/MyMuse`.
- **Self-Updating Audio Engine**
  - Bundles standalone `yt-dlp`, `ffmpeg`, and `deno` sidecars and automatically keeps `yt-dlp` up to date (with SHA-256 verification).

---

## Visual Tour

<table>
  <tr>
    <td width="33.3%" align="center">
      <img src="docs/images/showcase-home-3d.png" alt="MyMuse Home & Music Space" />
      <br />
      <strong>Personalized Home</strong>
      <br />
      <sub>Curated taste mixes, mood pills, horizontal lazy shelves, and collapsible library sidebar.</sub>
    </td>
    <td width="33.3%" align="center">
      <img src="docs/images/showcase-player-3d.png" alt="MyMuse Now Playing & Up Next Queue" />
      <br />
      <strong>Ambient Now Playing</strong>
      <br />
      <sub>Dynamic artwork aura, glass Up Next queue, lyrics, EQ, and instant seeking.</sub>
    </td>
    <td width="33.3%" align="center">
      <img src="docs/images/showcase-artist-3d.png" alt="MyMuse Artist Discography & Batch MP3 Download" />
      <br />
      <strong>Artist & Album Explorer</strong>
      <br />
      <sub>Full discographies, artist radio, follow sync, and one-click batch MP3 export.</sub>
    </td>
  </tr>
</table>

---

## Architecture Overview

```mermaid
flowchart LR
    UI["Frontend (HTML / CSS / JS)<br/>Native OS WebView"] -->|Tauri IPC| Core["Rust Backend (src-tauri)"]
    UI -->|HTTP Range + Session Token| Server["Local Axum Range Server"]
    Core --> Auth["YouTube Auth & Library Sync<br/>(youtube_auth.rs + innertube.rs)"]
    Core --> Discovery["InnerTube & Multi-Source Resolver<br/>(YTM · Audius · Archive · SoundCloud · Bandcamp)"]
    Core --> Pipeline["Streaming Pipeline & Disk LRU Cache<br/>(stream.rs)"]
    Core --> Exporter["MP3 Exporter (mp3.rs · ID3v2 + Artwork)"]
    Pipeline --> Server
    Pipeline --> Sidecars["Self-Updating Sidecars<br/>yt-dlp · ffmpeg · deno"]
    Exporter --> Sidecars
```

| Layer | Role |
| --- | --- |
| **Shell & UI (`frontend/`)** | Lightweight vanilla HTML/CSS/JS interface running inside the OS native WebView |
| **Rust Core (`src-tauri/src/`)** | Pure Rust Innertube, YouTube auth/sync, multi-source resolver, Axum range server, LRU cache, MP3 encoder |
| **Sidecars (`scripts/`, `updater.rs`)** | Standalone `yt-dlp`, `ffmpeg`, and `deno` binaries staged locally with automatic background updates |

---

## Quick Start & Tests

```bash
# 1. Install CLI dependency
npm install

# 2. Fetch OS sidecar binaries (macOS / Linux or Windows)
npm run sidecars:mac   # or: npm run sidecars:win

# 3. Run unit tests
npm run test:frontend
cargo test --manifest-path src-tauri/Cargo.toml

# 4. Run in development or build desktop bundle
npm run dev            # or: npm run build
```

---

## Automated Releases

Both [Release macOS](.github/workflows/release-macos.yml) (`arm64` + `x64` `.dmg` and `.app.zip`) and [Release Windows](.github/workflows/release-windows.yml) (`x64` NSIS `-setup.exe` and `.msi`) automatically run tests, verify sidecars, build bundles, and publish artifacts to GitHub Releases whenever a `v*` tag (such as `v1.1.0`) is pushed.

> **macOS Note:** When built without paid Apple Developer ID & notarization secrets, macOS releases use ad-hoc signing (`codesign -s -`). If macOS Gatekeeper blocks a browser-downloaded build on first launch, drag `MyMuse.app` into `/Applications` and run `xattr -cr /Applications/MyMuse.app` (or allow it in **System Settings → Privacy & Security → Open Anyway**).
