const EQ_PRESETS = {
  flat: { preamp: 0, gains: [0, 0, 0, 0, 0] },
  bass: { preamp: -3.5, gains: [8.5, 4.5, -2, -1, 0.5] },
  vocal: { preamp: -2, gains: [-3.5, 1.5, 5.5, 5, -1.5] },
  clarity: { preamp: -2.5, gains: [-2, -3.5, 1.5, 5.5, 7.5] },
  night: { preamp: 0.5, gains: [3, 2.5, -1.5, -3.5, -7.5] },
};

const EQ_BANDS = [
  { freq: 95, type: 'lowshelf' },
  { freq: 260, type: 'peaking', Q: 0.9 },
  { freq: 1000, type: 'peaking', Q: 0.85 },
  { freq: 3400, type: 'peaking', Q: 0.95 },
  { freq: 8500, type: 'highshelf' },
];

const NORMALIZE_TARGET_RMS = 0.1585; // ~ -16 dBFS target RMS loudness
const NORMALIZE_SILENCE_RMS = 0.004; // ~ -48 dBFS noise floor gate
const NORMALIZE_MIN_GAIN = 0.42;
const NORMALIZE_MAX_GAIN = 2.8;

export class AudioEngine extends EventTarget {
  constructor() {
    super();
    this.audio = new Audio();
    this.audio.preload = 'auto';
    this.audio.crossOrigin = 'anonymous';

    this.ctx = null;
    this.source = null;
    this.eqPreGain = null;
    this.filters = [];
    this.normalizeGain = null;
    this.limiter = null;
    this.masterGain = null;
    this.meterAnalyser = null;
    this.meterSink = null;
    this.meterBuffer = null;
    this.analyser = null;
    this.eqPreset = 'flat';
    this.normalize = false;
    this._volume = 0.85;
    this._muted = false;
    this._normGain = 1;
    this._normRms = 0;
    this._normSamples = 0;
    this._normTimer = null;
    this.currentTrack = null;
    this.pendingSeek = 0;
    this._deferredUrl = '';
    this._currentStreamUrl = '';
    this._loadSeq = 0;
    this._activeMediaSeq = 0;
    this._errorEmittedSeq = 0;
    this._switching = false;
    this._wantPlay = false;
    this._mseAbort = null;
    this._mseReader = null;
    this._mediaSource = null;
    this._sourceBuffer = null;
    this._mseObjectUrl = '';
    this._mseActive = false;
    this._mseSeekable = false;
    this._mseSeekStart = null;
    this._mseWakePacer = null;
    this.pcmNode = null;
    this._pcmWorkletPromise = null;
    this._pcmWorkletFailed = false;
    this._pcmActive = false;
    this._pcmReady = false;
    this._pcmPaused = true;
    this._pcmEnded = false;
    this._pcmError = false;
    this._pcmGen = 0;
    this._pcmAbort = null;
    this._pcmReader = null;
    this._pcmSampleRate = 48000;
    this._pcmBaseTime = 0;
    this._pcmPlayedFrames = 0;
    this._pcmQueuedFrames = 0;
    this._pcmCurrentTime = 0;
    this._pcmBufferedEnd = 0;
    this._pcmDuration = 0;
    this._pcmSeekable = false;
    this._pcmBuffering = false;
    this._pcmWakePacer = null;
    this._webaudioBypassed = false;

    this._bindEvents();
  }

  hasError() {
    return this._pcmError || Boolean(this.audio.error || this.audio.networkState === 3);
  }

  isLoaded() {
    return (this._pcmActive || Boolean(this.audio.src)) && !this._deferredUrl;
  }

  isPaused() {
    if (this._pcmActive) {
      return this._pcmPaused;
    }
    if (this._pcmAbort) {
      return !this._wantPlay;
    }
    return Boolean(this.audio.paused);
  }

  getCurrentTime() {
    if (this._pcmActive) {
      return this._pcmCurrentTime;
    }
    return this.audio.currentTime || 0;
  }

  getReadyState() {
    if (this._pcmActive) {
      return this._pcmReady ? 4 : 0;
    }
    return this.audio.readyState ?? 0;
  }

  notifyZeroSignalDuringMse() {
    if (!this._mseActive || this._pcmActive || this._webaudioBypassed) return;
    if (this.ctx?.state !== 'running') return;
    this._webaudioBypassed = true;
    this._applyMasterGain(true);
  }

  clearZeroSignalBypass() {
    if (!this._webaudioBypassed) return;
    this._webaudioBypassed = false;
    this._applyMasterGain(true);
  }

  _isEventForActiveMedia() {
    return (
      !this._switching &&
      this._activeMediaSeq !== 0 &&
      this._activeMediaSeq === this._loadSeq &&
      Boolean(this.currentTrack) &&
      Boolean(this.audio.getAttribute('src'))
    );
  }

  _emitStreamError(code, track, loadSeq) {
    if (!loadSeq || loadSeq !== this._loadSeq) return;
    if (this._errorEmittedSeq === loadSeq) return;
    this._errorEmittedSeq = loadSeq;
    this.dispatchEvent(
      new CustomEvent('streamerror', {
        detail: { code, track, loadSeq },
      })
    );
  }

  _clearAudioElement() {
    this._switching = true;
    this._activeMediaSeq = 0;
    try {
      this.audio.pause();
      if (typeof this.audio.removeAttribute === 'function') {
        this.audio.removeAttribute('src');
      } else {
        this.audio.src = '';
      }
    } catch {
      // Ignore element reset edge cases
    } finally {
      this._switching = false;
    }
  }

