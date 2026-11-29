const EQ_PRESETS = {
  flat: [0, 0, 0, 0, 0],
  bass: [5.5, 3.5, 0, 0.5, 1],
  vocal: [-1.5, 0.5, 3.5, 3, 1],
  clarity: [1, 0, 1.5, 3.5, 4.5],
  night: [2, 1.5, -1, 1.5, -1.5],
};

const EQ_BANDS = [
  { freq: 60, type: 'lowshelf' },
  { freq: 230, type: 'peaking' },
  { freq: 910, type: 'peaking' },
  { freq: 3600, type: 'peaking' },
  { freq: 14000, type: 'highshelf' },
];

export class AudioEngine extends EventTarget {
  constructor() {
    super();
    this.audio = new Audio();
    this.audio.preload = 'auto';
    this.audio.crossOrigin = 'anonymous';

    this.ctx = null;
    this.source = null;
    this.filters = [];
    this.compressor = null;
    this.analyser = null;
    this.eqPreset = 'flat';
    this.normalize = false;
    this.currentTrack = null;
    this.pendingSeek = 0;
    this._deferredUrl = '';
    this._loadSeq = 0;
    this._switching = false;
    this._wantPlay = false;
    this._mseAbort = null;
    this._mseReader = null;
    this._mediaSource = null;
    this._sourceBuffer = null;
    this._mseObjectUrl = '';

    this._bindEvents();
  }

  hasError() {
    return Boolean(this.audio.error || this.audio.networkState === 3);
  }

  isLoaded() {
    return Boolean(this.audio.src) && !this._deferredUrl;
  }

  _applyPendingSeek() {
    const a = this.audio;
    if (this.pendingSeek > 0 && Number.isFinite(a.duration) && this.pendingSeek < a.duration - 0.5) {
      const target = this.pendingSeek;
      this.pendingSeek = 0;
      a.currentTime = target;
      this._updatePositionState();
      this.dispatchEvent(new CustomEvent('time', { detail: this.getProgress() }));
    }
  }

  _bindEvents() {
    const a = this.audio;

    a.addEventListener('loadstart', () => this.dispatchEvent(new Event('loading')));
    a.addEventListener('waiting', () => this.dispatchEvent(new Event('buffering')));
    a.addEventListener('seeking', () => this.dispatchEvent(new Event('seeking')));
    a.addEventListener('seeked', () => {
      this._updatePositionState();
      this.dispatchEvent(new Event('seeked'));
      this.dispatchEvent(new CustomEvent('time', { detail: this.getProgress() }));
    });
    a.addEventListener('canplay', () => {
      this._applyPendingSeek();
      this.dispatchEvent(new Event('ready'));
    });

    a.addEventListener('playing', () => {
      this._updateMediaSessionState('playing');
      this.dispatchEvent(new Event('playing'));
    });

    a.addEventListener('pause', () => {
      this._updateMediaSessionState('paused');
      this.dispatchEvent(new Event('paused'));
    });

    a.addEventListener('ended', () => {
      if (this._switching || !this.currentTrack || !a.getAttribute('src')) return;
      this.dispatchEvent(new Event('ended'));
    });

    a.addEventListener('timeupdate', () => {
      if (this._switching || a.readyState < 1) return;
      const expectedDur = this.currentTrack?.durationSeconds || 0;
      const rawDur = a.duration;
      if (
        expectedDur > 15 &&
        Number.isFinite(rawDur) &&
        rawDur > expectedDur * 1.45 &&
        a.currentTime >= expectedDur + 0.35
      ) {
        a.pause();
        this.dispatchEvent(new Event('ended'));
        return;
      }
      this._updatePositionState();
      this.dispatchEvent(new CustomEvent('time', { detail: this.getProgress() }));
    });

    a.addEventListener('progress', () => {
      if (this._switching) return;
      this.dispatchEvent(new CustomEvent('buffer', { detail: this.getProgress() }));
    });

    a.addEventListener('loadedmetadata', () => {
      if (this._switching) return;
      this._applyPendingSeek();
      this._updatePositionState();
      this.dispatchEvent(new CustomEvent('time', { detail: this.getProgress() }));
    });

    a.addEventListener('error', () => {
      if (this._switching || !this.currentTrack || !a.getAttribute('src')) return;
      const code = a.error?.code || 0;
      if (code === 1) return;
      this.dispatchEvent(
        new CustomEvent('streamerror', {
          detail: { code, track: this.currentTrack, loadSeq: this._loadSeq },
        })
      );
    });
  }

