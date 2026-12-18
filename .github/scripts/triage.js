// Issue triage (.github/workflows/triage.yml):
// - a new issue gets the area label chosen in its form, or `needs-triage` without one;
// - a bug report whose reproduction section is missing or very short gets `needs-info` and a
//   comment asking for the request and configuration;
// - when the author replies, `needs-info` comes off;
// - a daily sweep closes `needs-info` issues with no activity for 14 days.

const AREAS = {
  'General ledger': 'area: ledger',
  'Payables and receivables': 'area: payables-receivables',
  'Tax': 'area: tax',
  'Inventory and materials': 'area: inventory',
  'Sales and revenue': 'area: sales',
  'Controlling, production and projects': 'area: controlling',
  'Assets, leases and real estate': 'area: assets',
  'People, grants and expenses': 'area: people',
  'Treasury and group': 'area: treasury',
  'Controls, reporting and compliance packs': 'area: compliance',
  'Python bindings': 'area: python',
  'Build, tests or documentation': 'area: build',
};

const NEEDS_INFO = 'needs-info';
const NEEDS_TRIAGE = 'needs-triage';
const STALE_DAYS = 14;
const MIN_REPRO_CHARS = 40;
const MARKER = '<!-- triage:needs-info -->';

// Text under a `### <heading>` of an issue form, or null when the form has no such section.
function section(body, heading) {
  const lines = (body || '').split(/\r?\n/);
  const start = lines.findIndex((l) => l.trim() === `### ${heading}`);
  if (start < 0) return null;
  const out = [];
  for (const l of lines.slice(start + 1)) {
    if (/^###\s/.test(l)) break;
    out.push(l);
  }
  const text = out.join('\n').trim();
  return text === '_No response_' ? '' : text;
}

// The area label chosen in the form, or null.
function areaLabel(body) {
  const area = section(body, 'Area');
  return area && AREAS[area] ? AREAS[area] : null;
}

// A bug report (it has a reproduction section) whose reproduction is empty or very short.
function isShortBugReport(body) {
  const repro = section(body, 'How to reproduce');
  if (repro === null) return false;
  const text = repro.replace(/```[a-z]*\n?/g, '').trim();
  return text.length < MIN_REPRO_CHARS;
}

async function addLabels(github, repo, number, labels) {
  if (labels.length) await github.rest.issues.addLabels({ ...repo, issue_number: number, labels });
}

async function onOpened({ github, context }) {
  const repo = context.repo;
  const issue = context.payload.issue;
  if (issue.pull_request) return;
  const labels = [];
  const area = areaLabel(issue.body);
  labels.push(area || NEEDS_TRIAGE);
  if (isShortBugReport(issue.body)) {
    labels.push(NEEDS_INFO);
    await github.rest.issues.createComment({
      ...repo,
      issue_number: issue.number,
      body:
        `${MARKER}\nThanks for the report. To look into it we need a way to reproduce it: the ` +
        'request (JSON or Rust) and the configuration, or a failing test, and the result you ' +
        `expected. Please add them here. Without a reply, this issue closes after ${STALE_DAYS} days.`,
    });
  }
  await addLabels(github, repo, issue.number, labels);
}

async function onComment({ github, context }) {
  const issue = context.payload.issue;
  const comment = context.payload.comment;
  if (issue.pull_request || comment.user.login !== issue.user.login) return;
  if (!issue.labels.some((l) => l.name === NEEDS_INFO)) return;
  await github.rest.issues.removeLabel({ ...context.repo, issue_number: issue.number, name: NEEDS_INFO });
}

async function sweep({ github, context, core }, now = Date.now()) {
  const repo = context.repo;
  const issues = await github.paginate(github.rest.issues.listForRepo, {
    ...repo,
    state: 'open',
    labels: NEEDS_INFO,
    per_page: 100,
  });
  const cutoff = now - STALE_DAYS * 24 * 3600 * 1000;
  for (const issue of issues) {
    if (issue.pull_request || Date.parse(issue.updated_at) > cutoff) continue;
    await github.rest.issues.createComment({
      ...repo,
      issue_number: issue.number,
      body: `Closing for now: the reproduction details were not added within ${STALE_DAYS} days. Reply with them and the issue can be reopened.`,
    });
    await github.rest.issues.update({ ...repo, issue_number: issue.number, state: 'closed', state_reason: 'not_planned' });
    core.info(`closed #${issue.number}`);
  }
}

async function run(ctx) {
  const { context } = ctx;
  if (context.eventName === 'issues' && context.payload.action === 'opened') return onOpened(ctx);
  if (context.eventName === 'issue_comment' && context.payload.action === 'created') return onComment(ctx);
  if (context.eventName === 'schedule' || context.eventName === 'workflow_dispatch') return sweep(ctx);
}

module.exports = run;
module.exports.section = section;
module.exports.areaLabel = areaLabel;
module.exports.isShortBugReport = isShortBugReport;
module.exports.AREAS = AREAS;
