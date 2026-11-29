# MyMuseApp — Desktop App (macOS & Windows)

Ứng dụng desktop đa nền tảng **MyMuse** đóng gói theo kiến trúc **Hybrid (Tauri v2 + Pure Rust Backend + Sidecar `yt-dlp` / `ffmpeg`)**, tối ưu dung lượng, tốc độ phản hồi và khả năng tự vá lỗi khi YouTube thay đổi thuật toán.

## 1. Kiến trúc Hybrid

1. **Shell & UI (`Tauri v2` + `frontend/`)**:
   - Dùng WebView gốc của hệ điều hành (`WKWebView` trên macOS, `WebView2` trên Windows) bọc thẳng giao diện `frontend/` (HTML/CSS/JS thuần, không kéo theo Chromium nặng như Electron).
2. **Lõi Backend bằng Rust (`src-tauri/src/`)**:
   - **Local HTTP Range Server (`server.rs`, Axum trên `127.0.0.1:0`)**: tự động chọn cổng trống ngẫu nhiên khi khởi động, bảo vệ bằng token xác thực theo phiên (`X-MyMuse-Token` / `?token=...` với so sánh constant-time) để `<audio>` và `<img>` trong WebView tua seek byte-range mượt tuyệt đối.
   - **Pure Rust Innertube Client (`innertube.rs`, `reqwest` + `serde_json`)**: gọi trực tiếp JSON endpoint của YouTube Music (`/search`, `/browse`, `/next`, `/music/get_search_suggestions`, `/player`) cho tìm kiếm (có phân trang continuation), trang nghệ sĩ, Up Next Radio, gợi ý thông minh và lời bài hát — loại bỏ hoàn toàn Node.js và `youtubei.js`.
   - **Disk LRU Cache & Streaming Pipeline (`cache.rs`, `stream.rs`)**:
     - Cache-hit tức thì trước khi gọi `yt-dlp`.
     - Parallel HLS (`234`) + `ffmpeg` remux `+faststart` cho `.m4a`.
     - Parallel Byte-Range Downloader cho `.m4a` (`140`) + remux `+faststart`.
     - Progressive Cache-Through Tailing cho Opus WebM (`251`) kèm Fast-Seek Direct Range Proxy khi tua vượt vùng đệm.
     - Prefetch nền các bài kế tiếp trong hàng đợi.
   - **MP3 Converter (`mp3.rs`)**: dùng `ffmpeg` xuất MP3 128–320kbps kèm ảnh bìa 544×544 và ID3v2 tags, lưu thẳng vào thư mục `Downloads/MyMuse`.
3. **Sidecar gọn nhẹ & Cơ chế tự động cập nhật (`updater.rs`, `ytdlp.rs`)**:
   - Không cần Python `.venv`. Dùng `yt-dlp` bản standalone (kèm JS runtime `deno` / `quickjs` / `node` nếu có cho EJS) và `ffmpeg` static.
   - **Tự động cập nhật trước khi vào app**: Khi mở app, nếu có mạng, Rust kiểm tra phiên bản mới nhất của `yt-dlp` (`HEAD https://github.com/yt-dlp/yt-dlp/releases/latest`), tự động chạy `yt-dlp -U` (hoặc tải bản phát hành chính thức có xác thực SHA-256) vào thư mục có quyền ghi (`app_local_data_dir/bin/`) rồi mới mở cổng host `127.0.0.1:0` và vào giao diện chính.
   - **Tự cập nhật định kỳ ngầm**: Kiểm tra cập nhật `yt-dlp` mỗi 6 giờ trong lúc app đang mở (dùng `RwLock` để không xung đột file trên Windows).

---

## 2. Yêu cầu môi trường build

### Trên macOS
- Xcode Command Line Tools (`xcode-select --install`)
- Rust toolchain (`curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh`)
- Node.js (tuỳ chọn nếu dùng `npm run dev` qua `@tauri-apps/cli`, hoặc cài trực tiếp `cargo install tauri-cli --version "^2"`)

### Trên Windows
- Microsoft C++ Build Tools (Visual Studio Build Tools — workload *Desktop development with C++*)
- WebView2 Runtime (có sẵn trên Windows 10/11)
- Rust toolchain (`winget install Rustlang.Rustup` hoặc từ https://rustup.rs)

---

## 3. Chuẩn bị Sidecar (Khuyến nghị trước khi đóng gói phát hành)

App có cơ chế tự tải `yt-dlp` & `ffmpeg` trong lần chạy đầu nếu có mạng. Tuy nhiên, để đóng gói bộ cài `.dmg` / `.msi` / `.exe` chạy ngay cả khi offline, hãy tải sẵn 3 binary sidecar vào `src-tauri/resources/bin/`:

**macOS / Linux:**
```bash
cd MyMuseApp
bash ./scripts/fetch-sidecars.sh
```

**Windows (PowerShell):**
```powershell
cd MyMuseApp
powershell -ExecutionPolicy Bypass -File .\scripts\fetch-sidecars.ps1
```

---

## 4. Chạy Development & Đóng gói Release

### Cách 1: Dùng Cargo Tauri CLI (không cần `node_modules`)
```bash
cargo install tauri-cli --version "^2"
cd MyMuseApp
cargo tauri dev
cargo tauri build
```

### Cách 2: Dùng npm scripts
```bash
cd MyMuseApp
npm install
npm run dev
npm run build
```

File cài đặt thành phẩm sẽ nằm tại:
- **macOS**: `MyMuseApp/src-tauri/target/release/bundle/dmg/` và `.app`
- **Windows**: `MyMuseApp/src-tauri/target/release/bundle/msi/` và `nsis/` (`.exe`)
