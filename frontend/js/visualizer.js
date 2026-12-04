import { buildArtworkProxyUrl } from './api.js';

export class VisualizerController {
  constructor(canvas, engine) {
    this.canvas = canvas;
    this.ctx = canvas.getContext('2d');
    this.engine = engine;
    this.enabled = true;
    this.visible = false;
    this.rafId = null;
    this.lastRenderMs = 0;
    this._zeroFrames = 0;
    this.freqBuf = new Uint8Array(64);
    this.smoothed = new Float32Array(36);
    this.accentColor = '#18181b';
    this.refreshAccent();
  }

  refreshAccent() {
    if (typeof getComputedStyle === 'function' && typeof document !== 'undefined') {
      this.accentColor = getComputedStyle(document.documentElement).getPropertyValue('--accent').trim() || '#18181b';
    }
  }

  _isEnginePaused() {
    if (typeof this.engine?.isPaused === 'function') {
      return this.engine.isPaused();
    }
    return Boolean(this.engine?.audio?.paused);
  }

  _getEngineReadyState() {
    if (typeof this.engine?.getReadyState === 'function') {
      return this.engine.getReadyState();
    }
    return this.engine?.audio?.readyState;
  }

  setEnabled(enabled) {
    this.enabled = Boolean(enabled);
    if (!this.enabled) {
      this.stop();
      this.clear();
    } else if (this.visible && !this._isEnginePaused()) {
      this.start();
    }
  }

  setVisible(visible) {
    this.visible = Boolean(visible);
    if (this.visible && this.enabled && !this._isEnginePaused()) {
      this.start();
    } else if (!this.visible) {
      this.stop();
    }
  }

  start() {
    if (this.rafId || !this.enabled || !this.visible) return;
    if (this.engine && !this._isEnginePaused()) {
      this.engine.resumeAudioGraph?.();
    }
    this._zeroFrames = 0;
    const render = (now) => {
      if (!this.enabled || !this.visible || this._isEnginePaused()) {
        this.rafId = null;
        return;
      }
      if (now - this.lastRenderMs >= 32) {
        this.lastRenderMs = now;
        this._drawFrame(now);
      }
      this.rafId = requestAnimationFrame(render);
    };
    this.rafId = requestAnimationFrame(render);
  }

  stop() {
    if (this.rafId) {
      cancelAnimationFrame(this.rafId);
      this.rafId = null;
    }
  }

  clear() {
    this.ctx.clearRect(0, 0, this.canvas.width, this.canvas.height);
  }

  _drawFrame(now = 0) {
    const { width, height } = this.canvas;
    const ctx = this.ctx;
    ctx.clearRect(0, 0, width, height);

    const hasData = this.engine.getFrequencyData(this.freqBuf);
    let peak = 0;
    if (hasData) {
      for (let i = 0; i < 40; i += 1) {
        if (this.freqBuf[i] > peak) peak = this.freqBuf[i];
      }
    }

    const readyState = this._getEngineReadyState();
    const activelyPlaying =
      !this._isEnginePaused() &&
      (readyState === undefined || readyState >= 2);

    let useHarmonicFallback = false;
    if (hasData && peak > 0) {
      this._zeroFrames = 0;
      this.engine.clearZeroSignalBypass?.();
    } else if (!hasData && activelyPlaying) {
      this._zeroFrames = 0;
      useHarmonicFallback = true;
    } else if (hasData && activelyPlaying) {
      this._zeroFrames += 1;
      if (this._zeroFrames === 4) {
        this.engine.resumeAudioGraph?.();
      }
      if (this._zeroFrames >= 18) {
        if (this._zeroFrames === 18) {
          this.engine.notifyZeroSignalDuringMse?.();
        }
        useHarmonicFallback = true;
      }
    } else {
      this._zeroFrames = 0;
    }

    const accent = this.accentColor;
    const bars = this.smoothed.length;
    const gap = 4;
    const barW = (width - gap * (bars + 1)) / bars;
    const phase = now * 0.004;

    ctx.fillStyle = accent;
    for (let i = 0; i < bars; i += 1) {
      let raw = 0.12;
      if (useHarmonicFallback) {
        raw = Math.max(
          0.08,
          Math.min(
            0.48,
            0.2 + 0.14 * Math.sin(phase + i * 0.45) + 0.08 * Math.cos(phase * 1.7 - i * 0.28)
          )
        );
      } else if (hasData) {
        raw = this.freqBuf[i % 40] / 255;
      }
      this.smoothed[i] = this.smoothed[i] * 0.72 + raw * 0.28;
      const barH = Math.max(3, this.smoothed[i] * (height - 10));
      const x = gap + i * (barW + gap);
      const y = height - barH;
      ctx.globalAlpha = 0.4 + this.smoothed[i] * 0.55;
      ctx.beginPath();
      ctx.roundRect(x, y, barW, barH, 3);
      ctx.fill();
    }
    ctx.globalAlpha = 1;
  }
}

export async function applyDynamicCoverAura(thumbnailUrl, enabled, loadedImg = null) {
  const root = document.documentElement;
  if (!enabled || !thumbnailUrl) {
    root.style.removeProperty('--aura-color-1');
    root.style.removeProperty('--aura-color-2');
    return;
  }

  try {
    let img = loadedImg;
    if (!img || !img.complete || img.naturalWidth === 0) {
      img = new Image();
      img.crossOrigin = 'anonymous';
      await new Promise((resolve, reject) => {
        img.onload = resolve;
        img.onerror = reject;
        img.src = buildArtworkProxyUrl(thumbnailUrl);
      });
    }

    const c = document.createElement('canvas');
    c.width = 20;
    c.height = 20;
    const cx = c.getContext('2d');
    cx.drawImage(img, 0, 0, 20, 20);
    const data = cx.getImageData(0, 0, 20, 20).data;

    let r1 = 0;
    let g1 = 0;
    let b1 = 0;
    let count1 = 0;
    let r2 = 0;
    let g2 = 0;
    let b2 = 0;
    let count2 = 0;

    for (let i = 0; i < data.length; i += 4) {
      const r = data[i];
      const g = data[i + 1];
      const b = data[i + 2];
      const max = Math.max(r, g, b);
      const min = Math.min(r, g, b);
      const sat = max - min;
      if (max < 25 || min > 235) continue;

      if (sat > 45) {
        r1 += r;
        g1 += g;
        b1 += b;
        count1 += 1;
      } else {
        r2 += r;
        g2 += g;
        b2 += b;
        count2 += 1;
      }
    }

    if (count1 > 0) {
      const rr = Math.round(r1 / count1);
      const gg = Math.round(g1 / count1);
      const bb = Math.round(b1 / count1);
      root.style.setProperty('--aura-color-1', `rgba(${rr}, ${gg}, ${bb}, 0.24)`);
      if (count2 > 0) {
        root.style.setProperty('--aura-color-2', `rgba(${Math.round(r2 / count2)}, ${Math.round(g2 / count2)}, ${Math.round(b2 / count2)}, 0.16)`);
      } else {
        root.style.setProperty('--aura-color-2', `rgba(${rr}, ${gg}, ${bb}, 0.14)`);
      }
    }
  } catch {
    // Keep theme aura cleanly on image load errors
  }
}