  _ensureAudioGraph() {
    if (this.ctx) {
      if (this.ctx.state === 'suspended') {
        this.ctx.resume().catch(() => {});
      }
      return;
    }

    const AudioCtx = window.AudioContext || window.webkitAudioContext;
    if (!AudioCtx) return;

    try {
      this.ctx = new AudioCtx();
      this.source = this.ctx.createMediaElementSource(this.audio);

      this.filters = EQ_BANDS.map((band) => {
        const node = this.ctx.createBiquadFilter();
        node.type = band.type;
        node.frequency.value = band.freq;
        node.Q.value = 1.1;
        node.gain.value = 0;
        return node;
      });

      this.compressor = this.ctx.createDynamicsCompressor();
      this._applyNormalizeParams();

      this.analyser = this.ctx.createAnalyser();
      this.analyser.fftSize = 128;
      this.analyser.smoothingTimeConstant = 0.82;

      let tail = this.source;
      for (const f of this.filters) {
        tail.connect(f);
        tail = f;
      }
      tail.connect(this.compressor);
      this.compressor.connect(this.analyser);
      this.analyser.connect(this.ctx.destination);

      this._applyEqGains();
    } catch {
      this.ctx = null;
    }
  }

  _applyEqGains() {
    const gains = EQ_PRESETS[this.eqPreset] || EQ_PRESETS.flat;
    this.filters.forEach((filter, idx) => {
      filter.gain.value = gains[idx] ?? 0;
    });
  }

  _applyNormalizeParams() {
    if (!this.compressor) return;
    if (this.normalize) {
      this.compressor.threshold.value = -20;
      this.compressor.knee.value = 18;
      this.compressor.ratio.value = 4;
      this.compressor.attack.value = 0.005;
      this.compressor.release.value = 0.18;
    } else {
      this.compressor.threshold.value = 0;
      this.compressor.ratio.value = 1;
    }
  }

  setEqPreset(preset) {
    this.eqPreset = EQ_PRESETS[preset] ? preset : 'flat';
    this._applyEqGains();
  }

  setNormalize(enabled) {
    this.normalize = Boolean(enabled);
    this._applyNormalizeParams();
  }

  setVolume(val) {
    const clamped = Math.max(0, Math.min(1, Number(val)));
    this.audio.volume = clamped;
  }

  setMuted(muted) {
    this.audio.muted = Boolean(muted);
  }

  _supportsMseAac() {
    return (
      typeof window !== 'undefined' &&
      typeof window.MediaSource !== 'undefined' &&
      typeof window.MediaSource.isTypeSupported === 'function' &&
      window.MediaSource.isTypeSupported('audio/mp4; codecs="mp4a.40.2"')
    );
  }

  _withQueryParam(urlStr, key, val) {
    try {
      const u = new URL(urlStr, window.location.href);
      u.searchParams.set(key, val);
      return u.toString();
    } catch {
      const sep = urlStr.includes('?') ? '&' : '?';
      return `${urlStr}${sep}${encodeURIComponent(key)}=${encodeURIComponent(val)}`;
    }
  }

