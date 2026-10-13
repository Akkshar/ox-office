import { onCleanup, onMount } from "solid-js";
import { Renderer, RECT_STRIDE } from "@ox/gl-renderer";

// M0 placeholder document: 1007 empty A4 pages (the perf doc's page count).
const PAGE_COUNT = 1007;
const PT_TO_PX = 96 / 72;
const PAGE_W = 595.3 * PT_TO_PX;
const PAGE_H = 841.9 * PT_TO_PX;
const GAP = 16;
const BG: [number, number, number] = [0.906, 0.906, 0.906];

export function DocumentView(props: { onFirstFrame: () => void }) {
  let scroller!: HTMLDivElement;
  let spacer!: HTMLDivElement;
  let canvas!: HTMLCanvasElement;

  onMount(() => {
    const renderer = new Renderer(canvas);
    let frame = 0;

    const layoutPages = () => {
      renderer.resize();
      const left = Math.max(GAP, (canvas.clientWidth - PAGE_W) / 2);
      const data = new Float32Array(PAGE_COUNT * 2 * RECT_STRIDE);
      for (let i = 0; i < PAGE_COUNT; i++) {
        const top = GAP + i * (PAGE_H + GAP);
        // shadow, then page
        data.set([left + 1, top + 2, PAGE_W, PAGE_H, 0.8, 0.8, 0.8, 1], i * 2 * RECT_STRIDE);
        data.set([left, top, PAGE_W, PAGE_H, 1, 1, 1, 1], (i * 2 + 1) * RECT_STRIDE);
      }
      renderer.setRects(data);
      spacer.style.height = `${GAP + PAGE_COUNT * (PAGE_H + GAP)}px`;
    };

    const draw = () => {
      frame = 0;
      renderer.draw(scroller.scrollLeft, scroller.scrollTop, BG);
    };
    const schedule = () => {
      if (!frame) frame = requestAnimationFrame(draw);
    };

    layoutPages();
    draw();
    requestAnimationFrame(() => props.onFirstFrame());

    const ro = new ResizeObserver(() => {
      layoutPages();
      schedule();
    });
    ro.observe(scroller);
    scroller.addEventListener("scroll", schedule, { passive: true });
    onCleanup(() => {
      ro.disconnect();
      scroller.removeEventListener("scroll", schedule);
      cancelAnimationFrame(frame);
    });
  });

  return (
    // The canvas sits under a transparent native scroller: we get real scrollbars and
    // inertia, and the canvas only ever covers the viewport.
    <main class="doc-area">
      <canvas class="doc-canvas" ref={canvas} />
      <div class="doc-scroller" ref={scroller}>
        <div class="doc-spacer" ref={spacer} />
      </div>
    </main>
  );
}
