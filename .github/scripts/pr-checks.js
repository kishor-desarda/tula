// Quick pull request checks (.github/workflows/pr-checks.yml). None is a required check.
// 1. One pull request per issue: no other open, lower-numbered pull request closes the same issue.
// 2. Changed expectations are explained: a pull request that removes or changes lines with
//    numbers in existing tests (expected amounts) says why on a `Test change:` line.

const { closingRefs } = require('./claim.js');

const TEST_PATH = /^(tests\/|compliance\/[^/]+\/tests\/)/;

// Removed lines of a unified diff that contain a digit (an expected amount, account or date).
function removedNumberLines(patch) {
  return (patch || '')
    .split('\n')
    .filter((l) => l.startsWith('-') && !l.startsWith('---') && /\d/.test(l));
}

// A `Test change:` line with a reason, outside HTML comments (the template's example is one).
function hasTestChangeLine(body) {
  const visible = (body || '').replace(/<!--[\s\S]*?-->/g, '');
  return /^\s*Test change:\s*\S/im.test(visible);
}

async function run({ github, context, core }) {
  const repo = context.repo;
  const pr = context.payload.pull_request;
  const failures = [];

  // 1. Duplicate pull requests for one issue.
  const refs = closingRefs(pr.body);
  if (refs.length) {
    const open = await github.paginate(github.rest.pulls.list, { ...repo, state: 'open', per_page: 100 });
    for (const n of refs) {
      const earlier = open.filter((p) => p.number < pr.number && closingRefs(p.body).includes(n));
      if (earlier.length) {
        failures.push(`Issue #${n} is already closed by open pull request #${earlier.map((p) => p.number).join(', #')}. Work there, or explain here why a second one is needed.`);
      }
    }
  }

  // 2. Changed test expectations need a reason.
  const files = await github.paginate(github.rest.pulls.listFiles, { ...repo, pull_number: pr.number, per_page: 100 });
  const touched = files
    .filter((f) => TEST_PATH.test(f.filename) && f.status !== 'added')
    .filter((f) => removedNumberLines(f.patch).length > 0)
    .map((f) => f.filename);
  if (touched.length && !hasTestChangeLine(pr.body)) {
    failures.push(
      `This pull request changes existing test expectations in ${touched.join(', ')}. ` +
        'Add a line `Test change: <why the old numbers were wrong>` to the description.',
    );
  }

  if (failures.length) {
    await core.summary.addHeading('PR checks').addList(failures).write();
    core.setFailed(failures.join('\n'));
  } else {
    core.info('All PR checks passed.');
  }
}

module.exports = run;
module.exports.removedNumberLines = removedNumberLines;
module.exports.hasTestChangeLine = hasTestChangeLine;
module.exports.TEST_PATH = TEST_PATH;
