// Unit tests for the bot scripts: node --test .github/scripts/test/scripts.test.js
const test = require('node:test');
const assert = require('node:assert');
const triage = require('../triage.js');
const claim = require('../claim.js');
const checks = require('../pr-checks.js');

const bugForm = (area, repro) =>
  `### What happened\n\nWrong tax\n\n### What you expected\n\n18%\n\n### How to reproduce\n\n${repro}\n\n### Area\n\n${area}\n\n### Version or commit\n\n_No response_`;

test('area label comes from the form', () => {
  assert.strictEqual(triage.areaLabel(bugForm('Tax', 'x')), 'area: tax');
  assert.strictEqual(triage.areaLabel(bugForm('Not sure', 'x')), null);
  assert.strictEqual(triage.areaLabel('free text issue'), null);
});

test('every area option of the bug form has a label', () => {
  const fs = require('node:fs');
  const path = require('node:path');
  const form = fs.readFileSync(path.join(__dirname, '../../ISSUE_TEMPLATE/bug_report.yml'), 'utf8');
  const block = form.slice(form.indexOf('id: area'), form.indexOf('id: version'));
  const options = [...block.matchAll(/^ {8}- (.+)$/gm)].map((m) => m[1]).filter((o) => o !== 'Not sure');
  assert.ok(options.length > 5, 'area options found');
  for (const o of options) assert.ok(triage.AREAS[o], `no label for area "${o}"`);
});

test('short or missing reproduction is detected', () => {
  assert.strictEqual(triage.isShortBugReport(bugForm('Tax', '_No response_')), true);
  assert.strictEqual(triage.isShortBugReport(bugForm('Tax', '```rust\npost it\n```')), true);
  const long = '```rust\n' + 'let r = journal("JE", d(2026, 6, 1), "INR", &[("111400", None, "100")]);\n' + '```';
  assert.strictEqual(triage.isShortBugReport(bugForm('Tax', long)), false);
  assert.strictEqual(triage.isShortBugReport('### The business need\n\nmore reports'), false);
});

test('claim commands', () => {
  assert.strictEqual(claim.command('/claim'), 'claim');
  assert.strictEqual(claim.command('  /Unclaim please'), 'unclaim');
  assert.strictEqual(claim.command('I will /claim later'), null);
  assert.strictEqual(claim.command('/claimed'), null);
});

test('closing references', () => {
  assert.deepStrictEqual(claim.closingRefs('Closes #12, fixes #3 and resolves: #7. See #9.'), [12, 3, 7]);
  assert.deepStrictEqual(claim.closingRefs('Related to #4'), []);
});

test('removed lines with numbers', () => {
  const patch = '--- a/x\n+++ b/x\n@@ -1,3 +1,3 @@\n-assert_eq!(x, dec("100"));\n+assert_eq!(x, dec("101"));\n-// comment\n context';
  assert.deepStrictEqual(checks.removedNumberLines(patch), ['-assert_eq!(x, dec("100"));']);
  assert.strictEqual(checks.TEST_PATH.test('tests/tax_core.rs'), true);
  assert.strictEqual(checks.TEST_PATH.test('compliance/india/tests/pack.rs'), true);
  assert.strictEqual(checks.TEST_PATH.test('src/tax.rs'), false);
});

test('test change line', () => {
  assert.strictEqual(checks.hasTestChangeLine('Fix\n\nTest change: the old rate was wrong'), true);
  assert.strictEqual(checks.hasTestChangeLine('Test change:'), false);
  assert.strictEqual(checks.hasTestChangeLine('no reason'), false);
  const template = '<!-- explain:\nTest change: <why the old numbers were wrong>\n-->\n## Checklist';
  assert.strictEqual(checks.hasTestChangeLine(template), false, 'the template example does not count');
});