  _teardownMse() {
    if (this._mseAbort) {
      try {
        this._mseAbort.abort();
      } catch {
        // Ignore abort errors
      }
      this._mseAbort = null;
    }
    if (this._mseReader) {
      try {
        this._mseReader.cancel().catch(() => {});
      } catch {
        // Ignore cancel errors
      }
      this._mseReader = null;
    }
    if (this._mediaSource) {
      try {
        if (this._sourceBuffer?.updating) {
          this._sourceBuffer.abort();
        }
      } catch {
        // Ignore sourceBuffer abort errors
      }
      try {
        if (this._mediaSource.readyState === 'open') {
          this._mediaSource.endOfStream();
        }
      } catch {
        // Ignore endOfStream errors
      }
      this._mediaSource = null;
      this._sourceBuffer = null;
    }
    if (this._mseObjectUrl) {
      try {
        URL.revokeObjectURL(this._mseObjectUrl);
      } catch {
        // Ignore revoke errors
      }
      this._mseObjectUrl = '';
    }
  }

  async _playDirectSrc(streamUrl, autoplay, myLoadSeq) {
    this._switching = true;
    try {
      this.audio.pause();
      if (this.audio.src === streamUrl) {
        this.audio.load();
      } else {
        this.audio.src = streamUrl;
      }
    } finally {
      this._switching = false;
    }

    if (autoplay) {
      try {
        await this.audio.play();
      } catch (err) {
        if (myLoadSeq === this._loadSeq && err.name !== 'AbortError') {
          this.dispatchEvent(new CustomEvent('autoplayblocked', { detail: err }));
        }
      }
    }
  }

  async _streamResponseViaMse(res, fallbackUrl, myLoadSeq) {
    let mime = res.headers.get('x-mymuse-codec-mime') || 'audio/mp4; codecs="mp4a.40.2"';
    if (!window.MediaSource.isTypeSupported(mime)) {
      mime = 'audio/mp4; codecs="mp4a.40.2"';
    }

    const ms = new window.MediaSource();
    const objUrl = URL.createObjectURL(ms);
    this._mediaSource = ms;
    this._mseObjectUrl = objUrl;

    const opened = new Promise((resolve, reject) => {
      ms.addEventListener('sourceopen', () => resolve(), { once: true });
      ms.addEventListener('error', () => reject(new Error('MediaSource open error')), { once: true });
    });

    this._switching = true;
    try {
      this.audio.pause();
      this.audio.src = objUrl;
    } finally {
      this._switching = false;
    }

    let appendedFirst = false;
    try {
      await opened;
      if (myLoadSeq !== this._loadSeq || this._mediaSource !== ms) return;

      const sb = ms.addSourceBuffer(mime);
      this._sourceBuffer = sb;

      const waitIdle = () =>
        sb.updating
          ? new Promise((resolve) => sb.addEventListener('updateend', resolve, { once: true }))
          : Promise.resolve();

      const reader = res.body.getReader();
      this._mseReader = reader;

      while (true) {
        const { done, value } = await reader.read();
        if (myLoadSeq !== this._loadSeq || this._mediaSource !== ms || ms.readyState !== 'open') {
          return;
        }
        if (done) break;
        if (!value || value.byteLength === 0) continue;

        await waitIdle();
        if (myLoadSeq !== this._loadSeq || this._mediaSource !== ms || ms.readyState !== 'open') {
          return;
        }
        sb.appendBuffer(value);
        await waitIdle();

        if (!appendedFirst) {
          appendedFirst = true;
          this._applyPendingSeek();
          this.dispatchEvent(new Event('ready'));
          if (this._wantPlay && myLoadSeq === this._loadSeq) {
            this.audio.play().catch((err) => {
              if (myLoadSeq === this._loadSeq && err.name !== 'AbortError') {
                this.dispatchEvent(new CustomEvent('autoplayblocked', { detail: err }));
              }
            });
          } else {
            this.dispatchEvent(new Event('paused'));
          }
        }
      }

      await waitIdle();
      if (myLoadSeq === this._loadSeq && this._mediaSource === ms && ms.readyState === 'open') {
        ms.endOfStream();
      }
      this._mseReader = null;
      this._mseAbort = null;
    } catch (err) {
      if (myLoadSeq !== this._loadSeq || err?.name === 'AbortError') return;
      this._teardownMse();
      if (!appendedFirst) {
        await this._playDirectSrc(fallbackUrl, true, myLoadSeq);
      } else {
        this.dispatchEvent(
          new CustomEvent('streamerror', {
            detail: { code: 2, track: this.currentTrack, loadSeq: myLoadSeq },
          })
        );
      }
    }
  }

