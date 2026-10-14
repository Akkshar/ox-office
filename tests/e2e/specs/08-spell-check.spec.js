import { test, expect, at } from '../fixtures.js';

test.describe('spell check', () => {
  test('flags misspellings and fixes one from the suggestions', async ({ app }) => {
    await app.newDoc();
    await app.type('Thsi is a tset of the spell checker. ');
    let words = (await app.cmd({ op: 'misspellings', ...at(0) })).result;
    expect(words).toEqual(['Thsi', 'tset']);

    const suggestions = (await app.cmd({ op: 'suggest', ...at(0, 2) })).result;
    expect(suggestions).toContain('This');
    await app.command(`spell_fix:${suggestions.indexOf('This')}`);
    expect((await app.texts())[0]).toBe('This is a tset of the spell checker. ');

    words = (await app.cmd({ op: 'misspellings', ...at(0) })).result;
    expect(words).toEqual(['tset']);
  });

  test('ignore all (this session only)', async ({ app }) => {
    await app.newDoc();
    await app.type('An oxofficeword appears here. ');
    expect((await app.cmd({ op: 'misspellings', ...at(0) })).result).toEqual(['oxofficeword']);
    await app.cmd({ op: 'suggest', ...at(0, 5) });
    await app.command('spell_ignore');
    expect((await app.cmd({ op: 'misspellings', ...at(0) })).result).toEqual([]);
  });

  test('can be switched off', async ({ app }) => {
    const s = (await app.command('toggle_spell')).state;
    expect(s.spell_check).toBe(false);
    await app.command('toggle_spell');
  });
});