  _applyPendingSeek() {
    const a = this.audio;
    if (a.readyState < 1) return;
    if (this._mseSeekStart !== null && Number.isFinite(this._mseSeekStart)) {
      const sb = this._sourceBuffer;
      if (!sb || sb.buffered.length === 0) return;
      const bufStart = sb.buffered.start(0);
      const bufEnd = sb.buffered.end(sb.buffered.length - 1);
      const desired = this.pendingSeek > 0 ? this.pendingSeek : this._mseSeekStart;
      const target = Math.max(bufStart, Math.min(desired, Math.max(bufStart, bufEnd - 0.05)));
      try {
        a.currentTime = target;
        this.pendingSeek = 0;
        this._mseSeekStart = null;
        this._updatePositionState();
        this.dispatchEvent(new CustomEvent('time', { detail: this.getProgress() }));
      } catch {
        // Retry once media metadata enables seeking
      }
      return;
    }

    if (this.pendingSeek > 0 && Number.isFinite(a.duration) && this.pendingSeek < a.duration - 0.5) {
      const b = a.buffered;
      let canSeekNow = !this._mseActive;
      if (this._mseActive && b) {
        for (let i = 0; i < b.length; i += 1) {
          if (this.pendingSeek >= b.start(i) && this.pendingSeek <= b.end(i)) {
            canSeekNow = true;
            break;
          }
        }
      }
      if (!canSeekNow) return;
      const target = this.pendingSeek;
      try {
        a.currentTime = target;
        this.pendingSeek = 0;
        this._updatePositionState();
        this.dispatchEvent(new CustomEvent('time', { detail: this.getProgress() }));
      } catch {
        // Retry once media metadata enables seeking
      }
    }
  }

  _bindEvents() {
    const a = this.audio;

    a.addEventListener('loadstart', () => {
      if (!this._isEventForActiveMedia()) return;
      this.dispatchEvent(new Event('loading'));
    });
    a.addEventListener('waiting', () => {
      if (!this._isEventForActiveMedia()) return;
      this.dispatchEvent(new Event('buffering'));
    });
    a.addEventListener('seeking', () => {
      if (!this._isEventForActiveMedia()) return;
      this.dispatchEvent(new Event('seeking'));
    });
    a.addEventListener('seeked', () => {
      if (!this._isEventForActiveMedia()) return;
      this._updatePositionState();
      this.dispatchEvent(new Event('seeked'));
      this.dispatchEvent(new CustomEvent('time', { detail: this.getProgress() }));
    });
    a.addEventListener('canplay', () => {
      if (!this._isEventForActiveMedia()) return;
      this._applyPendingSeek();
      this.dispatchEvent(new Event('ready'));
    });

    a.addEventListener('playing', () => {
      if (!this._isEventForActiveMedia()) return;
      this.resumeAudioGraph();
      this._updateMediaSessionState('playing');
      this._startNormalizeMeter();
      this.dispatchEvent(new Event('playing'));
    });

    a.addEventListener('pause', () => {
      if (!this._isEventForActiveMedia()) return;
      this._updateMediaSessionState('paused');
      this._stopNormalizeMeter();
      this.dispatchEvent(new Event('paused'));
    });

    a.addEventListener('ended', () => {
      if (!this._isEventForActiveMedia()) return;
      this._stopNormalizeMeter();
      this.dispatchEvent(new Event('ended'));
    });

    a.addEventListener('timeupdate', () => {
      if (!this._isEventForActiveMedia() || a.readyState < 1) return;
      this._wakeMsePacer();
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
      if (!this._isEventForActiveMedia()) return;
      this.dispatchEvent(new CustomEvent('buffer', { detail: this.getProgress() }));
    });

    a.addEventListener('loadedmetadata', () => {
      if (!this._isEventForActiveMedia()) return;
      this._applyPendingSeek();
      this._updatePositionState();
      this.dispatchEvent(new CustomEvent('time', { detail: this.getProgress() }));
    });

    a.addEventListener('error', () => {
      if (!this._isEventForActiveMedia() || !a.error) return;
      const code = a.error.code || 0;
      if (code === 1) return;
      this._emitStreamError(code, this.currentTrack, this._loadSeq);
    });
  }

  _dbToGain(db) {
    return Math.pow(10, (Number(db) || 0) / 20);
  }

  _setAudioParam(param, value, timeConstant = 0.025, immediate = false) {
    if (!param) return;
    if (immediate || !this.ctx || this.ctx.state !== 'running') {
      try {
        if (this.ctx) param.cancelScheduledValues(this.ctx.currentTime);
      } catch {
        // Ignore when context is not ready
      }
      param.value = value;
      return;
    }
    try {
      const now = this.ctx.currentTime;
      param.cancelScheduledValues(now);
      param.setValueAtTime(param.value, now);
      param.setTargetAtTime(value, now, timeConstant);
    } catch {
      param.value = value;
    }
  }

  resumeAudioGraph() {
    if (!this.ctx && !this._deferredUrl) {
      this._ensureAudioGraph();
    }
    if (this.ctx?.state === 'suspended') {
      this.ctx.resume().catch(() => {});
    }
  }

  _ensureAudioGraph() {
    if (this.ctx) {
      if (this.ctx.state === 'suspended') {
        this.ctx.resume().catch(() => {});
      }
      if (this.normalize && !this.isPaused()) {
        this._startNormalizeMeter();
      }
      return;
    }

    const AudioCtx = window.AudioContext || window.webkitAudioContext;
    if (!AudioCtx) return;

    let ctx = null;
    try {
      ctx = new AudioCtx();
      if (ctx.state === 'suspended') {
        ctx.resume().catch(() => {});
      }

      const source = ctx.createMediaElementSource(this.audio);
      const eqPreGain = ctx.createGain();
      const filters = EQ_BANDS.map((band) => {
        const node = ctx.createBiquadFilter();
        node.type = band.type;
        node.frequency.value = band.freq;
        if (band.Q) node.Q.value = band.Q;
        node.gain.value = 0;
        return node;
      });

      const normalizeGain = ctx.createGain();
      normalizeGain.gain.value = 1;

      const limiter = ctx.createDynamicsCompressor();
      const masterGain = ctx.createGain();

      const meterAnalyser = ctx.createAnalyser();
      meterAnalyser.fftSize = 1024;
      meterAnalyser.smoothingTimeConstant = 0;
      const meterSink = ctx.createGain();
      meterSink.gain.value = 0;

      const analyser = ctx.createAnalyser();
      analyser.fftSize = 128;
      analyser.smoothingTimeConstant = 0.82;

      // Keep raw pre-EQ RMS meter alive in WebKit via a zero-gain sink to destination
      source.connect(meterAnalyser);
      meterAnalyser.connect(meterSink);
      meterSink.connect(ctx.destination);

      let tail = source;
      tail.connect(eqPreGain);
      tail = eqPreGain;
      for (const f of filters) {
        tail.connect(f);
        tail = f;
      }
      tail.connect(normalizeGain);
      normalizeGain.connect(limiter);
      limiter.connect(masterGain);
      masterGain.connect(analyser);
      analyser.connect(ctx.destination);

      this.ctx = ctx;
      this.source = source;
      this.eqPreGain = eqPreGain;
      this.filters = filters;
      this.normalizeGain = normalizeGain;
      this.limiter = limiter;
      this.masterGain = masterGain;
      this.meterAnalyser = meterAnalyser;
      this.meterSink = meterSink;
      this.meterBuffer = new Float32Array(meterAnalyser.fftSize);
      this.analyser = analyser;

      // Hold element volume at unity so meterAnalyser measures unscaled track loudness
      this.audio.volume = 1;
      this.audio.muted = false;

      this._applyMasterGain(true);
      this._applyEqGains(true);
      this._applyNormalizeParams(true);
      if (this.normalize && !this.isPaused()) {
        this._startNormalizeMeter();
      }
    } catch (err) {
      console.warn('WebAudio DSP initialization failed, falling back to native audio:', err);
      try {
        ctx?.close?.();
      } catch {
        // Ignore close errors
      }
      this.ctx = null;
      this.source = null;
      this.eqPreGain = null;
      this.filters = [];
      this.normalizeGain = null;
      this.limiter = null;
      this.masterGain = null;
      this.meterAnalyser = null;
      this.meterSink = null;
      this.meterBuffer = null;
      this.analyser = null;
      this._applyMasterGain(true);
    }
  }