  async load(track, streamUrl, { autoplay = true, startPosition = 0, deferLoad = false } = {}) {
    const myLoadSeq = ++this._loadSeq;
    this._teardownMse();
    this.currentTrack = track;
    this.pendingSeek = Number(startPosition) || 0;
    this._wantPlay = Boolean(autoplay);
    this._updateMediaMetadata(track);

    if (deferLoad && !autoplay) {
      this._switching = true;
      try {
        this.audio.pause();
        this._deferredUrl = streamUrl;
        this.audio.removeAttribute('src');
      } finally {
        this._switching = false;
      }
      this.dispatchEvent(new CustomEvent('time', { detail: this.getProgress() }));
      return;
    }

    this._deferredUrl = '';
    this.audio.preload = 'auto';

    if (autoplay) {
      this._ensureAudioGraph();
    }

    const wantsMse =
      autoplay &&
      this.pendingSeek <= 2 &&
      !streamUrl.includes('format=opus') &&
      this._supportsMseAac();

    if (!wantsMse) {
      await this._playDirectSrc(streamUrl, autoplay, myLoadSeq);
      return;
    }

    this.dispatchEvent(new Event('loading'));
    const ctrl = new AbortController();
    this._mseAbort = ctrl;

    try {
      const res = await fetch(this._withQueryParam(streamUrl, 'mse', '1'), {
        signal: ctrl.signal,
      });
      if (myLoadSeq !== this._loadSeq) return;

      if (res.status === 204 || !res.ok || res.headers.get('x-mymuse-mode') !== 'mse-fmp4' || !res.body) {
        if (this._mseAbort === ctrl) this._mseAbort = null;
        if (!res.ok && res.status !== 204) {
          this.dispatchEvent(
            new CustomEvent('streamerror', {
              detail: { code: 2, track: this.currentTrack, loadSeq: myLoadSeq },
            })
          );
          return;
        }
        await this._playDirectSrc(streamUrl, true, myLoadSeq);
        return;
      }

      await this._streamResponseViaMse(res, streamUrl, myLoadSeq);
    } catch (err) {
      if (myLoadSeq !== this._loadSeq || err?.name === 'AbortError') return;
      if (this._mseAbort === ctrl) this._mseAbort = null;
      await this._playDirectSrc(streamUrl, true, myLoadSeq);
    }
  }

  async play() {
    this._wantPlay = true;
    this._ensureAudioGraph();
    if (this._deferredUrl) {
      const url = this._deferredUrl;
      this._deferredUrl = '';
      await this.load(this.currentTrack, url, { autoplay: true, startPosition: this.pendingSeek });
      return;
    }
    try {
      await this.audio.play();
    } catch {
      // Ignore interruption errors on fast track switch
    }
  }

  pause() {
    this._wantPlay = false;
    const wasPaused = this.audio.paused;
    this.audio.pause();
    if (wasPaused && this._mseAbort) {
      this.dispatchEvent(new Event('paused'));
    }
  }

  async togglePlay() {
    if (this._mseAbort && this._wantPlay && this.audio.paused) {
      this.pause();
      return;
    }
    if (this.audio.paused) {
      await this.play();
    } else {
      this.pause();
    }
  }

