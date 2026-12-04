class PcmStreamProcessor extends AudioWorkletProcessor {
  constructor() {
    super();
    this.gen = 0;
    this.queue = [];
    this.headIdx = 0;
    this.offset = 0;
    this.queuedFrames = 0;
    this.playedFrames = 0;
    this.paused = true;
    this.started = false;
    this.eof = false;
    this.endedEmitted = false;
    this.buffering = false;
    this.minStartFrames = 4096;
    this.quantaSinceReport = 0;

    this.port.onmessage = (event) => {
      const msg = event.data;
      if (!msg || typeof msg !== 'object') return;

      if (msg.type === 'reset') {
        this.gen = Number(msg.gen) || 0;
        this.queue = [];
        this.headIdx = 0;
        this.offset = 0;
        this.queuedFrames = 0;
        this.playedFrames = 0;
        this.paused = Boolean(msg.paused ?? true);
        this.started = false;
        this.eof = false;
        this.endedEmitted = false;
        this.buffering = false;
        this.quantaSinceReport = 0;
        return;
      }

      if (msg.gen !== this.gen) return;

      if (msg.type === 'chunk') {
        if (!msg.buf || msg.buf.byteLength < 8) return;
        const f32 = new Float32Array(msg.buf);
        const frames = f32.length >> 1;
        if (frames <= 0) return;
        this.queue.push(f32);
        this.queuedFrames += frames;
        return;
      }

      if (msg.type === 'eof') {
        this.eof = true;
        return;
      }

      if (msg.type === 'pause') {
        this.paused = true;
        return;
      }

      if (msg.type === 'play') {
        this.paused = false;
        return;
      }

      if (msg.type === 'seek') {
        let remaining = Math.max(0, Math.floor(Number(msg.skipFrames) || 0));
        let skipped = 0;
        while (remaining > 0 && this.headIdx < this.queue.length) {
          const front = this.queue[this.headIdx];
          const avail = Math.max(0, (front.length - this.offset) >> 1);
          if (remaining >= avail) {
            this._advanceHead();
            remaining -= avail;
            skipped += avail;
            this.queuedFrames -= avail;
          } else {
            this.offset += remaining << 1;
            skipped += remaining;
            this.queuedFrames -= remaining;
            remaining = 0;
          }
        }
        this.playedFrames += skipped;
        this.started = true;
        this._postStatus(true);
      }
    };
  }

  _advanceHead() {
    this.headIdx += 1;
    this.offset = 0;
    if (this.headIdx >= this.queue.length) {
      this.queue.length = 0;
      this.headIdx = 0;
    } else if (this.headIdx >= 32) {
      this.queue = this.queue.slice(this.headIdx);
      this.headIdx = 0;
    }
  }

  _postStatus(force = false) {
    if (!force && this.quantaSinceReport < 36) return;
    this.quantaSinceReport = 0;
    this.port.postMessage({
      type: 'status',
      gen: this.gen,
      playedFrames: this.playedFrames,
      queuedFrames: this.queuedFrames,
      started: this.started,
      buffering: this.buffering,
      ended: this.endedEmitted,
    });
  }

  process(_inputs, outputs) {
    const out = outputs[0];
    if (!out || out.length === 0) return true;
    const left = out[0];
    const right = out[1] || left;
    const frames = left.length;

    if (this.paused) {
      left.fill(0);
      if (right !== left) right.fill(0);
      return true;
    }

    if (!this.started) {
      if (!this.eof && this.queuedFrames < this.minStartFrames) {
        left.fill(0);
        if (right !== left) right.fill(0);
        return true;
      }
      if (this.queuedFrames > 0) {
        this.started = true;
        this.buffering = false;
        this._postStatus(true);
      } else if (this.eof && !this.endedEmitted) {
        this.started = true;
        this.endedEmitted = true;
        left.fill(0);
        if (right !== left) right.fill(0);
        this._postStatus(true);
        return true;
      } else {
        left.fill(0);
        if (right !== left) right.fill(0);
        return true;
      }
    }

    if (this.queuedFrames === 0) {
      left.fill(0);
      if (right !== left) right.fill(0);
      if (this.eof) {
        if (!this.endedEmitted) {
          this.endedEmitted = true;
          this.buffering = false;
          this._postStatus(true);
        }
      } else if (!this.buffering) {
        this.buffering = true;
        this._postStatus(true);
      }
      return true;
    }

    let stateChanged = false;
    if (this.buffering) {
      this.buffering = false;
      stateChanged = true;
    }

    let written = 0;
    while (written < frames && this.headIdx < this.queue.length) {
      const head = this.queue[this.headIdx];
      const availFrames = (head.length - this.offset) >> 1;
      const take = Math.min(frames - written, availFrames);
      let srcIdx = this.offset;
      if (right !== left) {
        for (let i = 0; i < take; i += 1) {
          left[written + i] = head[srcIdx];
          right[written + i] = head[srcIdx + 1];
          srcIdx += 2;
        }
      } else {
        for (let i = 0; i < take; i += 1) {
          left[written + i] = 0.5 * (head[srcIdx] + head[srcIdx + 1]);
          srcIdx += 2;
        }
      }
      this.offset = srcIdx;
      written += take;
      this.queuedFrames -= take;
      this.playedFrames += take;
      if (this.offset >= head.length) {
        this._advanceHead();
      }
    }

    for (let i = written; i < frames; i += 1) {
      left[i] = 0;
      if (right !== left) right[i] = 0;
    }

    if (this.eof && this.queuedFrames === 0 && !this.endedEmitted) {
      this.endedEmitted = true;
      stateChanged = true;
    }

    this.quantaSinceReport += 1;
    this._postStatus(stateChanged);
    return true;
  }
}

registerProcessor('pcm-stream-proc', PcmStreamProcessor);
