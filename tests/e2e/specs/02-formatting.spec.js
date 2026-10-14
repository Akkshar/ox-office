import path from 'node:path';
import { test, expect, out, at } from '../fixtures.js';

test.describe('formatting', () => {
  test('bold, italic, underline on a selection', async ({ app }) => {
    await app.newDoc();
    await app.type('Format these words');
    await app.select(at(0, 7), at(0, 12));
    await app.key('b', { ctrl: true });
    await app.key('i', { ctrl: true });
    await app.key('u', { ctrl: true });
    const f = (await app.state()).format;
    expect(f).toMatchObject({ bold: true, italic: true, underline: true });
    await app.select(at(0, 1));
    expect((await app.state()).format.bold).toBe(false);
  });

  test('styles, alignment, lists, font size', async ({ app }) => {
    await app.newDoc();
    await app.type('A heading');
    await app.command('style:Heading1');
    await app.key('Enter');
    await app.type('Centered body text');
    await app.key('e', { ctrl: true });
    await app.key('Enter');
    await app.type('A bullet');
    await app.key('l', { ctrl: true, shift: true });
    let s = await app.state();
    expect(s.paragraphs[0].style).toBe('Heading1');
    expect(s.format.bullets).toBe(true);
    await app.select(at(1, 2));
    expect((await app.state()).format.align).toBe('center');

    await app.select(at(1, 0), at(1, 8));
    const size = (await app.state()).format.size;
    await app.key(']', { ctrl: true });
    expect((await app.state()).format.size).toBeGreaterThan(size);

    const docx = path.join(out, 'formatting.docx');
    await app.cmd({ op: 'save_as', path: docx });
    await app.newDoc();
    s = (await app.cmd({ op: 'open', path: docx })).state;
    expect(s.paragraphs[0].style).toBe('Heading1');
    expect(s.paragraphs.map((p) => p.text)).toEqual(['A heading', 'Centered body text', 'A bullet']);
  });
});
