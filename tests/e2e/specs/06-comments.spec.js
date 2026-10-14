import path from 'node:path';
import { test, expect, out, at } from '../fixtures.js';

test.describe('comments', () => {
  test('add on a selection, show in the pane, select from its balloon', async ({ app }) => {
    await app.newDoc();
    await app.type('Please review this sentence.');
    await app.select(at(0, 7), at(0, 13));
    await app.key('m', { ctrl: true, alt: true });
    expect((await app.state()).prompt.kind).toBe('Comment');
    await app.promptText('Is this clear?');
    let s = (await app.key('Enter')).state;
    expect(s.comments).toHaveLength(1);
    expect(s.comments[0]).toMatchObject({
      text: 'Is this clear?',
      start: { block: 0, offset: 7 },
      end: { block: 0, offset: 13 },
    });
    expect(s.comments[0].author.length).toBeGreaterThan(0);
    expect(s.comments_pane).toBe(true);

    // Draw a frame so the balloons are laid out, then click the balloon.
    await app.cmd({ op: 'screenshot', path: path.join(out, 'comments.png') });
    const balloons = (await app.cmd({ op: 'balloons' })).result;
    expect(balloons).toHaveLength(1);
    await app.select(at(0, 0));
    const b = balloons[0];
    s = (await app.cmd({ op: 'click', x: b.x + b.w / 2, y: b.y + b.h / 2 })).state;
    expect(s.selection.text).toBe('review');
  });

  test('delete (undoable), save and reopen', async ({ app }) => {
    await app.newDoc();
    await app.type('First comment here. Second one.');
    await app.select(at(0, 0), at(0, 5));
    await app.command('comment');
    await app.promptText('One');
    await app.key('Enter');
    await app.select(at(0, 20), at(0, 26));
    await app.command('comment');
    await app.promptText('Two');
    await app.key('Enter');
    expect((await app.state()).comments.map((c) => c.text)).toEqual(['One', 'Two']);

    await app.select(at(0, 2));
    let s = (await app.command('delete_comment')).state;
    expect(s.comments.map((c) => c.text)).toEqual(['Two']);
    await app.key('z', { ctrl: true });
    expect((await app.state()).comments).toHaveLength(2);
    await app.select(at(0, 2));
    await app.command('delete_comment');

    const docx = path.join(out, 'comments.docx');
    await app.cmd({ op: 'save_as', path: docx });
    await app.newDoc();
    s = (await app.cmd({ op: 'open', path: docx })).state;
    expect(s.comments.map((c) => c.text)).toEqual(['Two']);
    expect(s.comments[0].start).toMatchObject({ block: 0, offset: 20 });
  });
});
