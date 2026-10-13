// Minimal WebGL2 blitter for ox display lists (see docs/adr/002-rendering.md).
// M0 scope: solid rects only. Glyph quads + atlas arrive with spike C.

const RECT_VS = `#version 300 es
layout(location=0) in vec2 corner;      // unit quad corner
layout(location=1) in vec4 rect;        // x, y, w, h in CSS px
layout(location=2) in vec4 color;
uniform vec2 viewport;                  // CSS px
uniform vec2 scroll;
out vec4 vColor;
void main() {
  vec2 p = rect.xy + corner * rect.zw - scroll;
  gl_Position = vec4(p / viewport * vec2(2.0, -2.0) + vec2(-1.0, 1.0), 0.0, 1.0);
  vColor = color;
}`;

const RECT_FS = `#version 300 es
precision mediump float;
in vec4 vColor;
out vec4 outColor;
void main() { outColor = vColor; }`;

/** Floats per rect instance: x, y, w, h, r, g, b, a. */
export const RECT_STRIDE = 8;

export class Renderer {
  private gl: WebGL2RenderingContext;
  private program: WebGLProgram;
  private instances: WebGLBuffer;
  private count = 0;
  private uViewport: WebGLUniformLocation;
  private uScroll: WebGLUniformLocation;

  constructor(private canvas: HTMLCanvasElement) {
    const gl = canvas.getContext("webgl2", { antialias: false, alpha: false, desynchronized: true });
    if (!gl) throw new Error("WebGL2 unavailable");
    this.gl = gl;
    this.program = link(gl, RECT_VS, RECT_FS);
    this.uViewport = gl.getUniformLocation(this.program, "viewport")!;
    this.uScroll = gl.getUniformLocation(this.program, "scroll")!;

    const vao = gl.createVertexArray();
    gl.bindVertexArray(vao);
    const quad = gl.createBuffer();
    gl.bindBuffer(gl.ARRAY_BUFFER, quad);
    gl.bufferData(gl.ARRAY_BUFFER, new Float32Array([0, 0, 1, 0, 0, 1, 1, 1]), gl.STATIC_DRAW);
    gl.enableVertexAttribArray(0);
    gl.vertexAttribPointer(0, 2, gl.FLOAT, false, 0, 0);

    this.instances = gl.createBuffer()!;
    gl.bindBuffer(gl.ARRAY_BUFFER, this.instances);
    const bytes = RECT_STRIDE * 4;
    gl.enableVertexAttribArray(1);
    gl.vertexAttribPointer(1, 4, gl.FLOAT, false, bytes, 0);
    gl.vertexAttribDivisor(1, 1);
    gl.enableVertexAttribArray(2);
    gl.vertexAttribPointer(2, 4, gl.FLOAT, false, bytes, 16);
    gl.vertexAttribDivisor(2, 1);
  }

  /** Replaces the rect instance list (RECT_STRIDE floats each). */
  setRects(data: Float32Array) {
    const gl = this.gl;
    gl.bindBuffer(gl.ARRAY_BUFFER, this.instances);
    gl.bufferData(gl.ARRAY_BUFFER, data, gl.STATIC_DRAW);
    this.count = data.length / RECT_STRIDE;
  }

  /** Matches the backing store to the canvas' CSS size × devicePixelRatio. */
  resize() {
    const dpr = window.devicePixelRatio || 1;
    const w = Math.round(this.canvas.clientWidth * dpr);
    const h = Math.round(this.canvas.clientHeight * dpr);
    if (this.canvas.width !== w || this.canvas.height !== h) {
      this.canvas.width = w;
      this.canvas.height = h;
    }
  }

  draw(scrollX: number, scrollY: number, clear: [number, number, number]) {
    const gl = this.gl;
    gl.viewport(0, 0, this.canvas.width, this.canvas.height);
    gl.clearColor(clear[0], clear[1], clear[2], 1);
    gl.clear(gl.COLOR_BUFFER_BIT);
    gl.useProgram(this.program);
    gl.uniform2f(this.uViewport, this.canvas.clientWidth, this.canvas.clientHeight);
    gl.uniform2f(this.uScroll, scrollX, scrollY);
    gl.drawArraysInstanced(gl.TRIANGLE_STRIP, 0, 4, this.count);
  }
}

function link(gl: WebGL2RenderingContext, vs: string, fs: string): WebGLProgram {
  const program = gl.createProgram()!;
  for (const [type, src] of [[gl.VERTEX_SHADER, vs], [gl.FRAGMENT_SHADER, fs]] as const) {
    const shader = gl.createShader(type)!;
    gl.shaderSource(shader, src);
    gl.compileShader(shader);
    if (!gl.getShaderParameter(shader, gl.COMPILE_STATUS)) throw new Error(gl.getShaderInfoLog(shader) ?? "shader");
    gl.attachShader(program, shader);
  }
  gl.linkProgram(program);
  if (!gl.getProgramParameter(program, gl.LINK_STATUS)) throw new Error(gl.getProgramInfoLog(program) ?? "link");
  return program;
}