  seekTo(seconds) {
    if (this.ctx?.state === 'suspended') {
      this.ctx.resume().catch(() => {});
    }
    const dur = this.getDuration();
    if (!dur) return;
    const target = Math.max(0, Math.min(dur, Number(seconds) || 0));

    if (this._deferredUrl || this.audio.readyState < 1) {
      this.pendingSeek = target;
      this.dispatchEvent(new CustomEvent('time', { detail: this.getProgress() }));
      return;
    }

    this.pendingSeek = 0;
    this.audio.currentTime = target;
    this._updatePositionState();
    this.dispatchEvent(new CustomEvent('time', { detail: this.getProgress() }));
  }

  seekBy(deltaSeconds) {
    const base = this._deferredUrl ? this.pendingSeek : (this.audio.currentTime || 0);
    this.seekTo(base + deltaSeconds);
  }

  getDuration() {
    const rawDur = this.audio.duration;
    const expectedDur = this.currentTrack?.durationSeconds || 0;
    if (Number.isFinite(rawDur) && rawDur > 0) {
      if (expectedDur > 15 && rawDur > expectedDur * 1.45) {
        return expectedDur;
      }
      return rawDur;
    }
    return expectedDur;
  }

  getProgress() {
    const current = this._deferredUrl ? this.pendingSeek : (this.audio.currentTime || 0);
    const duration = this.getDuration();
    let bufferedEnd = 0;

    try {
      const b = this.audio.buffered;
      for (let i = 0; i < b.length; i += 1) {
        if (current >= b.start(i) && current <= b.end(i)) {
          bufferedEnd = b.end(i);
          break;
        }
        bufferedEnd = Math.max(bufferedEnd, b.end(i));
      }
    } catch {
      bufferedEnd = 0;
    }

    return {
      current,
      duration,
      ratio: duration > 0 ? Math.min(1, current / duration) : 0,
      bufferedRatio: duration > 0 ? Math.min(1, bufferedEnd / duration) : 0,
      paused: this.audio.paused,
    };
  }

  getFrequencyData(targetArray) {
    if (!this.analyser) return false;
    this.analyser.getByteFrequencyData(targetArray);
    return true;
  }

  registerMediaHandlers({ onNext, onPrev, onPlay, onPause }) {
    if (!('mediaSession' in navigator)) return;
    const ms = navigator.mediaSession;
    ms.setActionHandler('play', () => (onPlay ? onPlay() : this.play()));
    ms.setActionHandler('pause', () => (onPause ? onPause() : this.pause()));
    ms.setActionHandler('previoustrack', () => onPrev?.());
    ms.setActionHandler('nexttrack', () => onNext?.());
    ms.setActionHandler('seekbackward', (details) => this.seekBy(-(details?.seekOffset || 10)));
    ms.setActionHandler('seekforward', (details) => this.seekBy(details?.seekOffset || 10));
    ms.setActionHandler('seekto', (details) => {
      if (typeof details?.seekTime === 'number') this.seekTo(details.seekTime);
    });
  }

  _updateMediaMetadata(track) {
    if (!('mediaSession' in navigator) || !track) return;
    const artUrl = track.highResThumbnail || track.thumbnail;
    navigator.mediaSession.metadata = new MediaMetadata({
      title: track.title || 'MyMuse',
      artist: track.artist || 'MyMuse',
      album: track.album || 'MyMuse',
      artwork: artUrl
        ? [
            { src: artUrl, sizes: '226x226', type: 'image/jpeg' },
            { src: artUrl, sizes: '544x544', type: 'image/jpeg' },
          ]
        : [],
    });
  }

  _updateMediaSessionState(state) {
    if ('mediaSession' in navigator) {
      navigator.mediaSession.playbackState = state;
    }
  }

  _updatePositionState() {
    if (!('mediaSession' in navigator) || typeof navigator.mediaSession.setPositionState !== 'function') return;
    const dur = this.audio.duration;
    if (!Number.isFinite(dur) || dur <= 0) return;
    try {
      navigator.mediaSession.setPositionState({
        duration: dur,
        playbackRate: this.audio.playbackRate || 1,
        position: Math.min(dur, this.audio.currentTime || 0),
      });
    } catch {
      // Ignore position state edge cases
    }
  }
}
