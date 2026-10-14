// Opens every .docx the other specs saved in a hidden, private Microsoft Word instance
// (tools/oracle/word_check.py) and fails if Word rejects or has to repair any of them.
// Skipped when Word or uv isn't available, or with OX_SKIP_WORD=1.
import { execFileSync } from 'node:child_process';
import fs from 'node:fs';
import path from 'node:path';
import { test, expect, out, repo } from '../fixtures.js';

const hasUv = () => {
  try {
    execFileSync('uv', ['--version'], { stdio: 'ignore' });
    return true;
  } catch {
    return false;
  }
};

test('every saved document opens in Microsoft Word without repair', async () => {
  test.skip(process.env.OX_SKIP_WORD === '1' || !hasUv(), 'Word check disabled');
  test.setTimeout(180_000);
  const files = fs
    .readdirSync(out)
    .filter((f) => f.endsWith('.docx'))
    .map((f) => path.join(out, f));
  expect(files.length).toBeGreaterThanOrEqual(6);
  let report = '';
  try {
    report = execFileSync('uv', ['run', 'word_check.py', ...files], {
      cwd: path.join(repo, 'tools', 'oracle'),
      encoding: 'utf8',
    });
  } catch (e) {
    report = `${e.stdout ?? ''}${e.stderr ?? ''}`;
  }
  console.log(report);
  const lines = report.split('\n').filter((l) => /^(OK|FAIL)\s/.test(l));
  expect(lines).toHaveLength(files.length);
  expect(lines.filter((l) => l.startsWith('FAIL'))).toEqual([]);
  // Word sees the review content we wrote.
  expect(report).toMatch(/comments: \[\('[^']*', 'Two'\)\]/);
  expect(report).toContain("mailto:someone@example.com");
  expect(report).toMatch(/revisions: \[/);
});
