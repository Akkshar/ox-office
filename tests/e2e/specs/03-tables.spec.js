import path from 'node:path';
import { test, expect, out } from '../fixtures.js';

const cells = (s) => s.paragraphs.filter((p) => p.cell);

test.describe('tables', () => {
  test('insert, fill with Tab, grow and shrink, save', async ({ app }) => {
    await app.newDoc();
    await app.type('Quarterly results');
    await app.cmd({ op: 'insert_table', rows: 2, cols: 3 });
    let s = await app.state();
    expect(s.tables).toBe(1);
    expect(cells(s)).toHaveLength(6);
    expect(s.selection.focus.cell).toEqual([0, 0, 0]);

    for (const t of ['Region', 'Q1', 'Q2', 'North', '120', '135']) {
      await app.type(t);
      await app.key('Tab');
    }
    // Tab in the last cell added a row.
    s = await app.state();
    expect(cells(s)).toHaveLength(9);
    expect(s.selection.focus.cell).toEqual([2, 0, 0]);
    await app.type('South');

    await app.command('col_right');
    expect(cells(await app.state())).toHaveLength(12);
    await app.command('delete_col');
    await app.command('row_above');
    expect(cells(await app.state())).toHaveLength(12);
    await app.command('delete_row');
    s = await app.state();
    expect(cells(s)).toHaveLength(9);
    expect(cells(s).map((c) => c.text)).toEqual(
      ['Region', 'Q1', 'Q2', 'North', '120', '135', 'South', '', ''],
    );

    const docx = path.join(out, 'tables.docx');
    await app.cmd({ op: 'save_as', path: docx });
    await app.newDoc();
    s = (await app.cmd({ op: 'open', path: docx })).state;
    expect(s.tables).toBe(1);
    expect(cells(s).map((c) => c.text).slice(0, 3)).toEqual(['Region', 'Q1', 'Q2']);
  });

  test('delete table', async ({ app }) => {
    await app.newDoc();
    await app.cmd({ op: 'insert_table', rows: 2, cols: 2 });
    await app.command('delete_table');
    expect((await app.state()).tables).toBe(0);
  });
});
