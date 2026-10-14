import { test, expect, at } from '../fixtures.js';

test.describe('find & replace', () => {
  test('find with live matches, next, match case', async ({ app }) => {
    await app.newDoc();
    await app.type('the cat and the Cat and the dog');
    await app.select(at(0, 0));
    await app.key('f', { ctrl: true });
    let s = await app.state();
    expect(s.prompt.kind).toBe('Find');

    s = (await app.promptText('cat')).state;
    expect(s.find_matches).toBe(2);
    expect(s.selection.text).toBe('cat');
    expect(s.prompt.status).toBe('1 of 2');

    s = (await app.key('Enter')).state;
    expect(s.selection.text).toBe('Cat');
    expect(s.prompt.status).toBe('2 of 2');

    s = (await app.key('F3', { shift: true })).state;
    expect(s.selection.text).toBe('cat');

    s = (await app.key('c', { alt: true })).state;
    expect(s.prompt.match_case).toBe(true);
    expect(s.find_matches).toBe(1);

    s = (await app.key('Escape')).state;
    expect(s.prompt).toBeNull();
  });

  test('replace next and replace all, undoable', async ({ app }) => {
    await app.newDoc();
    await app.type('the cat and the Cat and the dog');
    await app.select(at(0, 0));
    await app.key('h', { ctrl: true });
    await app.promptText('cat');
    await app.key('Tab');
    await app.promptText('bird');
    await app.key('Enter'); // replaces the selected first match
    expect(await app.texts()).toEqual(['the bird and the Cat and the dog']);

    await app.key('Tab');
    await app.key('Backspace', {}, 3);
    await app.promptText('the');
    await app.key('Tab');
    await app.key('Backspace', {}, 4);
    await app.promptText('a');
    const s = (await app.key('a', { alt: true })).state;
    expect(s.prompt.status).toBe('Replaced 3');
    expect(await app.texts()).toEqual(['a bird and a Cat and a dog']);

    await app.key('z', { ctrl: true });
    expect(await app.texts()).toEqual(['the bird and the Cat and the dog']);
    await app.key('Escape');
  });
});
