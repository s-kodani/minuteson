import { PlaybackStretch } from "./playback-stretch.ts";

export interface PlaybackInfo {
  token: string;
  sampleRate: number;
  channels: number;
  totalFrames: number;
  startUs: number;
  endUs: number;
  trackKind: string;
  alignment: string;
  missingRanges?: PlaybackMissingRange[];
}

export interface PlaybackMissingRange {
  trackKind: "mic" | "system" | "imported";
  startUs: number;
  endUs: number;
  startFrame: number;
  endFrame: number;
  reasonCode: string;
}

export function validateMissingRanges(info: PlaybackInfo): PlaybackMissingRange[] {
  if(info.missingRanges!==undefined && (!Array.isArray(info.missingRanges)||info.missingRanges.length!==0)) {
    throw Error("保存音声は欠損補完済みの連続音声である必要があります。");
  }
  return [];
}
export function playbackPacketFrames(info: PlaybackInfo,frame:number):number {
  return Math.min(65536,info.totalFrames-frame);
}

export interface AudioPacket {
  sampleRate: number;
  channels: Float32Array[];
  frames: number;
}

/** Speeds the player offers; any other speed is ignored. */
export const PLAYBACK_RATES: readonly number[] = [0.75, 1, 1.25, 1.5, 2];

export function playbackStartFrame(info: PlaybackInfo, absoluteUs: number): number {
  if (!Number.isSafeInteger(absoluteUs) || absoluteUs < info.startUs || absoluteUs >= info.endUs || info.totalFrames < 1) throw Error("再生開始位置が音声の範囲外です。");
  return Math.min(info.totalFrames-1,Number(BigInt(absoluteUs-info.startUs)*BigInt(info.sampleRate)/1000000n));
}

const PCM_HEADER_BYTES = 12;
const PCM_SAMPLE_BYTES = Float32Array.BYTES_PER_ELEMENT;
const typedArraysAreLittleEndian = new Uint8Array(Uint32Array.of(1).buffer)[0] === 1;

export function decodeAudioPacket(bytes: ArrayBuffer | number[]): AudioPacket {
  // Tauri のメッセージ IPC では、バイト列が数値配列で届く場合がある。
  const buffer = bytes instanceof ArrayBuffer ? bytes : Uint8Array.from(bytes).buffer;
  if (buffer.byteLength < PCM_HEADER_BYTES) throw new Error("音声パケットが短すぎます");
  const view = new DataView(buffer);
  const sampleRate = view.getUint32(0, true);
  const channels = view.getUint32(4, true);
  const frames = view.getUint32(8, true);
  const channelBytes = frames * PCM_SAMPLE_BYTES;
  if (sampleRate < 8000 || sampleRate > 384000 || channels < 1 || channels > 8 || frames < 1 || frames > 65536 || buffer.byteLength !== PCM_HEADER_BYTES + channels * channelBytes) {
    throw new Error("音声パケットの形式が不正です");
  }
  const samples: Float32Array[] = [];
  for (let channel = 0; channel < channels; channel++) {
    // 12 バイトのヘッダーに続く各チャネルの先頭は 4 バイト境界にある。
    const offset = PCM_HEADER_BYTES + channel * channelBytes;
    let plane: Float32Array;
    if (typedArraysAreLittleEndian) {
      plane = new Float32Array(buffer, offset, frames);
    } else {
      plane = new Float32Array(frames);
      for (let frame = 0; frame < frames; frame++) {
        plane[frame] = view.getFloat32(offset + frame * PCM_SAMPLE_BYTES, true);
      }
    }
    for (let frame = 0; frame < frames; frame++) {
      const sample = plane[frame];
      if (!(sample >= -1 && sample <= 1)) throw new Error("音声サンプルが不正です");
    }
    samples.push(plane);
  }
  return { sampleRate, channels: samples, frames };
}

export interface PlaybackClock {
  now(): number;
  resume(): Promise<void>;
  schedule(packet: AudioPacket, at: number, ended: () => void): () => void;
}

interface ScheduledAudio {
  from: number;
  frames: number;
  outputFrames: number;
  at: number;
  until: number;
  stop: () => void;
}

// Schedule at most three packets, with one additional look-ahead packet for
// time stretching. Audio-clock scheduling keeps adjoining packets contiguous.
export class ChunkPlayer {
  private info: PlaybackInfo | null = null;
  private position = 0;
  private nextFrame = 0;
  private nextTime = 0;
  private rate = 1;
  private playing = false;
  private readingGeneration: number | null = null;
  private generation = 0;
  private scheduled: ScheduledAudio[] = [];
  private stretch: PlaybackStretch | null = null;
  private lookAhead: AudioPacket | null = null;
  private error: string | null = null;
  private clock: PlaybackClock;
  private read: (token: string, offset: number) => Promise<ArrayBuffer | number[]>;
  private changed: () => void;

  constructor(clock: PlaybackClock, read: (token: string, offset: number) => Promise<ArrayBuffer | number[]>, changed: () => void) {
    this.clock = clock;
    this.read = read;
    this.changed = changed;
  }

