import fs from 'node:fs';
import path from 'node:path';
import { test, expect, out, at } from '../fixtures.js';

test.describe('basics', () => {
  test('runs hidden: no visible window, nothing on the desktop', async ({ app }) => {
    const s = await app.state();
    expect(s.window.visible).toBe(false);
    expect(s.pages).toBe(1);
  });

  test('typing, Enter, undo and redo', async ({ app }) => {
    await app.newDoc();
    await app.type('Hello world');
    await app.key('Enter');
    await app.type('Second line');
    expect(await app.texts()).toEqual(['Hello world', 'Second line']);
    expect((await app.state()).dirty).toBe(true);

    const before = await app.texts();
    await app.key('z', { ctrl: true });
    expect(await app.texts()).not.toEqual(before);
    await app.key('y', { ctrl: true });
    expect(await app.texts()).toEqual(before);
  });

  test('selection, delete and paste-free editing', async ({ app }) => {
    await app.newDoc();
    await app.type('one two three');
    await app.select(at(0, 4), at(0, 8));
    expect((await app.state()).selection.text).toBe('two ');
    await app.key('Backspace');
    expect(await app.texts()).toEqual(['one three']);
    await app.key('Home');
    await app.key('Delete', {}, 4);
    expect(await app.texts()).toEqual(['three']);
  });

  test('save, reopen and export PDF', async ({ app }) => {
    await app.newDoc();
    await app.type('Saved by the end-to-end tests & checked in Word.');
    const docx = path.join(out, 'basics.docx');
    const s = (await app.cmd({ op: 'save_as', path: docx })).state;
    expect(s.dirty).toBe(false);
    expect(s.title).toContain('basics.docx');

    await app.newDoc();
    const opened = (await app.cmd({ op: 'open', path: docx })).state;
    expect(opened.paragraphs[0].text).toBe('Saved by the end-to-end tests & checked in Word.');

    const pdf = path.join(out, 'basics.pdf');
    await app.cmd({ op: 'export_pdf', path: pdf });
    expect(fs.readFileSync(pdf).subarray(0, 5).toString()).toBe('%PDF-');
  });

  test('screenshots render the app frame (not the screen)', async ({ app }) => {
    const png = path.join(out, 'basics.png');
    await app.cmd({ op: 'screenshot', path: png });
    expect(fs.statSync(png).size).toBeGreaterThan(10_000);
  });

  test('opening a missing file reports an error instead of a dialog', async ({ app }) => {
    const r = await app.cmd({ op: 'open', path: path.join(out, 'nope.docx') }, { allowError: true });
    expect(r.ok).toBe(false);
    expect(r.error).toContain("Couldn't open document");
  });
});
