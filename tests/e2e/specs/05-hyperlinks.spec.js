import path from 'node:path';
import { test, expect, out, at } from '../fixtures.js';

test.describe('hyperlinks', () => {
  test('link a selection, read it at the caret, remove it', async ({ app }) => {
    await app.newDoc();
    await app.type('Visit our website today');
    await app.select(at(0, 10), at(0, 17));
    await app.key('k', { ctrl: true });
    expect((await app.state()).prompt.kind).toBe('Hyperlink');
    await app.promptText('example.com');
    let s = (await app.key('Enter')).state;
    expect(s.prompt).toBeNull();
    expect(s.links).toEqual([{ text: 'website', target: 'http://example.com' }]);

    s = (await app.select(at(0, 12))).state;
    expect(s.link_at_caret).toBe('http://example.com');

    s = (await app.command('remove_link')).state;
    expect(s.links).toEqual([]);
    await app.key('z', { ctrl: true });
    expect((await app.state()).links).toHaveLength(1);
  });

  test('insert a link at the caret, save and reopen', async ({ app }) => {
    await app.newDoc();
    await app.type('Mail ');
    await app.key('k', { ctrl: true });
    await app.promptText('someone@example.com');
    await app.key('Enter');
    let s = await app.state();
    expect(s.paragraphs[0].text).toBe('Mail someone@example.com');
    expect(s.links).toEqual([{ text: 'someone@example.com', target: 'mailto:someone@example.com' }]);

    const docx = path.join(out, 'hyperlinks.docx');
    await app.cmd({ op: 'save_as', path: docx });
    await app.newDoc();
    s = (await app.cmd({ op: 'open', path: docx })).state;
    expect(s.links).toEqual([{ text: 'someone@example.com', target: 'mailto:someone@example.com' }]);
  });
});