  _applyMasterGain(immediate = false) {
    const target = this._muted ? 0 : this._volume;
    if (this.masterGain && this.ctx && !this._webaudioBypassed) {
      this.audio.volume = 1;
      this.audio.muted = false;
      this._setAudioParam(this.masterGain.gain, target, 0.015, immediate);
    } else {
      if (this.masterGain && this.ctx) {
        this._setAudioParam(this.masterGain.gain, target, 0.015, immediate);
      }
      this.audio.volume = this._volume;
      this.audio.muted = this._muted;
    }
  }

  _applyEqGains(immediate = false) {
    const preset = EQ_PRESETS[this.eqPreset] || EQ_PRESETS.flat;
    this._setAudioParam(this.eqPreGain?.gain, this._dbToGain(preset.preamp), 0.025, immediate);
    this.filters.forEach((filter, idx) => {
      this._setAudioParam(filter.gain, preset.gains[idx] ?? 0, 0.025, immediate);
    });
  }

  _applyNormalizeParams(immediate = false) {
    if (this.limiter) {
      if (this.normalize) {
        this._setAudioParam(this.limiter.threshold, -3, 0.03, immediate);
        this._setAudioParam(this.limiter.knee, 8, 0.03, immediate);
        this._setAudioParam(this.limiter.ratio, 10, 0.03, immediate);
        this._setAudioParam(this.limiter.attack, 0.003, 0.03, immediate);
        this._setAudioParam(this.limiter.release, 0.14, 0.03, immediate);
      } else {
        // Protective ceiling guard only when Sound Check is disabled
        this._setAudioParam(this.limiter.threshold, -1, 0.03, immediate);
        this._setAudioParam(this.limiter.knee, 3, 0.03, immediate);
        this._setAudioParam(this.limiter.ratio, 12, 0.03, immediate);
        this._setAudioParam(this.limiter.attack, 0.002, 0.03, immediate);
        this._setAudioParam(this.limiter.release, 0.1, 0.03, immediate);
      }
    }

    if (this.normalizeGain) {
      const targetGain = this.normalize ? this._normGain : 1;
      this._setAudioParam(this.normalizeGain.gain, targetGain, 0.08, immediate);
    }
  }

  _resetNormalizeMeter() {
    this._normGain = 1;
    this._normRms = 0;
    this._normSamples = 0;
    if (this.normalizeGain) {
      this._setAudioParam(this.normalizeGain.gain, 1, 0.04, true);
    }
  }

  _tickNormalizeMeter() {
    if (!this.normalize || !this.meterAnalyser || !this.meterBuffer || !this.normalizeGain) return;
    if (this.isPaused() || this.ctx?.state !== 'running') return;

    this.meterAnalyser.getFloatTimeDomainData(this.meterBuffer);
    let sumSq = 0;
    const len = this.meterBuffer.length;
    for (let i = 0; i < len; i += 1) {
      const s = this.meterBuffer[i];
      sumSq += s * s;
    }
    const rms = Math.sqrt(sumSq / len);
    if (!Number.isFinite(rms) || rms < NORMALIZE_SILENCE_RMS) return;

    this._normSamples += 1;
    let alpha = 0.08;
    if (this._normSamples <= 5) {
      alpha = 0.42;
    } else if (rms > this._normRms * 1.15) {
      alpha = 0.25;
    }

    this._normRms = this._normRms > 0 ? this._normRms + (rms - this._normRms) * alpha : rms;
    const desired = Math.max(
      NORMALIZE_MIN_GAIN,
      Math.min(NORMALIZE_MAX_GAIN, NORMALIZE_TARGET_RMS / Math.max(NORMALIZE_SILENCE_RMS, this._normRms))
    );
    this._normGain = desired;
    const smoothTau = this._normSamples <= 5 ? 0.12 : 0.22;
    this._setAudioParam(this.normalizeGain.gain, desired, smoothTau, false);
  }

  _startNormalizeMeter() {
    if (!this.normalize || this._normTimer || !this.meterAnalyser) return;
    this._normTimer = setInterval(() => this._tickNormalizeMeter(), 150);
    this._tickNormalizeMeter();
  }

  _stopNormalizeMeter() {
    if (this._normTimer) {
      clearInterval(this._normTimer);
      this._normTimer = null;
    }
  }

  setEqPreset(preset) {
    this.eqPreset = EQ_PRESETS[preset] ? preset : 'flat';
    if (!this.ctx && this.isLoaded()) {
      this._ensureAudioGraph();
    } else if (this.ctx?.state === 'suspended') {
      this.ctx.resume().catch(() => {});
    }
    this._applyEqGains();
  }

