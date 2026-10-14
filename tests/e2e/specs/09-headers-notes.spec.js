import fs from 'node:fs';
import path from 'node:path';
import { test, expect, corpus, out } from '../fixtures.js';

// corpus/self/notes.docx is made by Word (tools/oracle/make_samples.py --only notes): a
// first-page header, "Page X of Y" headers, a centred "Footer — X", 8 footnotes, 2 endnotes.
const notes = path.join(corpus, 'notes.docx');

test.describe('headers, footers and notes', () => {
  test.skip(!fs.existsSync(notes), 'run make_samples.py --only notes first');

  test('headers and footers with page numbers', async ({ app }) => {
    const s = (await app.cmd({ op: 'open', path: notes })).state;
    expect(s.pages).toBe(3);
    const page = async (i) => (await app.cmd({ op: 'page_text', page: i })).result.join('');
    const [p1, p2, p3] = [await page(0), await page(1), await page(2)];
    expect(p1).toContain('First page header');
    expect(p1).not.toContain('Page 1 of 3');
    expect(p2).toContain('Page 2 of 3');
    expect(p2).toContain('Footer — 2');
    expect(p3).toContain('Page 3 of 3');
    expect(p3).toContain('Footer — 3');
  });

  test('footnotes at the page bottom, endnotes after the text', async ({ app }) => {
    await app.cmd({ op: 'open', path: notes });
    const runs = async (i) => (await app.cmd({ op: 'page_text', page: i })).result;
    const first = await runs(0);
    // Reference marks and note numbers are drawn as their own runs.
    expect(first.filter((r) => r === '1')).toHaveLength(2);
    expect(first.filter((r) => r === '3')).toHaveLength(2);
    const last = await runs(2);
    expect(last).toContain('i');
    expect(last).toContain('ii');
    await app.cmd({ op: 'export_pdf', path: path.join(out, 'notes.pdf') });
  });
});
