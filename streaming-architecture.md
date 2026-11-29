# Tài Liệu Kiến Trúc Tối Ưu Phát Nhạc, Độ Ổn Định & Đa Luồng (MyMuseApp)

Tài liệu này mô tả chi tiết các cơ chế kỹ thuật đang vận hành trong **MyMuseApp** (Tauri v2 + Backend Rust/Axum + Frontend WebKit/AudioEngine) để giải quyết 4 bài toán cốt lõi:
1. **Rút ngắn thời gian chọn luồng phát (Stream Extraction & Selection)**
2. **Phát nhạc tức thì với bài chưa cache (First-Chunk Streaming / MSE)**
3. **Giữ ứng dụng ổn định khi chuyển bài đột ngột, gặp lỗi mạng hoặc huỷ tác vụ**
4. **Tổ chức đa luồng, đồng bộ và kiểm soát tài nguyên (CPU/RAM)**

---

## 1. Tổng Quan Kiến Trúc Luồng Dữ Liệu

Ứng dụng tách biệt hoàn toàn UI trên WebView khỏi tầng mạng và xử lý media nặng ở Rust thông qua một máy chủ HTTP nội bộ chạy tại `127.0.0.1:0` (cấp phát bởi [`server.rs`](file:///Users/rimceel/Documents/WebProject/MyMuseApp/src-tauri/src/server.rs)), bảo vệ bằng session token ngẫu nhiên 32 byte (`generate_session_token` + `auth_middleware`).

```mermaid
flowchart TD
    UI["Frontend UI (app.js + AudioEngine)"] -->|"1. pointerdown /api/prefetch (resolveIds)"| Server["Local Axum Server (127.0.0.1:0)"]
    UI -->|"2. fetch /api/stream/VIDEO_ID?mse=1"| Server
    Server -->|"Cache Hit trên đĩa"| Resp204["204 No Content (x-mymuse-mode: native-cache)"]
    Resp204 --> DirectAudio["HTMLAudioElement src trực tiếp từ đĩa"]
    Server -->|"Cache Miss"| Extract["Extract Audio URLs (Innertube Rust -> Fallback yt-dlp)"]
    Extract -->|"Direct M4A (fMP4)"| Prog["start_progressive_download (64 KB head + 5 workers)"]
    Extract -->|"HLS AAC Segments"| HlsLive["stream_hls_live_fmp4 (5 workers -> ffmpeg pipe fMP4)"]
    Extract -->|"Opus WebM"| OpusProg["204 native-stream -> live-progressive (64 KB head)"]
    Prog -->|"Chunk 0 (64 KB) sẵn sàng"| MSE["MediaSource SourceBuffer -> Phát ngay"]
    HlsLive -->|"fMP4 chunk đầu từ ffmpeg stdout"| MSE
    Prog -->|"Hoàn tất tải nền"| Remux["ffmpeg -c:a copy -movflags +faststart -> Cache đĩa"]
    HlsLive -->|"Hoàn tất tải nền"| Remux
```

---

## 2. Cơ Chế Tối Ưu Tốc Độ Chọn Luồng Phát (Stream Selection & Extraction)

Mục tiêu ở khâu này là **tránh tối đa việc phải khởi chạy sidecar `yt-dlp` (vốn tốn ~3.5–5 giây khởi động PyInstaller/Python/Deno)** mà vẫn có tỉ lệ lấy link thành công cao.

### 2.1. Tiền làm ấm kết nối (`warm_up`) và Pre-resolve thông minh
- **Pre-warm TCP/TLS lúc khởi động** ([`lib.rs`](file:///Users/rimceel/Documents/WebProject/MyMuseApp/src-tauri/src/lib.rs), [`innertube.rs`](file:///Users/rimceel/Documents/WebProject/MyMuseApp/src-tauri/src/innertube.rs)):
  - Ngay khi khởi tạo app, `InnertubeClient::warm_up()` chạy song song bằng `tokio::join!` hai request nhẹ tới `music.youtube.com/sw.js_data` (cập nhật `visitorData` & phiên bản client) và `HEAD https://www.youtube.com/generate_204`.
  - Kết quả là đường ống TCP/TLS tới `www.youtube.com` đã nằm sẵn trong connection pool của `reqwest` trước khi người dùng bấm chọn bài hát đầu tiên.
- **Pre-resolve ngay tại thời điểm chạm chuột (`pointerdown`)** ([`app.js`](file:///Users/rimceel/Documents/WebProject/MyMuseApp/frontend/js/app.js)):
  - Thay vì gửi request khi rê chuột qua danh sách (gây lãng phí CPU/mạng cho các bài không nghe), `bindHoverResolve()` gắn sự kiện `pointerdown` (rate-limit `400ms`, bỏ qua nút thao tác phụ).
  - Trong khoảng thời gian người dùng nhấn xuống đến khi nhấc tay thành `click` (~80–120ms), Frontend gửi ID qua `/api/prefetch` (`resolveIds`).
  - Ở backend ([`stream.rs`](file:///Users/rimceel/Documents/WebProject/MyMuseApp/src-tauri/src/stream.rs)), tác vụ `PrefetchMode::Resolve` gọi `resolve_audio_fast_only()` với **`allow_ytdlp = false`**: chỉ phân giải bằng Pure-Rust Innertube rồi lưu vào `resolved_cache`, tuyệt đối không spawn tiến trình phụ `yt-dlp`.

### 2.2. Kiểm tra Disk Cache trước khi đụng mạng (`0ms` Extraction)
Trong `StreamPipeline::stream_audio()` ([`stream.rs`](file:///Users/rimceel/Documents/WebProject/MyMuseApp/src-tauri/src/stream.rs)):
- Bước đầu tiên luôn gọi `find_disk_cached_by_video_id()`, dò thẳng theo bảng itag ứng với `preferred_codec`:
  - `opus`: `774.webm`, `251.webm`, `251-drc.webm`, `250.webm`
  - `aac`: `141.m4a`, `235.m4a`, `234.m4a`, `140.m4a`, `140-drc.m4a`, `233.m4a`
- File được kiểm tra qua `inspect_verified_disk_file()` (chặn file rỗng và chặn file `.m4a` chứa atom `mvex` tức fragmented MP4 chưa qua faststart remux via `is_fragmented_mp4()`) rồi cache metadata trong `verified_cache_meta` (`TTLCache`, tối đa 150 entry, TTL 6 giờ).

### 2.3. Hedged Racing giữa các Pure-Rust Innertube Clients
Khi miss cache đĩa và cache `resolved_cache` (`TTLCache`, tối đa 120 entry, TTL theo `expire` trên URL hoặc `DEFAULT_STREAM_TTL = 4 giờ`), `extract_with_fallback()` gọi `try_fast_innertube_extract_excluding()` ([`innertube.rs`](file:///Users/rimceel/Documents/WebProject/MyMuseApp/src-tauri/src/innertube.rs)):

```mermaid
sequenceDiagram
    participant Stream as StreamPipeline
    participant VR as ANDROID_VR Client
    participant IOS as IOS Client
    participant AND as ANDROID Client
    participant YT as YtdlpRunner

    Stream->>VR: POST /player (timeout 1800ms, cpn 16 chars)
    alt VR trả kết quả trong <= 240ms
        VR-->>Stream: ExtractedMedia (client_used = "android_vr")
    else Quá 240ms hoặc VR trả None sớm
        Stream->>IOS: POST /player (song song qua tokio::select!)
        VR-->>Stream: Race với IOS -> lấy kết quả hợp lệ đầu tiên
        IOS-->>Stream: Hoặc dùng HLS segments (hls_segments) nếu AAC
    end
    alt VR & IOS đều fail
        Stream->>AND: POST /player (ANDROID 20.10.38)
    end
    alt Toàn bộ fast client thất bại
        Stream->>YT: Spawn yt-dlp (chỉ chạy cuối cùng nếu cần)
    end
```

- **Tại sao dùng Hedged Racing `240ms`?**
  - Nếu `ANDROID_VR` (`1.62.27`) phản hồi nhanh bình thường (~150–220ms), kết quả trả về ngay chỉ với **1 request duy nhất** (không tốn băng thông gọi thừa `IOS`).
  - Nếu `ANDROID_VR` gặp nghẽn hoặc bị chặn, app **không chờ hết `1800ms` timeout** mới gọi client tiếp theo; ngay tại mốc `240ms`, `IOS` (`20.10.4`) được kích hoạt song song bằng `tokio::select!` để thu về client trả kết quả nhanh hơn.
- **Sức khoẻ từng Client (`ClientHealth`) và xử lý `HTTP 403` thông minh**:
  - Mỗi client (`vr_health`, `ios_health`, `android_health`) dùng bộ đếm `AtomicU32` và `cooldown_until_ms` (`AtomicU64`). Nếu lỗi/chặn đạt **`>= 2` lần**, client đó tạm nghỉ **`45 giây`** (thay vì khoá cứng toàn cục).
  - Điểm đặc biệt quan trọng: đôi khi `/player` trả JSON `OK` nhưng URL tải về từ `googlevideo.com` lại trả **`HTTP 403`**. Khi gặp `403` trong lúc tải (`start_progressive_download` hoặc `download_parallel_to_bytes`), hệ thống gọi `mark_client_download_403(&current.client_used)`, đưa client vừa cấp URL lỗi vào danh sách `failed_clients` của lần retry đó và **thử chuyển ngay sang fast client còn lại (`IOS` / `ANDROID`) trong ~250ms**, chỉ fallback sang `yt-dlp` khi toàn bộ fast client đã thử đều không được.
- **Tối ưu parsing & fallback tìm bài thay thế**:
  - `parse_player_adaptive_formats()` tự lọc bỏ các track lồng tiếng không phải mặc định (`audioIsDefault == false`), trích xuất sẵn `contentLength`, `is_drc`, `codecs` và `audioSampleRate`.
  - Khi `IOS` trả về `hlsManifestUrl`, `try_ios_player_client()` kiểm tra `adaptiveFormats` trước; nếu cần dùng HLS thì đọc master + audio playlist trong một lượt và lưu sẵn `hls_segments` vào `AudioFormatInfo` để tầng download không phải parse lại playlist.
  - Nếu video bị giới hạn `LoginRequired` / `Unavailable` ở cả `yt-dlp`, `find_fallback_candidates()` dùng Innertube Search tìm video tương đương (khớp tiêu đề/nghệ sĩ/thời lượng) và ghi ánh xạ vào `fallback_id_map`.

### 2.4. Tuyển chọn Codec & Bitrate theo chế độ phát (`pick_audio_formats_for_mode`)
- `detect_preferred_codec()` nhận diện `format_pref` và `User-Agent`:
  - `opus` -> `"opus"`; `aac` -> `"aac"`.
  - `auto` / `turbo` -> trả `"aac"` cho macOS / Safari / AppleWebKit (trừ Chromium/Firefox/Edge), và `"opus"` cho môi trường Chromium/Firefox.
- Sắp xếp chất lượng:
  - Chế độ **`turbo`**: ưu tiên các stream có `abr` trong khoảng **`100.0..=170.0` kbps** (ví dụ itag `140` / `234` ~130 kbps) thay vì `256 kbps` (giảm khoảng một nửa dung lượng cần tải).
  - Với cùng mức bitrate (chênh `< 3 kbps`), luôn ưu tiên stream **không nén động (`is_drc == false`)** trước `DRC`, sau đó ưu tiên `asr` (sample rate) cao hơn.

---

## 3. Cơ Chế Phát Nhanh Bài Chưa Cache (Zero-Wait First-Chunk Streaming)

Ở kiến trúc cũ, các luồng `m4a` của YouTube (vốn là **fragmented MP4 / fMP4**: `ftyp` + `moov/mvex` + nhiều cặp `moof/mdat`) không tương thích tốt nếu đưa trực tiếp vào `<audio src="...">` trên macOS `AVFoundation`, nên app từng buộc phải chờ tải xong **100% file (4–10 MB)** rồi remux sang `faststart MP4` mới trả byte đầu tiên.

Kiến trúc mới giải quyết triệt để nút thắt đó bằng **cơ chế tách luồng phát tức thì qua MSE (Media Source Extensions) kết hợp remux lưu cache ở nền**:

### 3.1. Nhánh `M4A` trực tiếp (`mse-live-fmp4`)
1. `AudioEngine.load()` ([`audioEngine.js`](file:///Users/rimceel/Documents/WebProject/MyMuseApp/frontend/js/audioEngine.js)) kiểm tra `MediaSource.isTypeSupported('audio/mp4; codecs="mp4a.40.2"')`, gọi `fetch(streamUrl + '&mse=1')`.
2. Nếu đã có file cache trên đĩa, backend trả **`204 No Content`** (`x-mymuse-mode: native-cache`), Frontend gắn ngay `this.audio.src = streamUrl` để phát trực tiếp từ file local.
3. Nếu chưa cache (`ext == "m4a"` và `total_size <= PROGRESSIVE_CACHE_THRESHOLD_BYTES` = 30 MB):
   - Backend khởi động `start_progressive_download(..., needs_remux = ffmpeg_available)`:
     - Request đầu tiên chỉ kéo **`head_limit = 64 * 1024` (64 KB đầu tiên)** bằng `Range: bytes=0-65535`.
     - `stream_audio` gọi `wait_for_first_bytes(&state)` (đợi chunk đầu > 0 byte tới, đồng thời bắt sớm `HTTP 403` để retry trước khi gửi HTTP status về trình duyệt).
     - Ngay khi có `64 KB` đầu tiên, backend trả về `200 OK`, `Content-Type: audio/mp4`, header `x-mymuse-mode: mse-fmp4` và `x-mymuse-codec-mime` (do `server.rs` đã expose trong `CorsLayer`).
     - `create_tailing_stream()` đẩy ngay `64 KB` này từ RAM (`mem_buf`) về Frontend.
   - Trên Frontend, `_streamResponseViaMse()` nhận `res.body.getReader()`, nạp chunk `64 KB` vào `SourceBuffer` qua `sb.appendBuffer(value)`. Ngay khi chunk đầu tiên hoàn tất `updateend`, `AudioEngine` gọi `this.audio.play()` -> **nhạc phát ra ngay từ giây đầu tiên**, trong khi `5` worker nền đang tiếp tục tải nốt phần còn lại (`512 KB/chunk`) song song.
4. **Hoàn tất cache chuẩn ở nền**:
   - Sau khi `start_progressive_download` tải xong 100% file `.part`, nếu `needs_remux == true`, backend gọi `remux_to_faststart_m4a()` (`ffmpeg -c:a copy -movflags +faststart`, giữ nguyên stream âm thanh không encode lại) tạo file `.m4a` faststart chuẩn lưu vào `audio_disk_cache`.
   - Trong thời gian `TailCtx` của MSE vẫn đang đọc nốt các chunk cuối (`state.active_readers > 0`), `create_tailing_stream()` giữ nguyên dữ liệu từ `mem_buf` / `.part_path` mà không đọc nhầm sang file `.final_path` vừa bị đổi cấu trúc byte. Khi reader đóng (`TailCtx::drop`), `maybe_cleanup_progressive_artifacts()` giải phóng `mem_buf` và xoá file `.part`.

### 3.2. Nhánh `HLS` trực tiếp (`mse-hls-live` qua `ffmpeg` pipe)
Khi nguồn phát chỉ có danh sách các segment AAC ADTS (`should_use_fast_hls == true`, từ `IOS`):
- Thay vì tải hết tất cả 30–50 segment mới remux, `stream_hls_live_fmp4()` ([`stream.rs`](file:///Users/rimceel/Documents/WebProject/MyMuseApp/src-tauri/src/stream.rs)) spawn `ffmpeg` với `stdin`/`stdout` pipe:
  `ffmpeg -f aac -i pipe:0 -c:a copy -f mp4 -movflags frag_keyframe+empty_moov+default_base_moof -frag_duration 1500000 pipe:1`
- Nhóm `5` worker tải segment song song theo thứ tự; ngay khi segment `0` tải xong, dữ liệu được ghi vào `stdin` của `ffmpeg` (chỉ remux container 0% decode/encode audio) và đồng thời ghi ra file tạm `.live.raw.aac`.
- Ngay khi `stdout` của `ffmpeg` xuất chunk fMP4 đầu tiên, backend trả HTTP `200 OK` (`x-mymuse-mode: mse-fmp4`, `x-mymuse-pipeline: mse-hls-live`) để `MediaSource` phát ngay từ segment đầu tiên. Khi toàn bộ segment tải xong hoàn chỉnh, `.live.raw.aac` được remux thành `.m4a` faststart lưu cache đĩa.

### 3.3. Nhánh `Opus WebM` Progressive & Fast-Seek Bypass
- Với `ext == "webm"` (`Opus`), backend trả `204 native-stream` và phục vụ qua `<audio src>` bằng `start_progressive_download` (`64 KB` head + `5` workers + `create_tailing_stream`).
- Nếu người dùng tua tới vị trí vượt xa phần đang tải (`is_range && !is_done && start > downloaded + 64 * 1024`), `stream_audio` kích hoạt **Fast Seek Bypass** (`serve_direct_upstream_range`), gửi thẳng `Range` lên CDN để phát ngay tại điểm vừa tua mà không cần đợi tiến trình tải nền đuổi kịp.

### 3.4. Fallback an toàn
- Nếu trình duyệt không hỗ trợ `MediaSource`, đang resume giữa bài (`pendingSeek > 2`), hoặc `_streamResponseViaMse()` gặp lỗi trước khi phát được chunk nào (`!appendedFirst`), `AudioEngine` gọi `_teardownMse()` và tự động fallback sang `_playDirectSrc()` (dùng `download_fast_hls_to_cache` / `download_and_remux_m4a` hoặc `serve_direct_upstream_range` với retry 403).

---

## 4. Cơ Chế Giữ Ứng Dụng Ổn Định & Chống Rò Rỉ Tài Nguyên

### 4.1. Chống Race Condition khi chuyển bài nhanh ở Frontend
- **Sequence Guard (`playbackSeq` & `_loadSeq`)**:
  - `app.js` tăng `playbackSeq` trước mỗi lần phát bài; các tác vụ bất đồng bộ (`startCurrentQueueTrack`, `extendQueueTracks`, `playNext`) luôn kiểm tra `playbackSeq === mySeq` trước khi ghi state hay cập nhật UI.
  - Trong `extendQueueTracks()`, chỉ xoá `activeExtendPromise = null` khi `activeExtendPromise === job`, ngăn tác vụ radio cũ xoá nhầm promise của yêu cầu mới.
- **Lọc sự kiện giả trong `AudioEngine`** ([`audioEngine.js`](file:///Users/rimceel/Documents/WebProject/MyMuseApp/frontend/js/audioEngine.js)):
  - Cờ `_switching` chặn `ended`, `timeupdate`, `progress`, `loadedmetadata`, `error` trong lúc đang đổi `src`.
  - Bỏ qua `MEDIA_ERR_ABORTED` (`code === 1`), và gắn `track` + `loadSeq` vào sự kiện `streamerror` để `app.js` không kích hoạt `playNext(true)` tự động nhảy bài do một request cũ bị huỷ ngang.
  - Theo dõi trạng thái ý định phát (`_wantPlay`): nếu người dùng bấm `pause()` trong lúc chunk 0 đang tải qua `fetch`, `AudioEngine` không tự phát đè khi chunk 0 tải xong.
  - Loại bỏ `data-i18n` khỏi `#zen-title` / `#zen-artist` trong [`index.html`](file:///Users/rimceel/Documents/WebProject/MyMuseApp/frontend/index.html) và đồng bộ lại tên bài đang phát trong `applyTranslations()` để việc đổi tuỳ chọn/ngôn ngữ giữa lúc tải bài không bao giờ làm giao diện nhảy về trạng thái `"Nothing playing"`.

### 4.2. Chống Deadlock & Leak bằng RAII `Drop` Guards ở Rust
- Toàn bộ map theo dõi tác vụ đang chạy (`inflight_search`, `inflight_upnext`, `inflight_explore`, `inflight_home`, `inflight_resolves`, `active_downloads`, `inflight` của `yt-dlp`, `inflight_conversions` của `mp3`) đều dùng `std::sync::Mutex` (không bao giờ giữ lock qua điểm `.await`) kết hợp struct bảo vệ RAII có `impl Drop`:
  - `InflightMapGuard` / `InflightOptGuard` ([`innertube.rs`](file:///Users/rimceel/Documents/WebProject/MyMuseApp/src-tauri/src/innertube.rs))
  - `InflightResolveGuard` / `ActiveBatchGuard` ([`stream.rs`](file:///Users/rimceel/Documents/WebProject/MyMuseApp/src-tauri/src/stream.rs))
  - `InflightExtractGuard` ([`ytdlp.rs`](file:///Users/rimceel/Documents/WebProject/MyMuseApp/src-tauri/src/ytdlp.rs))
  - `InflightMp3Guard` ([`mp3.rs`](file:///Users/rimceel/Documents/WebProject/MyMuseApp/src-tauri/src/mp3.rs))
- Nếu một HTTP client (WebView) đóng kết nối giữa chừng làm Axum cancel future, hoặc có lỗi bất ngờ, `Drop` tự động gỡ key khỏi map, ngăn chặn vĩnh viễn tình trạng kẹt khóa cho các lần bấm lại bài hát đó.
- **Thu hồi triệt để tiến trình con & bộ nhớ**:
  - Tất cả lệnh chạy `yt-dlp` và `ffmpeg` đều đặt `cmd.kill_on_drop(true)`.
  - Trong `stream_hls_live_fmp4`, `HlsStreamState::Drop` bật cờ `cancelled` khi HTTP body stream bị đóng -> reader dừng, `child.kill().await` kết thúc `ffmpeg` tức thì, worker thoát vòng lặp và file tạm bị xoá sạch.
  - Ở Frontend, `_teardownMse()` gọi `AbortController.abort()`, `reader.cancel()`, `SourceBuffer.abort()`, `MediaSource.endOfStream()`, và `URL.revokeObjectURL()` trước mỗi bài mới.

### 4.3. Toàn vẹn Disk Cache & An toàn hệ thống ([`cache.rs`](file:///Users/rimceel/Documents/WebProject/MyMuseApp/src-tauri/src/cache.rs), [`config.rs`](file:///Users/rimceel/Documents/WebProject/MyMuseApp/src-tauri/src/config.rs))
- Mọi thao tác ghi file cache đều ghi vào tệp tạm (`.part` / `.tmp` / `.frag.m4a` / `.fast.m4a`) rồi `rename` nguyên tử sang tên file cuối cùng (`rename_part_to_final` có fallback `copy + remove`).
- Khi khởi động, `DiskLRUCache::ensure_ready()` tự dọn các file tạm mồ côi do app tắt đột ngột ở phiên trước.
- Khi tổng dung lượng vượt giới hạn (`MAX_AUDIO_CACHE_BYTES = 350 MB`, `MAX_MP3_CACHE_BYTES = 250 MB`), `prune_if_needed()` chạy trên thread blocking, bảo vệ các tệp vừa dùng trong `60s` gần nhất và file đang được `active_downloads` giữ.
- `is_allowed_artwork_url()` giới hạn proxy ảnh bìa chỉ nhận `https` thuộc danh sách domain YouTube/Google (`ALLOWED_ARTWORK_HOSTS`) để chống SSRF.

### 4.4. Kiểm soát CPU/RAM ở cả chế độ Dev & Runtime
- [`Cargo.toml`](file:///Users/rimceel/Documents/WebProject/MyMuseApp/src-tauri/Cargo.toml) cấu hình `[profile.dev]` `opt-level = 1` và `[profile.dev.package."*"]` `opt-level = 2` để các crate xử lý mật mã TLS (`rustls`), HTTP và JSON không chạy ở `opt-level = 0` trong khi chạy `tauri dev`.
- Loại bỏ buffer `recent_mem_cache` dư thừa (tận dụng kernel page cache của OS), giảm buffer khởi tạo `mem_buf` xuống `256 KB` và giải phóng ngay khi reader đóng, giới hạn idle HTTP pool (`6`/`8`).
- Giao diện ([`style.css`](file:///Users/rimceel/Documents/WebProject/MyMuseApp/frontend/style.css), [`app.js`](file:///Users/rimceel/Documents/WebProject/MyMuseApp/frontend/js/app.js)): bỏ `backdrop-filter` trên sidebar tĩnh, ẩn `.topbar` / `.workspace` / `.dynamic-bg` / `.ambient-aura` khi mở Now Playing (`body.zen-open`), đổi thanh tiến độ seek sang `transform: scaleX(...)` kết hợp `contain: layout paint` để không trigger re-blur/reflow liên tục trên `.player-bar`, và thay vòng `requestAnimationFrame` thanh cuộn bằng class `.is-scrolling`.

---

## 5. Mô Hình Đa Luồng & Đồng Bộ (Concurrency & Multi-Threading)

| Tầng | Cơ chế sử dụng | Vai trò & Cách vận hành |
| :--- | :--- | :--- |
| **HTTP Host & Async Runtime** | `tokio` multi-threaded runtime + `axum::serve` | Phục vụ song song các request API tìm kiếm, gợi ý, artwork, pre-resolve, stream audio và download MP3 trên loopback mà không nghẽn lẫn nhau. |
| **In-Flight Request Coalescing** | `StdMutex<HashMap<_, broadcast::Sender<_>>>` | Nếu nhiều request cùng hỏi 1 bài (ví dụ vừa `pointerdown` pre-resolve vừa `click` phát, hay tìm kiếm trùng), chỉ **1 tác vụ thật sự chạy mạng**; các request đến sau `tx.subscribe()` và nhận chung kết quả qua `broadcast`. |
| **Lock-Free Worker Pool tải Chunk / Segment** | `tokio::spawn` (`5`–`6` workers) + `Arc<AtomicUsize>` | Các worker lấy chỉ số chunk kế tiếp bằng `fetch_add(1, Ordering::Relaxed)` (không cần khóa hàng đợi), tải song song đa luồng qua HTTP Range hoặc segment URL. |
| **Out-of-Order Download -> In-Order Streaming** | `ready_chunks` / `ready_map` + `watch::Sender` hoặc `tokio::sync::Notify` | Các chunk mạng về không theo thứ tự được gom vào map tạm; luồng commit tuần tự đẩy từng khối đúng thứ tự byte `0..N` vào `mem_buf`/file/`.part` (hoặc `ffmpeg stdin`) và đánh thức `create_tailing_stream` ngay không cần sleep polling. |
| **Giới hạn tiến trình nặng & Hot-Update Lock** | `tokio::sync::Semaphore(4)` & `RwLock<()>` ([`ytdlp.rs`](file:///Users/rimceel/Documents/WebProject/MyMuseApp/src-tauri/src/ytdlp.rs), [`updater.rs`](file:///Users/rimceel/Documents/WebProject/MyMuseApp/src-tauri/src/updater.rs)) | Giới hạn tối đa 4 tiến trình `yt-dlp` song song tránh bùng nổ CPU/RAM. `exec_lock` cho phép nhiều tiến trình đọc cùng lúc (`.read()`) nhưng chặn an toàn (`.write()`) khi trình tự cập nhật thay thế binary `yt-dlp`. |
| **Blocking I/O Isolation** | `tokio::task::spawn_blocking` | Cách ly các tác vụ filesystem đồng bộ (đọc `mvex`, `utime` chạm LRU, dọn cache, giải nén `.gz` ffmpeg) ra khỏi async executor threads. |
| **Prefetch Nền Nhường Đường** | `PREFETCH_CONCURRENCY = 1` + kiểm tra `foreground_busy` | Chỉ sau khi Frontend phát sự kiện `playing` (`maybePrefetchUpcoming()`), `process_prefetch_queue()` mới chạy tuần tự cho 1 bài kế tiếp (`Full`) + 1 bài sau nữa (`Resolve`), và lập tức nhường nếu `inflight_resolves` hoặc `active_downloads` có bài chính đang xử lý. |
| **Tác vụ song song cấp Metadata** | `tokio::join!` & `futures::future::join_all` | Song song hoá tìm kiếm bài hát + video (`search_music_uncached`), tải feed trang chủ + chuỗi UpNext của các seed (`get_smart_recommendations`), và warm-up TLS đa host. |
