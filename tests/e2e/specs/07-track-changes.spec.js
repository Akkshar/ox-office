import path from 'node:path';
import { test, expect, out, at } from '../fixtures.js';

/** Puts tracked edits into a fresh "The quick fox." document. */
async function trackedEdits(app) {
  await app.newDoc();
  await app.type('The quick fox.');
  let s = (await app.key('t', { ctrl: true, shift: true })).state;
  expect(s.tracking).toBe(true);
  await app.select(at(0, 10));
  await app.type('brown ');
  await app.select(at(0, 0), at(0, 4));
  s = (await app.key('Backspace')).state;
  expect(s.revisions).toBe(true);
  // "The " is now deleted text (one object) followed by the inserted word.
  expect(s.paragraphs[0].text).toBe('￼quick brown fox.');
  return s;
}

test.describe('track changes', () => {
  test('records insertions and deletions; reject all restores', async ({ app }) => {
    await trackedEdits(app);
    const s = (await app.command('reject_all')).state;
    expect(s.paragraphs[0].text).toBe('The quick fox.');
    expect(s.revisions).toBe(false);
  });

  test('accept all keeps the edits', async ({ app }) => {
    await trackedEdits(app);
    const s = (await app.command('accept_all')).state;
    expect(s.paragraphs[0].text).toBe('quick brown fox.');
    expect(s.revisions).toBe(false);
  });

  test('markup shows deleted text struck through, or hides it', async ({ app }) => {
    await trackedEdits(app);
    let text = (await app.cmd({ op: 'page_text', page: 0 })).result.join('');
    expect(text).toContain('The');
    expect(text).toContain('brown');
    await app.command('show_markup');
    expect((await app.state()).hide_markup).toBe(true);
    text = (await app.cmd({ op: 'page_text', page: 0 })).result.join('');
    expect(text).not.toContain('The');
    await app.command('show_markup');
  });

  test('revisions survive save and reopen; tracking can be turned off', async ({ app }) => {
    await trackedEdits(app);
    const docx = path.join(out, 'track-changes.docx');
    await app.cmd({ op: 'save_as', path: docx });
    await app.newDoc();
    let s = (await app.cmd({ op: 'open', path: docx })).state;
    expect(s.revisions).toBe(true);
    expect(s.tracking).toBe(true); // w:trackRevisions was saved in settings.xml
    s = (await app.key('t', { ctrl: true, shift: true })).state;
    expect(s.tracking).toBe(false);
    // Positions are byte offsets; the deleted "The " is one 3-byte placeholder.
    const bad = await app.cmd({ op: 'select', anchor: at(0, 1) }, { allowError: true });
    expect(bad.error).toContain('not a character boundary');
    await app.select(at(0, 3));
    await app.type('X');
    expect((await app.state()).paragraphs[0].text).toBe('￼Xquick brown fox.');
  });
});
