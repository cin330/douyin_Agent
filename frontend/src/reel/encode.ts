import * as mp4 from 'mp4-muxer'
import * as webm from 'webm-muxer'
import type { StoryCard } from '../story'
import { drawFrame, sizes, type Theme, type Ratio } from './frame'
import { sampleRate } from './audio'

export type Movie = {
  cards: StoryCard[]
  times: number[]
  buffer?: AudioBuffer
  theme: Theme
  ratio: Ratio
}
const fps = 30
export async function encode(
  movie: Movie,
  signal: AbortSignal,
  update: (pct: number, format: string) => void,
) {
  if (typeof VideoEncoder === 'undefined' || (movie.buffer && typeof AudioEncoder === 'undefined')) {
    throw Error('当前内核缺少音视频编码支持，请更新 WebView2 或尝试静音导出')
  }
  const [width, height] = sizes[movie.ratio]
  const duration = movie.times.at(-1)!
  for (const format of ['mp4', 'webm'] as const) {
    signal.throwIfAborted()
    const h264 = format === 'mp4'
    const video: VideoEncoderConfig = {
      codec: h264 ? 'avc1.420028' : 'vp09.00.41.08',
      width,
      height,
      bitrate: 6_000_000,
      framerate: fps,
      ...(h264 ? { avc: { format: 'avc' as const } } : {}),
    }
    const audio: AudioEncoderConfig = {
      codec: h264 ? 'mp4a.40.2' : 'opus',
      sampleRate,
      numberOfChannels: 2,
      bitrate: 128000,
    }
    if (
      !(await VideoEncoder.isConfigSupported(video)
        .then((v) => v.supported)
        .catch(() => false))
    )
      continue
    if (
      movie.buffer &&
      !(await AudioEncoder.isConfigSupported(audio)
        .then((v) => v.supported)
        .catch(() => false))
    )
      continue
    const track = { width, height, frameRate: fps }
    const audioTrack = { numberOfChannels: 2, sampleRate }
    const muxer = h264
      ? new mp4.Muxer({
          target: new mp4.ArrayBufferTarget(),
          video: { ...track, codec: 'avc' },
          audio: movie.buffer ? { ...audioTrack, codec: 'aac' } : undefined,
          fastStart: 'in-memory',
          firstTimestampBehavior: 'offset',
        })
      : new webm.Muxer({
          target: new webm.ArrayBufferTarget(),
          video: { ...track, codec: 'V_VP9' },
          audio: movie.buffer ? { ...audioTrack, codec: 'A_OPUS' } : undefined,
          firstTimestampBehavior: 'offset',
        })
    let failure: unknown
    const error = (e: unknown) => {
      failure = e
    }
    const ve = new VideoEncoder({
      output: (chunk, meta) => {
        try {
          muxer.addVideoChunk(chunk, meta)
        } catch (e) {
          error(e)
        }
      },
      error,
    })
    const ae = movie.buffer
      ? new AudioEncoder({
          output: (chunk, meta) => {
            try {
              muxer.addAudioChunk(chunk, meta)
            } catch (e) {
              error(e)
            }
          },
          error,
        })
      : null
    const canvas = document.createElement('canvas')
    canvas.width = width
    canvas.height = height
    const ctx = canvas.getContext('2d', { alpha: false })!
    const check = () => {
      signal.throwIfAborted()
      if (failure) throw failure
    }
    const close = () => {
      if (ve.state !== 'closed') ve.close()
      if (ae && ae.state !== 'closed') ae.close()
    }
    signal.addEventListener('abort', close, { once: true })
    try {
      check()
      ve.configure(video)
      ae?.configure(audio)
      const frames = duration * fps,
        stride = h264 ? 1024 : 960
      const pcm = new Float32Array(stride * 2)
      let offset = 0
      for (let i = 0; i < frames; i++) {
        check()
        const t = i / fps
        drawFrame(ctx, movie.cards, movie.times, t, movie.theme, width, height)
        const frame = new VideoFrame(canvas, {
          timestamp: Math.round(t * 1e6),
          duration: Math.round(((i + 1) * 1e6) / fps) - Math.round(t * 1e6),
        })
        try {
          ve.encode(frame, { keyFrame: i % (fps * 2) === 0 })
        } finally {
          frame.close()
        }
        if (ae && movie.buffer) {
          const src = movie.buffer
          while (offset < Math.min(src.length, ((i + 1) * sampleRate) / fps)) {
            const length = Math.min(stride, src.length - offset)
            for (let ch = 0; ch < 2; ch++)
              pcm.set(src.getChannelData(ch).subarray(offset, offset + length), ch * length)
            const data = new AudioData({
              format: 'f32-planar',
              sampleRate,
              numberOfFrames: length,
              numberOfChannels: 2,
              timestamp: Math.round((offset * 1e6) / sampleRate),
              data: pcm.subarray(0, length * 2),
            })
            try {
              ae.encode(data)
            } finally {
              data.close()
            }
            offset += length
          }
        }
        if (i % 4 === 0 || ve.encodeQueueSize > 5) {
          update(Math.floor((99 * i) / frames), format)
          do {
            await new Promise((r) => setTimeout(r, 4))
            check()
          } while (ve.encodeQueueSize > 5 || (ae?.encodeQueueSize ?? 0) > 18)
        }
      }
      await Promise.all([ve.flush(), ae?.flush()])
      check()
      muxer.finalize()
      update(100, format)
      return { format, blob: new Blob([muxer.target.buffer], { type: 'video/' + format }) }
    } catch (e) {
      signal.throwIfAborted()
      // 一些 WebView 驱动报告支持 AVC，实际配置编码器时仍会失败。
      if (!h264) throw failure ?? e
    } finally {
      signal.removeEventListener('abort', close)
      close()
      canvas.width = canvas.height = 1
    }
  }
  throw Error('当前设备无法编码此规格，请更新 WebView2 或改用静音导出')
}
