export const effects = ['chime', 'pop', 'whoosh', 'tick', 'stamp', 'rise', 'shimmer', 'pluck'] as const
export type Sound = 'synth' | 'local' | 'silent'
export const sampleRate = 48000

// 按 10 ms 计算能量起伏，用瞬态峰值序列的自相关估算拍速和第一拍。
export function beatGrid(samples: Float32Array, rate: number) {
  const hop = Math.max(1, Math.round(rate / 100))
  const n = Math.floor(Math.min(samples.length, rate * 60) / hop)
  const peaks = new Float32Array(n)
  let last = 0,
    peak = 0,
    origin = 0
  for (let i = 0; i < n; i++) {
    let energy = 0
    for (let j = 0; j < hop; j += 4) energy += samples[i * hop + j] ** 2
    peaks[i] = Math.max(0, energy - last)
    if (peaks[i] > peak) {
      peak = peaks[i]
      origin = i
    }
    last = energy
  }
  let best = 0,
    period = 75
  for (let lag = 33; lag <= 100; lag++) {
    let score = 0
    for (let i = lag; i < n; i++) score += peaks[i] * peaks[i - lag]
    if (score > best) {
      best = score
      period = lag
    }
  }
  return { bpm: best ? Math.round(6000 / period) : 80, offset: best ? (origin % period) / 100 : 0 }
}
export function chapterTimes(count: number, duration: number, bpm: number, offset = 0) {
  const step = 60 / bpm
  return Array.from({ length: count + 1 }, (_, i) => {
    if (!i) return 0
    if (i === count) return duration
    const ideal = (i * duration) / count
    return offset + Math.round((ideal - offset) / step) * step
  })
}
function tone(
  ctx: OfflineAudioContext,
  out: AudioNode,
  start: number,
  length: number,
  hz: number,
  volume: number,
  end = hz,
  type: OscillatorType = 'sine',
) {
  const osc = ctx.createOscillator(),
    gain = ctx.createGain()
  osc.type = type
  osc.frequency.setValueAtTime(hz, start)
  osc.frequency.exponentialRampToValueAtTime(end, start + length)
  gain.gain.setValueAtTime(0, start)
  gain.gain.linearRampToValueAtTime(volume, start + Math.min(0.04, length * 0.15))
  gain.gain.exponentialRampToValueAtTime(0.0001, start + length)
  osc.connect(gain).connect(out)
  osc.start(start)
  osc.stop(start + length)
}
function effect(
  ctx: OfflineAudioContext,
  out: AudioNode,
  start: number,
  name: (typeof effects)[number],
) {
  function hit(
    hz: number,
    end: number,
    len: number,
    gain: number,
    delay = 0,
    type: OscillatorType = 'sine',
  ) {
    tone(ctx, out, start + delay, len, hz, gain, end, type)
  }
  switch (name) {
    case 'chime':
      hit(880, 880, 0.8, 0.085)
      hit(1320, 1320, 0.61, 0.04, 0.08)
      break
    case 'pop':
      hit(220, 640, 0.16, 0.15)
      break
    case 'tick':
      hit(1850, 1500, 0.055, 0.09)
      break
    case 'stamp':
      hit(150, 48, 0.25, 0.24, 0, 'triangle')
      hit(460, 90, 0.07, 0.08)
      break
    case 'rise':
      hit(330, 990, 0.48, 0.075)
      break
    case 'shimmer':
      ;[660, 880, 1320, 1760].forEach((n, i) => hit(n, n, 0.72, 0.04, 0.05 * i))
      break
    case 'pluck':
      hit(440, 440, 0.46, 0.11, 0, 'triangle')
      hit(880, 880, 0.26, 0.04)
      break
    case 'whoosh': {
      const noise = ctx.createBuffer(1, Math.floor(0.4 * sampleRate), sampleRate)
      const data = noise.getChannelData(0)
      for (let i = 0; i < data.length; i++)
        data[i] = (Math.random() - 0.5) * Math.sin((Math.PI * i) / data.length) * 0.19
      const source = ctx.createBufferSource(),
        filter = ctx.createBiquadFilter()
      source.buffer = noise
      filter.type = 'bandpass'
      filter.frequency.setValueAtTime(300, start)
      filter.frequency.exponentialRampToValueAtTime(1800, start + 0.4)
      source.connect(filter).connect(out)
      source.start(start)
    }
  }
}
export async function soundtrack(
  duration: number,
  count: number,
  sound: Sound,
  file: File | undefined,
  signal: AbortSignal,
) {
  signal.throwIfAborted()
  if (sound === 'silent') return { times: chapterTimes(count, duration, 80), buffer: undefined, bpm: 0 }
  const ctx = new OfflineAudioContext(2, duration * sampleRate, sampleRate)
  const compressor = ctx.createDynamicsCompressor(),
    master = ctx.createGain()
  compressor.threshold.value = -14
  compressor.ratio.value = 5
  compressor.connect(master).connect(ctx.destination)
  master.gain.setValueAtTime(0.86, duration - 0.9)
  master.gain.linearRampToValueAtTime(0, duration)
  let bpm = 80,
    offset = 0
  if (sound === 'local') {
    if (!file || !/[.](mp3|wav)$/i.test(file.name) || file.size > 64 * 1024 * 1024)
      throw Error('请选择 64 MB 以内的 MP3 或 WAV 音乐')
    const buffer = await ctx.decodeAudioData(await file.arrayBuffer()).catch(() => {
      throw Error('无法解码音乐，请换一个 MP3 或 WAV 文件')
    })
    signal.throwIfAborted()
    const grid = beatGrid(buffer.getChannelData(0), buffer.sampleRate)
    bpm = grid.bpm
    offset = grid.offset
    const source = ctx.createBufferSource()
    source.buffer = buffer
    source.loop = true
    source.connect(compressor)
    source.start()
  } else {
    const chords = [
      [45, 52, 55, 60],
      [41, 48, 52, 57],
      [48, 55, 59, 64],
      [43, 50, 55, 59, 64],
    ]
    for (let bar = 0; bar * 3 < duration; bar++) {
      const t = bar * 3
      const chord = chords[bar % 4]
      chord.forEach((key, i) => {
        const hz = 440 * 2 ** ((key - 69) / 12)
        tone(ctx, compressor, t + 0.026 * i, 3.7, hz, 0.105)
        if (i > 0) tone(ctx, compressor, t + 0.75 * i, 1.38, hz * 2, 0.052, hz * 2, 'triangle')
      })
      for (let j = 0; j < 4; j++) tone(ctx, compressor, t + j * 0.75, 0.28, 102, 0.115, 49)
    }
  }
  const times = chapterTimes(count, duration, bpm, offset)
  times.slice(0, -1).forEach((at, i) => effect(ctx, compressor, at, effects[i % 8]))
  if (count < 7) effect(ctx, compressor, duration - 1, 'shimmer')
  if (count < 8) effect(ctx, compressor, duration - 0.7, 'pluck')
  const buffer = await ctx.startRendering()
  signal.throwIfAborted()
  return { times, buffer, bpm }
}