  snapshot() {
    const now = this.clock.now();
    const active = this.scheduled.find((part) => now >= part.at && now < part.until);
    const elapsed = this.scheduled.filter((part) => now >= part.until).at(-1);
    let frame = elapsed ? elapsed.from + elapsed.frames : this.position;
    if (active && this.info) {
      const output = (now - active.at) * this.info.sampleRate;
      frame = active.from + Math.min(active.frames, Math.floor(output * (active.frames / active.outputFrames)));
    }
    return { info: this.info, frame, playing: this.playing, buffering: this.playing && this.scheduled.length === 0, rate: this.rate, error: this.error };
  }

  load(info: PlaybackInfo) {
    this.clear();
    if (!Number.isSafeInteger(info.totalFrames) || info.totalFrames <= 0 || !Number.isSafeInteger(info.sampleRate) || info.sampleRate < 8000 || info.sampleRate > 384000 || !Number.isInteger(info.channels) || info.channels < 1 || info.channels > 8) {
      throw new Error("再生情報が不正です");
    }
    const missingRanges = validateMissingRanges(info);
    this.info = { ...info, missingRanges:missingRanges.length ? missingRanges.map(gap=>({...gap})) : undefined };
    this.changed();
  }

  clear() {
    this.pause();
    this.info = null;
    this.position = 0;
    this.error = null;
    this.changed();
  }

  pause() {
    this.position = this.snapshot().frame;
    this.playing = false;
    this.generation++;
    this.stretch = null;
    this.lookAhead = null;
    const scheduled = this.scheduled;
    this.scheduled = [];
    for (const part of scheduled) part.stop();
    this.changed();
  }

  seek(frame: number) {
    if (!this.info || !Number.isFinite(frame)) return;
    const resume = this.playing;
    this.pause();
    this.position = Math.max(0, Math.min(this.info.totalFrames, Math.round(frame)));
    this.changed();
    if (resume && this.position < this.info.totalFrames) void this.play();
  }

  setRate(rate: number) {
    if (!PLAYBACK_RATES.includes(rate)) return;
    const resume = this.playing;
    this.pause();
    this.rate = rate;
    this.changed();
    if (resume) void this.play();
  }

  async play(): Promise<void> {
    if (!this.info || this.playing) return;
    if (this.position >= this.info.totalFrames) this.position = 0;
    this.playing = true;
    this.error = null;
    this.nextFrame = this.position;
    this.nextTime = 0;
    const generation = ++this.generation;
    this.changed();
    try {
      this.stretch = this.rate === 1 ? null : new PlaybackStretch(this.rate, this.info.sampleRate, this.info.channels);
      await this.clock.resume();
      if (generation === this.generation) await this.fill(generation);
    } catch (cause) {
      this.fail(generation, cause);
    }
  }

  private fail(generation: number, cause: unknown) {
    if (generation !== this.generation) return;
    this.pause();
    this.error = String(cause);
    this.changed();
  }

  private async readPacket(info: PlaybackInfo, from: number, generation: number) {
    const bytes = await this.read(info.token, from);
    if (generation !== this.generation) return null;
    const packet = decodeAudioPacket(bytes);
    if (packet.sampleRate !== info.sampleRate || packet.channels.length !== info.channels || packet.frames !== playbackPacketFrames(info, from)) {
      throw new Error("再生情報と音声パケットが一致しません");
    }
    return packet;
  }

  private async fill(generation: number) {
    if (this.readingGeneration === generation) return;
    this.readingGeneration = generation;
    try {
      while (generation === this.generation && this.playing && this.info && this.scheduled.length < 3 && this.nextFrame < this.info.totalFrames) {
        const info = this.info;
        const from = this.nextFrame;
        const packet = this.lookAhead ?? await this.readPacket(info, from, generation);
        if (!packet || generation !== this.generation) return;
        const nextFrame = from + packet.frames;
        let output = packet;
        if (this.stretch) {
          const next = nextFrame < info.totalFrames ? await this.readPacket(info, nextFrame, generation) : null;
          if (generation !== this.generation) return;
          this.lookAhead = next;
          output = this.stretch.process(packet, next);
        }
        const now = this.clock.now();
        const at = this.nextTime > now ? this.nextTime : now + 0.04;
        const until = at + output.frames / output.sampleRate;
        const part: ScheduledAudio = { from, frames: packet.frames, outputFrames: output.frames, at, until, stop: () => {} };
        part.stop = this.clock.schedule(output, at, () => {
          if (generation !== this.generation) return;
          this.scheduled = this.scheduled.filter((item) => item !== part);
          this.position = Math.max(this.position, part.from + part.frames);
          if (this.nextFrame >= info.totalFrames && this.scheduled.length === 0) this.playing = false;
          this.changed();
          void this.fill(generation);
        });
        this.scheduled.push(part);
        this.nextFrame = nextFrame;
        this.nextTime = until;
        this.changed();
      }
    } catch (cause) {
      this.fail(generation, cause);
    } finally {
      if (this.readingGeneration === generation) this.readingGeneration = null;
    }
  }
}
