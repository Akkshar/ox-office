import { execFileSync } from 'node:child_process';
import fs from 'node:fs';
import path from 'node:path';
import { test, expect, out, at } from '../fixtures.js';

// The tar that comes with Windows reads and writes zip files.
const tar = (...args) =>
  execFileSync(path.join(process.env.SystemRoot, 'System32', 'tar.exe'), args, { encoding: 'utf8' });
const part = (docx, name) => tar('-xOf', docx, name);

/** Writes a Word file with only the parts it needs. */
function build(name, body) {
  const ns = 'http://schemas.openxmlformats.org';
  const dir = path.join(out, name);
  const parts = {
    '[Content_Types].xml': `<Types xmlns="${ns}/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/></Types>`,
    '_rels/.rels': `<Relationships xmlns="${ns}/package/2006/relationships"><Relationship Id="rId1" Type="${ns}/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/></Relationships>`,
    'word/document.xml': `<w:document xmlns:w="${ns}/wordprocessingml/2006/main"><w:body>${body}</w:body></w:document>`,
  };
  for (const [file, xml] of Object.entries(parts)) {
    fs.mkdirSync(path.dirname(path.join(dir, file)), { recursive: true });
    fs.writeFileSync(path.join(dir, file), xml);
  }
  const docx = path.join(out, `${name}-original.docx`);
  tar('--format', 'zip', '-cf', docx, '-C', dir, ...Object.keys(parts));
  return docx;
}

test.describe('unusual files', () => {
  test('a document without a paragraph gets one with the first edit', async ({ app }) => {
    const original = build('empty', '<w:sectPr><w:pgSz w:w="12240" w:h="15840"/></w:sectPr>');
    const xml = part(original, 'word/document.xml');
    let s = (await app.cmd({ op: 'open', path: original })).state;
    expect(s.paragraphs).toEqual([]);
    expect(s.pages).toBe(1);

    // Nothing to delete, and no reason to change the file.
    s = (await app.key('Backspace')).state;
    expect(s).toMatchObject({ paragraphs: [], dirty: false, can_undo: false });
    const copy = path.join(out, 'empty-copy.docx');
    await app.cmd({ op: 'save_as', path: copy });
    expect(part(copy, 'word/document.xml')).toBe(xml);

    await app.type('One\nTwo');
    expect(await app.texts()).toEqual(['One', 'Two']);
    const docx = path.join(out, 'empty-edited.docx');
    await app.cmd({ op: 'save_as', path: docx });
    s = (await app.cmd({ op: 'open', path: docx })).state;
    expect(s.paragraphs.map((p) => p.text)).toEqual(['One', 'Two']);

    // One undo leads back to the file as it was.
    await app.cmd({ op: 'open', path: original });
    await app.type('One');
    s = (await app.key('z', { ctrl: true })).state;
    expect(s).toMatchObject({ paragraphs: [], dirty: false, can_undo: false });

    // The other commands work as well.
    s = (await app.cmd({ op: 'insert_table', rows: 2, cols: 2 })).state;
    expect(s.tables).toBe(1);
    s = (await app.key('z', { ctrl: true })).state;
    expect(s).toMatchObject({ paragraphs: [], tables: 0, dirty: false });
    s = (await app.key('b', { ctrl: true })).state;
    expect(s.dirty).toBe(false);
    await app.key('k', { ctrl: true });
    await app.promptText('example.com');
    s = (await app.key('Enter')).state;
    expect(s.links).toEqual([{ text: 'example.com', target: 'http://example.com' }]);
  });

  test('a refused link leaves nothing in the file', async ({ app }) => {
    const original = build('refused-link', ['One', 'Two'].map((t) => `<w:p><w:r><w:t>${t}</w:t></w:r></w:p>`).join(''));
    await app.cmd({ op: 'open', path: original });
    await app.select(at(0, 1), at(1, 1));
    await app.key('k', { ctrl: true });
    await app.promptText('example.com');
    let s = (await app.key('Enter')).state;
    expect(s.status).toBe('Select text within one paragraph to link it');
    expect(s).toMatchObject({ links: [], dirty: false });
    const docx = path.join(out, 'refused-link.docx');
    await app.cmd({ op: 'save_as', path: docx });
    expect(tar('-tf', docx).trim().split(/\r?\n/).sort()).toEqual(tar('-tf', original).trim().split(/\r?\n/).sort());

    await app.select(at(1, 0), at(1, 3));
    await app.key('k', { ctrl: true });
    await app.promptText('example.com');
    s = (await app.key('Enter')).state;
    expect(s.links).toEqual([{ text: 'Two', target: 'http://example.com' }]);
    await app.cmd({ op: 'save_as', path: docx });
    expect(part(docx, 'word/_rels/document.xml.rels').match(/http:\/\/example\.com/g)).toHaveLength(1);
    expect(part(docx, 'word/styles.xml')).toContain('w:styleId="Hyperlink"');
  });
});
