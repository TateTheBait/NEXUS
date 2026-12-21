// Browser demo only: contents for the sample pictures and sounds, and hashes.
import type { ChecksumAlgo } from "../types/nexus";

/** Draw a sample landscape; the same seed always gives the same picture. */
export function drawPicture(seed: number, w = 960, h = 640): HTMLCanvasElement {
  let s = Math.imul(seed, 2654435761) >>> 0;
  const rnd = () => {
    s = (s + 0x6d2b79f5) >>> 0;
    let t = Math.imul(s ^ (s >>> 15), s | 1);
    t ^= t + Math.imul(t ^ (t >>> 7), t | 61);
    return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
  };
  const c = document.createElement("canvas");
  c.width = w;
  c.height = h;
  const g = c.getContext("2d")!;
  const hue = Math.floor(seed * 137.5) % 360;
  const sky = g.createLinearGradient(0, 0, 0, h);
  sky.addColorStop(0, `hsl(${hue} 45% 28%)`);
  sky.addColorStop(1, `hsl(${(hue + 45) % 360} 70% 74%)`);
  g.fillStyle = sky;
  g.fillRect(0, 0, w, h);
  g.fillStyle = `hsl(${(hue + 60) % 360} 90% 90% / .9)`;
  g.beginPath();
  g.arc(w * (0.2 + rnd() * 0.6), h * (0.2 + rnd() * 0.25), h * 0.06, 0, Math.PI * 2);
  g.fill();
  for (let layer = 0; layer < 4; layer++) {
    const base = h * (0.45 + layer * 0.14);
    const [a, b, p, q] = [rnd() * 6, rnd() * 6, 2 + rnd() * 3, 7 + rnd() * 5];
    g.fillStyle = `hsl(${(hue + 200) % 360} ${28 - layer * 3}% ${42 - layer * 10}%)`;
    g.beginPath();
    g.moveTo(0, h);
    for (let x = 0; x <= w; x += 6) g.lineTo(x, base - Math.abs(Math.sin((x / w) * p + a)) * h * 0.2 - Math.sin((x / w) * q + b) * h * 0.035);
    g.lineTo(w, h);
    g.fill();
  }
  return c;
}

/** A one-second 44.1 kHz mono WAV. */
export function toneWav(freq: number): Uint8Array<ArrayBuffer> {
  const rate = 44100;
  const out = new Uint8Array(44 + rate * 2);
  const v = new DataView(out.buffer);
  const put = (at: number, t: string) => [...t].forEach((ch, i) => (out[at + i] = ch.charCodeAt(0)));
  put(0, "RIFF");
  v.setUint32(4, 36 + rate * 2, true);
  put(8, "WAVEfmt ");
  v.setUint32(16, 16, true);
  v.setUint16(20, 1, true);
  v.setUint16(22, 1, true);
  v.setUint32(24, rate, true);
  v.setUint32(28, rate * 2, true);
  v.setUint16(32, 2, true);
  v.setUint16(34, 16, true);
  put(36, "data");
  v.setUint32(40, rate * 2, true);
  for (let i = 0; i < rate; i++) v.setInt16(44 + i * 2, Math.sin((i / rate) * freq * Math.PI * 2) * 9000 * Math.min(1, i / 800, (rate - i) / 4000), true);
  return out;
}

const hex = (b: Uint8Array) => [...b].map((x) => x.toString(16).padStart(2, "0")).join("");

/** MD5 (RFC 1321); browsers only provide the SHA family. */
export function md5(data: Uint8Array): string {
  const len = (((data.length + 8) >> 6) + 1) * 64;
  const buf = new Uint8Array(len);
  buf.set(data);
  buf[data.length] = 0x80;
  const v = new DataView(buf.buffer);
  v.setUint32(len - 8, (data.length * 8) >>> 0, true);
  v.setUint32(len - 4, Math.floor(data.length / 0x20000000), true);
  const S = [7, 12, 17, 22, 5, 9, 14, 20, 4, 11, 16, 23, 6, 10, 15, 21];
  let [a0, b0, c0, d0] = [0x67452301, 0xefcdab89, 0x98badcfe, 0x10325476];
  for (let o = 0; o < len; o += 64) {
    let [a, b, c, d] = [a0, b0, c0, d0];
    for (let i = 0; i < 64; i++) {
      const r = i >> 4;
      const f = r === 0 ? (b & c) | (~b & d) : r === 1 ? (d & b) | (~d & c) : r === 2 ? b ^ c ^ d : c ^ (b | ~d);
      const k = r === 0 ? i : r === 1 ? (5 * i + 1) % 16 : r === 2 ? (3 * i + 5) % 16 : (7 * i) % 16;
      const t = (a + f + Math.floor(Math.abs(Math.sin(i + 1)) * 4294967296) + v.getUint32(o + k * 4, true)) | 0;
      const n = S[r * 4 + (i % 4)]!;
      [a, d, c, b] = [d, c, b, (b + ((t << n) | (t >>> (32 - n)))) | 0];
    }
    [a0, b0, c0, d0] = [(a0 + a) | 0, (b0 + b) | 0, (c0 + c) | 0, (d0 + d) | 0];
  }
  const out = new DataView(new ArrayBuffer(16));
  [a0, b0, c0, d0].forEach((x, i) => out.setInt32(i * 4, x, true));
  return hex(new Uint8Array(out.buffer));
}

export async function digest(algo: ChecksumAlgo, data: Uint8Array<ArrayBuffer>): Promise<string> {
  if (algo === "md5") return md5(data);
  return hex(new Uint8Array(await crypto.subtle.digest({ sha1: "SHA-1", sha256: "SHA-256", sha512: "SHA-512" }[algo], data)));
}