  setNormalize(enabled) {
    this.normalize = Boolean(enabled);
    if (!this.ctx && this.isLoaded()) {
      this._ensureAudioGraph();
    } else if (this.ctx?.state === 'suspended') {
      this.ctx.resume().catch(() => {});
    }
    this._applyNormalizeParams();
    if (this.normalize && !this.isPaused()) {
      this._startNormalizeMeter();
    } else {
      this._stopNormalizeMeter();
    }
  }

  setVolume(val) {
    const clamped = Math.max(0, Math.min(1, Number(val)));
    this._volume = clamped;
    this._applyMasterGain();
  }

  setMuted(muted) {
    this._muted = Boolean(muted);
    this._applyMasterGain();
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

  _wakeMsePacer() {
    if (this._mseWakePacer) {
      const fn = this._mseWakePacer;
      this._mseWakePacer = null;
      fn();
    }
  }

  _getBufferedAhead() {
    const cur = this.audio.currentTime || 0;
    try {
      const b = this.audio.buffered;
      for (let i = 0; i < b.length; i += 1) {
        if (cur >= b.start(i) - 0.5 && cur <= b.end(i)) {
          return Math.max(0, b.end(i) - cur);
        }
      }
      if (b.length > 0 && cur < b.start(0)) {
        return Math.max(0, b.end(0) - b.start(0));
      }
    } catch {
      // Ignore buffered read errors
    }
    return 0;
  }

  _isSeekTargetBuffered(target) {
    try {
      const b = this.audio.buffered;
      for (let i = 0; i < b.length; i += 1) {
        if (target >= b.start(i) && target <= b.end(i)) {
          return true;
        }
      }
    } catch {
      // Ignore buffered read errors
    }
    return false;
  }

  async _waitForMseBufferSpace(myLoadSeq, ms) {
    while (
      myLoadSeq === this._loadSeq &&
      this._mediaSource === ms &&
      ms.readyState === 'open' &&
      this._getBufferedAhead() > 120
    ) {
      await new Promise((resolve) => {
        let timer = null;
        const done = () => {
          if (timer) {
            clearTimeout(timer);
            timer = null;
          }
          if (this._mseWakePacer === done) this._mseWakePacer = null;
          resolve();
        };
        this._mseWakePacer = done;
        timer = setTimeout(done, 1000);
      });
    }
  }

  _teardownMse() {
    this._mseActive = false;
    this._mseSeekable = false;
    this._mseSeekStart = null;
    this._wakeMsePacer();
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
    if (myLoadSeq !== this._loadSeq) return;
    const directUrl = this._withQueryParam(streamUrl, 's', String(myLoadSeq));
    this._switching = true;
    this._activeMediaSeq = myLoadSeq;
    try {
      this.audio.pause();
      if (this.audio.src === directUrl) {
        if (typeof this.audio.load === 'function') this.audio.load();
      } else {
        this.audio.src = directUrl;
      }
    } finally {
      this._switching = false;
    }

    if (autoplay && this._wantPlay && myLoadSeq === this._loadSeq) {
      try {
        await this.audio.play();
      } catch (err) {
        if (myLoadSeq === this._loadSeq && err?.name === 'NotAllowedError') {
          this.dispatchEvent(new CustomEvent('autoplayblocked', { detail: err }));
        }
      }
    }
  }

  _streamResponseViaMse(res, fallbackUrl, myLoadSeq, { allowFallback = true } = {}) {
    let mime = res.headers.get('x-mymuse-codec-mime') || 'audio/mp4; codecs="mp4a.40.2"';
    if (!window.MediaSource.isTypeSupported(mime)) {
      mime = 'audio/mp4; codecs="mp4a.40.2"';
    }
    const seekable = res.headers.get('x-mymuse-seekable') === '1';
    const seekApplied = res.headers.get('x-mymuse-seek-applied') === '1';
    const seekStartRaw = res.headers.get('x-mymuse-seek-start');
    const seekStartVal = seekApplied && seekStartRaw !== null ? Number(seekStartRaw) : null;

    if (!seekApplied && ((!seekable && this.pendingSeek > 15) || this.pendingSeek > 110)) {
      this.pendingSeek = 0;
    }

    const ms = new window.MediaSource();
    const objUrl = URL.createObjectURL(ms);
    this._mediaSource = ms;
    this._mseObjectUrl = objUrl;
    this._mseActive = true;
    this._mseSeekable = seekable;
    this._mseSeekStart = Number.isFinite(seekStartVal) ? seekStartVal : null;

    const opened = new Promise((resolve, reject) => {
      ms.addEventListener('sourceopen', () => resolve(), { once: true });
      ms.addEventListener('error', () => reject(new Error('MediaSource open error')), { once: true });
      ms.addEventListener('sourceclose', () => reject(new Error('MediaSource closed')), { once: true });
    });

    this._switching = true;
    this._activeMediaSeq = myLoadSeq;
    try {
      this.audio.pause();
      this.audio.src = objUrl;
    } finally {
      this._switching = false;
    }

    return new Promise((resolveInitial, rejectInitial) => {
      let settledInitial = false;
      const finishInitial = () => {
        if (!settledInitial) {
          settledInitial = true;
          resolveInitial();
        }
      };
      const failInitial = (err) => {
        if (!settledInitial) {
          settledInitial = true;
          rejectInitial(err);
        }
      };

      (async () => {
        let appendedFirst = false;
        try {
          await opened;
          if (myLoadSeq !== this._loadSeq || this._mediaSource !== ms) return;

          const sb = ms.addSourceBuffer(mime);
          this._sourceBuffer = sb;

          const waitIdle = () => {
            if (!sb.updating) return Promise.resolve();
            return new Promise((resolve) => {
              const done = () => {
                sb.removeEventListener('updateend', done);
                sb.removeEventListener('error', done);
                sb.removeEventListener('abort', done);
                resolve();
              };
              sb.addEventListener('updateend', done, { once: true });
              sb.addEventListener('error', done, { once: true });
              sb.addEventListener('abort', done, { once: true });
            });
          };

          const evictPlayed = async (keepTailSeconds) => {
            const cur = this.audio.currentTime || 0;
            if (sb.buffered.length === 0 || cur <= keepTailSeconds + 5) return false;
            const removeEnd = cur - keepTailSeconds;
            const bufStart = sb.buffered.start(0);
            if (removeEnd <= bufStart + 1) return false;
            await waitIdle();
            if (myLoadSeq !== this._loadSeq || this._mediaSource !== ms || ms.readyState !== 'open') return false;
            sb.remove(0, removeEnd);
            await waitIdle();
            return true;
          };

          const reader = res.body.getReader();
          this._mseReader = reader;

          while (true) {
            if (appendedFirst) {
              await this._waitForMseBufferSpace(myLoadSeq, ms);
            }
            if (myLoadSeq !== this._loadSeq || this._mediaSource !== ms || ms.readyState !== 'open') {
              return;
            }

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

            // For long tracks (> 25 min), proactively slide buffer window to keep WebKit MSE RAM compact
            if (this.getDuration() > 1500 && sb.buffered.length > 0) {
              const cur = this.audio.currentTime || 0;
              if (cur - sb.buffered.start(0) > 180) {
                try {
                  await evictPlayed(60);
                } catch {
                  // Ignore proactive eviction failures
                }
              }
            }

            if (myLoadSeq !== this._loadSeq || this._mediaSource !== ms || ms.readyState !== 'open') {
              return;
            }

            try {
              sb.appendBuffer(value);
              await waitIdle();
            } catch (appendErr) {
              if (appendErr?.name === 'QuotaExceededError') {
                const evicted = await evictPlayed(15).catch(() => false);
                if (!evicted || myLoadSeq !== this._loadSeq || this._mediaSource !== ms || ms.readyState !== 'open') {
                  throw appendErr;
                }
                sb.appendBuffer(value);
                await waitIdle();
              } else {
                throw appendErr;
              }
            }

            if (myLoadSeq !== this._loadSeq || this._mediaSource !== ms) return;

            if (!appendedFirst && sb.buffered.length > 0) {
              appendedFirst = true;
              this._applyPendingSeek();
              this.dispatchEvent(new Event('ready'));
              if (this._wantPlay && myLoadSeq === this._loadSeq) {
                this.audio.play().catch((err) => {
                  if (myLoadSeq === this._loadSeq && err?.name === 'NotAllowedError') {
                    this.dispatchEvent(new CustomEvent('autoplayblocked', { detail: err }));
                  }
                });
              } else {
                this.dispatchEvent(new Event('paused'));
              }
              finishInitial();
            }
          }

          await waitIdle();
          if (myLoadSeq === this._loadSeq && this._mediaSource === ms && ms.readyState === 'open') {
            ms.endOfStream();
          }
          if (!appendedFirst && myLoadSeq === this._loadSeq) {
            throw new Error('Empty MSE stream');
          }
          this._mseReader = null;
          this._mseAbort = null;
        } catch (err) {
          if (myLoadSeq !== this._loadSeq || err?.name === 'AbortError') return;
          this._clearAudioElement();
          this._teardownMse();
          if (!appendedFirst) {
            if (!allowFallback) {
              failInitial(err);
              return;
            }
            await this._playDirectSrc(fallbackUrl, this._wantPlay, myLoadSeq);
          } else {
            this._emitStreamError(2, this.currentTrack, myLoadSeq);
          }
        } finally {
          finishInitial();
        }
      })().catch(() => finishInitial());
    });
  }

  _isAppleWebKit() {
    if (typeof navigator === 'undefined') return false;
    const ua = navigator.userAgent || '';
    const isWebKit = /AppleWebKit/i.test(ua);
    const isOtherEngine = /Chrome|Chromium|Edg|Firefox|OPR/i.test(ua);
    return isWebKit && !isOtherEngine;
  }

  _supportsPcmWorklet() {
    return (
      !this._pcmWorkletFailed &&
      typeof window !== 'undefined' &&
      typeof window.AudioWorkletNode === 'function' &&
      this._isAppleWebKit()
    );
  }

  _wakePcmPacer() {
    if (this._pcmWakePacer) {
      const fn = this._pcmWakePacer;
      this._pcmWakePacer = null;
      fn();
    }
  }

  async _waitForPcmBufferSpace(myLoadSeq, myGen) {
    while (
      myLoadSeq === this._loadSeq &&
      this._pcmActive &&
      myGen === this._pcmGen &&
      this._pcmQueuedFrames / (this._pcmSampleRate || 48000) > 25
    ) {
      await new Promise((resolve) => {
        let timer = null;
        const done = () => {
          if (timer) {
            clearTimeout(timer);
            timer = null;
          }
          if (this._pcmWakePacer === done) this._pcmWakePacer = null;
          resolve();
        };
        this._pcmWakePacer = done;
        timer = setTimeout(done, 1000);
      });
    }
  }

  _teardownPcm() {
    this._pcmActive = false;
    this._pcmReady = false;
    this._pcmPaused = true;
    this._pcmEnded = false;
    this._pcmError = false;
    this._pcmBuffering = false;
    this._pcmPlayedFrames = 0;
    this._pcmQueuedFrames = 0;
    this._pcmBaseTime = 0;
    this._pcmCurrentTime = 0;
    this._pcmBufferedEnd = 0;
    this._pcmDuration = 0;
    this._pcmSeekable = false;
    this._pcmGen += 1;
    this._wakePcmPacer();
    if (this._pcmAbort) {
      try {
        this._pcmAbort.abort();
      } catch {
        // Ignore abort errors
      }
      this._pcmAbort = null;
    }
    if (this._pcmReader) {
      try {
        this._pcmReader.cancel().catch(() => {});
      } catch {
        // Ignore cancel errors
      }
      this._pcmReader = null;
    }
    if (this.pcmNode?.port) {
      try {
        this.pcmNode.port.postMessage({ type: 'reset', gen: this._pcmGen, paused: true });
      } catch {
        // Ignore worklet reset errors
      }
    }
  }

  async _ensurePcmWorklet() {
    if (this.pcmNode) return true;
    if (
      this._pcmWorkletFailed ||
      !this.ctx?.audioWorklet ||
      typeof window === 'undefined' ||
      typeof window.AudioWorkletNode !== 'function'
    ) {
      return false;
    }
    try {
      if (!this._pcmWorkletPromise) {
        const modUrl = new URL('./pcmWorklet.js', import.meta.url).href;
        this._pcmWorkletPromise = this.ctx.audioWorklet.addModule(modUrl);
      }
      await this._pcmWorkletPromise;
      if (!this.ctx) return false;
      if (!this.pcmNode) {
        const node = new window.AudioWorkletNode(this.ctx, 'pcm-stream-proc', {
          numberOfInputs: 0,
          numberOfOutputs: 1,
          outputChannelCount: [2],
        });
        node.port.onmessage = (event) => this._handlePcmWorkletMessage(event.data);
        if (this.meterAnalyser) node.connect(this.meterAnalyser);
        if (this.eqPreGain) node.connect(this.eqPreGain);
        else if (this.masterGain) node.connect(this.masterGain);
        this.pcmNode = node;
      }
      return true;
    } catch (err) {
      console.warn('AudioWorklet initialization failed, falling back:', err);
      this._pcmWorkletFailed = true;
      this._pcmWorkletPromise = null;
      return false;
    }
  }

  _handlePcmWorkletMessage(msg) {
    if (!msg || msg.type !== 'status') return;
    if (!this._pcmActive || msg.gen !== this._pcmGen) return;

    this._pcmPlayedFrames = Number(msg.playedFrames) || 0;
    this._pcmQueuedFrames = Number(msg.queuedFrames) || 0;
    const sr = this._pcmSampleRate || 48000;
    this._pcmCurrentTime = this._pcmBaseTime + this._pcmPlayedFrames / sr;
    this._pcmBufferedEnd = this._pcmCurrentTime + this._pcmQueuedFrames / sr;

    if (this._pcmQueuedFrames / sr < 20) {
      this._wakePcmPacer();
    }

    if (!this._pcmReady && msg.started) {
      this._pcmReady = true;
      this.dispatchEvent(new Event('ready'));
      if (this._wantPlay && !this._pcmPaused) {
        this._updateMediaSessionState('playing');
        this._startNormalizeMeter();
        this.dispatchEvent(new Event('playing'));
      } else {
        this.dispatchEvent(new Event('paused'));
      }
    }

    const isBuffering = Boolean(msg.buffering) && !this._pcmPaused;
    if (isBuffering !== this._pcmBuffering) {
      this._pcmBuffering = isBuffering;
      if (this._pcmReady) {
        this.dispatchEvent(new Event(isBuffering ? 'buffering' : 'playing'));
      }
    }

    this._updatePositionState();
    this.dispatchEvent(new CustomEvent('time', { detail: this.getProgress() }));
    this.dispatchEvent(new CustomEvent('buffer', { detail: this.getProgress() }));

    if (msg.ended && !this._pcmEnded) {
      this._pcmEnded = true;
      this._pcmPaused = true;
      this._stopNormalizeMeter();
      this._updateMediaSessionState('paused');
      this.dispatchEvent(new Event('ended'));
    }
  }

  _streamResponseViaPcm(res, fallbackUrl, myLoadSeq, { allowFallback = true } = {}) {
    if (!this.pcmNode) {
      return Promise.reject(new Error('AudioWorklet node unavailable'));
    }
    const sampleRate = Math.max(
      8000,
      Math.min(
        192000,
        Number(res.headers.get('x-mymuse-pcm-rate')) || this.ctx?.sampleRate || 48000
      )
    );
    const seekable = res.headers.get('x-mymuse-seekable') === '1';
    const seekApplied = res.headers.get('x-mymuse-seek-applied') === '1';
    const seekStartRaw = res.headers.get('x-mymuse-seek-start');
    const seekStartVal = seekApplied && seekStartRaw !== null ? Number(seekStartRaw) : null;
    const durHeader = Number(res.headers.get('x-mymuse-duration') || 0);

    const desiredSeek = this.pendingSeek > 0 ? this.pendingSeek : 0;
    if (!seekApplied && ((!seekable && desiredSeek > 15) || desiredSeek > 110)) {
      this.pendingSeek = 0;
    }

    let baseTime = seekApplied && Number.isFinite(seekStartVal) ? seekStartVal : 0;
    let framesToSkip = 0;
    if (seekApplied && Number.isFinite(seekStartVal) && desiredSeek > seekStartVal) {
      const delta = Math.min(15, desiredSeek - seekStartVal);
      if (delta > 0.1) {
        framesToSkip = Math.floor(delta * sampleRate);
      }
    }
    this.pendingSeek = 0;

    const myGen = ++this._pcmGen;
    this._pcmActive = true;
    this._pcmReady = false;
    this._pcmPaused = !this._wantPlay;
    this._pcmEnded = false;
    this._pcmError = false;
    this._pcmBuffering = false;
    this._pcmSampleRate = sampleRate;
    this._pcmBaseTime = baseTime;
    this._pcmPlayedFrames = 0;
    this._pcmQueuedFrames = 0;
    this._pcmCurrentTime = baseTime;
    this._pcmBufferedEnd = baseTime;
    this._pcmDuration = Number.isFinite(durHeader) && durHeader > 0 ? durHeader : 0;
    this._pcmSeekable = seekable;

    this.pcmNode.port.postMessage({
      type: 'reset',
      gen: myGen,
      paused: !this._wantPlay,
    });

    return new Promise((resolveInitial, rejectInitial) => {
      let settledInitial = false;
      const finishInitial = () => {
        if (!settledInitial) {
          settledInitial = true;
          resolveInitial();
        }
      };
      const failInitial = (err) => {
        if (!settledInitial) {
          settledInitial = true;
          rejectInitial(err);
        }
      };

      (async () => {
        let sentFirst = false;
        let residual = new Uint8Array(0);
        try {
          const reader = res.body.getReader();
          this._pcmReader = reader;

          while (true) {
            if (sentFirst) {
              await this._waitForPcmBufferSpace(myLoadSeq, myGen);
            }
            if (myLoadSeq !== this._loadSeq || !this._pcmActive || myGen !== this._pcmGen) {
              return;
            }

            const { done, value } = await reader.read();
            if (myLoadSeq !== this._loadSeq || !this._pcmActive || myGen !== this._pcmGen) {
              return;
            }
            if (done) break;
            if (!value || value.byteLength === 0) continue;

            let combined = value;
            if (residual.byteLength > 0) {
              const merged = new Uint8Array(residual.byteLength + value.byteLength);
              merged.set(residual, 0);
              merged.set(value, residual.byteLength);
              combined = merged;
            }

            const alignedLen = combined.byteLength & ~7;
            residual = alignedLen < combined.byteLength ? combined.slice(alignedLen) : new Uint8Array(0);
            if (alignedLen === 0) continue;

            let startOffset = 0;
            if (framesToSkip > 0) {
              const totalFrames = alignedLen >> 3;
              if (totalFrames <= framesToSkip) {
                framesToSkip -= totalFrames;
                baseTime += totalFrames / sampleRate;
                this._pcmBaseTime = baseTime;
                this._pcmCurrentTime = baseTime;
                continue;
              }
              startOffset = framesToSkip << 3;
              baseTime += framesToSkip / sampleRate;
              this._pcmBaseTime = baseTime;
              this._pcmCurrentTime = baseTime;
              framesToSkip = 0;
            }

            const outSlice = combined.slice(startOffset, alignedLen);
            const outFrames = outSlice.byteLength >> 3;
            if (outFrames <= 0) continue;

            this._pcmQueuedFrames += outFrames;
            this._pcmBufferedEnd = this._pcmCurrentTime + this._pcmQueuedFrames / sampleRate;
            const buf = outSlice.buffer;
            this.pcmNode.port.postMessage({ type: 'chunk', gen: myGen, buf }, [buf]);

            if (!sentFirst) {
              sentFirst = true;
              if (this.ctx?.state === 'suspended') {
                this.ctx.resume().catch(() => {});
              }
              if (!this._wantPlay || this._pcmPaused) {
                this._pcmReady = true;
                this.dispatchEvent(new Event('ready'));
                this.dispatchEvent(new Event('paused'));
              }
              finishInitial();
            }
          }

          if (myLoadSeq !== this._loadSeq || !this._pcmActive || myGen !== this._pcmGen) {
            return;
          }
          if (!sentFirst) {
            throw new Error('Empty PCM stream');
          }
          this.pcmNode.port.postMessage({ type: 'eof', gen: myGen });
          this._pcmReader = null;
          this._pcmAbort = null;
        } catch (err) {
          if (myLoadSeq !== this._loadSeq || err?.name === 'AbortError') return;
          this._teardownPcm();
          if (!sentFirst) {
            if (!allowFallback) {
              failInitial(err);
              return;
            }
            await this._playDirectSrc(fallbackUrl, this._wantPlay, myLoadSeq);
          } else {
            this._pcmError = true;
            this._emitStreamError(2, this.currentTrack, myLoadSeq);
          }
        } finally {
          finishInitial();
        }
      })().catch(() => finishInitial());
    });
  }

  async _startLiveFetch(streamUrl, myLoadSeq, seekSec = 0, { preferPcm = false } = {}) {
    let baseFetchUrl = preferPcm
      ? this._withQueryParam(
          this._withQueryParam(streamUrl, 'pcm', '1'),
          'sr',
          String(this.ctx?.sampleRate || 48000)
        )
      : this._withQueryParam(streamUrl, 'mse', '1');
    if (seekSec > 2) {
      baseFetchUrl = this._withQueryParam(baseFetchUrl, 'seek', String(Math.floor(seekSec)));
    }

    for (let attempt = 0; attempt < 2; attempt += 1) {
      if (myLoadSeq !== this._loadSeq) return;
      const ctrl = new AbortController();
      if (preferPcm) this._pcmAbort = ctrl;
      else this._mseAbort = ctrl;

      const seqToken = attempt === 0 ? String(myLoadSeq) : `${myLoadSeq}_${attempt}`;
      const fetchUrl = this._withQueryParam(baseFetchUrl, 'mse_seq', seqToken);

      try {
        const res = await fetch(fetchUrl, { signal: ctrl.signal, cache: 'no-store' });
        if (myLoadSeq !== this._loadSeq) {
          res.body?.cancel?.().catch(() => {});
          return;
        }

        const mode = res.headers.get('x-mymuse-mode');
        const isLiveStream = (mode === 'pcm-f32le' || mode === 'mse-fmp4') && Boolean(res.body);
        if (res.status === 204 || !res.ok || !isLiveStream) {
          res.body?.cancel?.().catch(() => {});
          if (this._pcmAbort === ctrl) this._pcmAbort = null;
          if (this._mseAbort === ctrl) this._mseAbort = null;
          if (!res.ok && res.status !== 204) {
            this._emitStreamError(2, this.currentTrack, myLoadSeq);
            return;
          }
          await this._playDirectSrc(streamUrl, this._wantPlay, myLoadSeq);
          return;
        }

        if (mode === 'pcm-f32le') {
          await this._streamResponseViaPcm(res, streamUrl, myLoadSeq, { allowFallback: attempt > 0 });
        } else {
          await this._streamResponseViaMse(res, streamUrl, myLoadSeq, { allowFallback: attempt > 0 });
        }
        return;
      } catch (err) {
        if (myLoadSeq !== this._loadSeq || err?.name === 'AbortError') return;
        if (this._pcmAbort === ctrl) this._pcmAbort = null;
        if (this._mseAbort === ctrl) this._mseAbort = null;
        if (attempt === 0) {
          continue;
        }
        await this._playDirectSrc(streamUrl, this._wantPlay, myLoadSeq);
      }
    }
  }

  async load(track, streamUrl, { autoplay = true, startPosition = 0, deferLoad = false } = {}) {
    const myLoadSeq = ++this._loadSeq;
    this._stopNormalizeMeter();
    this._clearAudioElement();
    this._teardownMse();
    this._teardownPcm();
    this._resetNormalizeMeter();
    this._webaudioBypassed = false;
    this._applyMasterGain(true);
    this.currentTrack = track;
    this.pendingSeek = Number(startPosition) || 0;
    this._wantPlay = Boolean(autoplay);
    this._currentStreamUrl = streamUrl;
    this._updateMediaMetadata(track);

    if (deferLoad && !autoplay) {
      this._deferredUrl = streamUrl;
      this.dispatchEvent(new CustomEvent('time', { detail: this.getProgress() }));
      return;
    }

    this._deferredUrl = '';
    this.audio.preload = 'auto';

    if (autoplay) {
      this._ensureAudioGraph();
    }

    const canPcm = autoplay && this._supportsPcmWorklet() && Boolean(this.ctx?.audioWorklet);
    if (canPcm) {
      const workletReady = await this._ensurePcmWorklet();
      if (myLoadSeq !== this._loadSeq) return;
      if (workletReady) {
        this.dispatchEvent(new Event('loading'));
        await this._startLiveFetch(streamUrl, myLoadSeq, this.pendingSeek, { preferPcm: true });
        return;
      }
    }

    const wantsMse =
      autoplay &&
      !streamUrl.includes('format=opus') &&
      this._supportsMseAac();

    if (!wantsMse) {
      await this._playDirectSrc(streamUrl, autoplay, myLoadSeq);
      return;
    }

    this.dispatchEvent(new Event('loading'));
    await this._startLiveFetch(streamUrl, myLoadSeq, this.pendingSeek, { preferPcm: false });
  }

  stop() {
    ++this._loadSeq;
    this._stopNormalizeMeter();
    this._clearAudioElement();
    this._teardownMse();
    this._teardownPcm();
    this._resetNormalizeMeter();
    this._webaudioBypassed = false;
    this._applyMasterGain(true);
    this.currentTrack = null;
    this.pendingSeek = 0;
    this._deferredUrl = '';
    this._currentStreamUrl = '';
    this._wantPlay = false;
  }

  async play() {
    this._wantPlay = true;
    this.resumeAudioGraph();
    if (this._deferredUrl) {
      const url = this._deferredUrl;
      this._deferredUrl = '';
      await this.load(this.currentTrack, url, { autoplay: true, startPosition: this.pendingSeek });
      return;
    }
    if (this._pcmActive) {
      if (this._pcmEnded) {
        this.seekTo(0);
        return;
      }
      this._pcmPaused = false;
      this.pcmNode?.port?.postMessage({ type: 'play', gen: this._pcmGen });
      if (this._pcmReady) {
        this._updateMediaSessionState('playing');
        this._startNormalizeMeter();
        this.dispatchEvent(new Event('playing'));
      }
      return;
    }
    if ((this._pcmAbort || this._mseAbort) && !this.audio.getAttribute('src')) {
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
    if (this._pcmActive) {
      this._pcmPaused = true;
      this.pcmNode?.port?.postMessage({ type: 'pause', gen: this._pcmGen });
      this._updateMediaSessionState('paused');
      this._stopNormalizeMeter();
      this.dispatchEvent(new Event('paused'));
      return;
    }
    const wasPaused = this.audio.paused;
    this.audio.pause();
    if (wasPaused && (this._mseAbort || this._pcmAbort)) {
      this.dispatchEvent(new Event('paused'));
    }
  }

  async togglePlay() {
    if ((this._mseAbort || this._pcmAbort) && this._wantPlay && this.isPaused()) {
      this.pause();
      return;
    }
    if (this.isPaused()) {
      await this.play();
    } else {
      this.pause();
    }
  }

  seekTo(seconds) {
    this.resumeAudioGraph();
    const dur = this.getDuration();
    if (!dur) return;
    const target = Math.max(0, Math.min(dur, Number(seconds) || 0));

    if (this._deferredUrl || this.getReadyState() < 1) {
      this.pendingSeek = target;
      this.dispatchEvent(new CustomEvent('time', { detail: this.getProgress() }));
      return;
    }

    if (this._pcmActive) {
      if ((this._pcmSeekable || target <= 1.5) && this._currentStreamUrl) {
        const keepPlay = this._wantPlay;
        const myLoadSeq = ++this._loadSeq;
        this._stopNormalizeMeter();
        this._clearAudioElement();
        this._teardownMse();
        this._teardownPcm();
        this._resetNormalizeMeter();
        this._wantPlay = keepPlay;
        this.pendingSeek = target;
        this._pcmCurrentTime = target;
        this.dispatchEvent(new Event('seeking'));
        this.dispatchEvent(new CustomEvent('time', { detail: this.getProgress() }));
        this._startLiveFetch(this._currentStreamUrl, myLoadSeq, target, { preferPcm: true });
      }
      return;
    }

    if (
      this._mseActive &&
      this._mseSeekable &&
      this._currentStreamUrl &&
      !this._isSeekTargetBuffered(target)
    ) {
      const myLoadSeq = ++this._loadSeq;
      this._clearAudioElement();
      this._teardownMse();
      this.pendingSeek = target;
      this.dispatchEvent(new Event('seeking'));
      this.dispatchEvent(new CustomEvent('time', { detail: this.getProgress() }));
      this._startLiveFetch(this._currentStreamUrl, myLoadSeq, target, { preferPcm: false });
      return;
    }

    this.pendingSeek = 0;
    this.audio.currentTime = target;
    this._wakeMsePacer();
    this._updatePositionState();
    this.dispatchEvent(new CustomEvent('time', { detail: this.getProgress() }));
  }

  seekBy(deltaSeconds) {
    const base =
      this._deferredUrl || (this.pendingSeek > 0 && this.getReadyState() < 1)
        ? this.pendingSeek
        : this.getCurrentTime();
    this.seekTo(base + deltaSeconds);
  }

  getDuration() {
    if (this._pcmActive) {
      return this._pcmDuration || this.currentTrack?.durationSeconds || 0;
    }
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
    const current =
      this._deferredUrl || (this.pendingSeek > 0 && this.getReadyState() < 1)
        ? this.pendingSeek
        : this.getCurrentTime();
    const duration = this.getDuration();
    let bufferedEnd = 0;

    if (this._pcmActive) {
      bufferedEnd = this._pcmBufferedEnd;
    } else {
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
    }

    return {
      current,
      duration,
      ratio: duration > 0 ? Math.min(1, current / duration) : 0,
      bufferedRatio: duration > 0 ? Math.min(1, bufferedEnd / duration) : 0,
      paused: this.isPaused(),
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
    const dur = this._pcmActive ? this.getDuration() : this.audio.duration;
    if (!Number.isFinite(dur) || dur <= 0) return;
    try {
      navigator.mediaSession.setPositionState({
        duration: dur,
        playbackRate: this._pcmActive ? 1 : (this.audio.playbackRate || 1),
        position: Math.min(dur, this.getCurrentTime()),
      });
    } catch {
      // Ignore position state edge cases
    }
  }
}
