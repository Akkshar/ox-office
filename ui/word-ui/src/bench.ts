// Spike B: IPC round-trip and throughput between the webview and Rust.
import { Channel, invoke } from "@tauri-apps/api/core";

const stats = (xs: number[]) => {
  const s = [...xs].sort((a, b) => a - b);
  const q = (p: number) => s[Math.min(s.length - 1, Math.floor(p * s.length))];
  return { n: s.length, p50: round(q(0.5)), p99: round(q(0.99)), max: round(s[s.length - 1]) };
};
const round = (x: number) => Math.round(x * 1000) / 1000;

async function time<T>(f: () => Promise<T>): Promise<number> {
  const t = performance.now();
  await f();
  return performance.now() - t;
}

async function repeat(n: number, f: () => Promise<unknown>) {
  const out: number[] = [];
  for (let i = 0; i < n; i++) out.push(await time(f));
  return out;
}

export async function runIpcBench() {
  // warm up the IPC path
  await repeat(20, () => invoke("ping", { n: 1 }));

  const ping = stats(await repeat(500, () => invoke("ping", { n: 1 })));

  const blob = async (len: number, n: number) => {
    const ms = stats(await repeat(n, () => invoke<ArrayBuffer>("blob", { len })));
    return { ...ms, mb_per_s_p50: round(len / 1e6 / (ms.p50 / 1000)) };
  };
  const blob_100k = await blob(100_000, 100);
  const blob_1m = await blob(1_000_000, 40);
  const blob_8m = await blob(8_000_000, 10);

  // streaming, as background layout will push pages: 64 × 64 KiB
  const chunks = 64;
  const chunkLen = 65536;
  const streamMs = await time(
    () =>
      new Promise<void>((resolve, reject) => {
        let got = 0;
        const ch = new Channel<ArrayBuffer>();
        ch.onmessage = () => {
          if (++got === chunks) resolve();
        };
        invoke("stream", { chunks, chunkLen, onChunk: ch }).catch(reject);
      }),
  );

  // image through the custom scheme, decoded off-thread by the browser
  const imageMs = stats(
    await repeat(10, async () => {
      const res = await fetch(`http://oxres.localhost/bench/gradient.bmp?${Math.random()}`);
      const bmp = await createImageBitmap(await res.blob());
      bmp.close();
    }),
  );

  return {
    ping_ms: ping,
    blob_100k_ms: blob_100k,
    blob_1m_ms: blob_1m,
    blob_8m_ms: blob_8m,
    stream_64x64k_total_ms: round(streamMs),
    image_1024sq_bmp_ms: imageMs,
    devicePixelRatio: window.devicePixelRatio,
    js_heap_mb: round(((performance as any).memory?.usedJSHeapSize ?? 0) / 1e6),
  };
}
