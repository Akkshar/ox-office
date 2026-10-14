// Starts ox-office with its automation port (hidden window) and gives tests an `app` handle.
//
// OX_EXE overrides the binary (default: target/release/ox-office.exe).
import { test as base, expect } from '@playwright/test';
import { spawn } from 'node:child_process';
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const here = path.dirname(fileURLToPath(import.meta.url));
export const repo = path.resolve(here, '..', '..');
export const corpus = path.join(repo, 'corpus', 'self');
/** Files saved by tests (checked in Word by word-compat.spec.js). */
export const out = path.join(here, 'out');
fs.mkdirSync(out, { recursive: true });

const exe = process.env.OX_EXE ?? path.join(repo, 'target', 'release', 'ox-office.exe');

/** A position in the document: body paragraph `block`, or a table cell paragraph. */
export const at = (block, offset = 0, cell = undefined) => ({ block, offset, ...(cell ? { cell } : {}) });

class App {
  constructor(request) {
    this.request = request;
  }

  /** Sends one automation command; fails the test unless it succeeds (or `allowError`). */
  async cmd(body, { allowError = false } = {}) {
    const res = await this.request.post('/cmd', { data: body });
    expect(res.ok(), `HTTP ${res.status()} for ${JSON.stringify(body)}`).toBeTruthy();
    const json = await res.json();
    if (!allowError) {
      expect(json.ok, `${body.op} failed: ${json.error}`).toBe(true);
    }
    return json;
  }

  async state() {
    return (await this.cmd({ op: 'state' })).state;
  }
  async newDoc() {
    return this.cmd({ op: 'new' });
  }
  async type(text) {
    return this.cmd({ op: 'type', text });
  }
  /** A key with modifiers, e.g. key('b', { ctrl: true }). */
  async key(key, mods = {}, times = 1) {
    return this.cmd({ op: 'key', key, ...mods, times });
  }
  async command(id) {
    return this.cmd({ op: 'command', id });
  }
  async select(anchor, focus = anchor) {
    return this.cmd({ op: 'select', anchor, focus });
  }
  async promptText(text) {
    return this.cmd({ op: 'prompt_text', text });
  }
  async texts() {
    return (await this.state()).paragraphs.map((p) => p.text);
  }
}

export const test = base.extend({
  app: [
    async ({ playwright }, use, workerInfo) => {
      expect(fs.existsSync(exe), `build the app first: ${exe}`).toBeTruthy();
      const port = 47300 + workerInfo.workerIndex;
      const proc = spawn(exe, ['--automation', String(port)], { stdio: 'ignore' });
      const request = await playwright.request.newContext({ baseURL: `http://127.0.0.1:${port}` });
      let up = false;
      for (let i = 0; i < 100 && !up; i++) {
        up = await request
          .get('/health')
          .then((r) => r.ok())
          .catch(() => false);
        if (!up) await new Promise((r) => setTimeout(r, 100));
      }
      expect(up, 'app automation port did not come up').toBeTruthy();
      await use(new App(request));
      await request.post('/cmd', { data: { op: 'quit' } }).catch(() => {});
      await request.dispose();
      setTimeout(() => proc.kill(), 1000).unref();
    },
    { scope: 'worker' },
  ],
});

export { expect };
