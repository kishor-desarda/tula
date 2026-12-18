// Claiming issues (.github/workflows/claim.yml):
// - `/claim` in an issue comment assigns the commenter, unless someone else already has it;
// - `/unclaim` releases it;
// - a daily sweep claims an unassigned issue for the author of an open pull request that closes
//   it (`Closes #N`, `Fixes #N`), and releases claims with no activity for 30 days and no open
//   pull request. (Done by the sweep, not on each pull request event: GitHub restricts the
//   pull_request_target trigger on public repositories.)

const STALE_DAYS = 30;

// The command a comment starts with: 'claim', 'unclaim' or null.
function command(body) {
  const m = /^\s*\/(claim|unclaim)\b/i.exec(body || '');
  return m ? m[1].toLowerCase() : null;
}

// Issue numbers a pull request body closes (`closes #12`, `Fixes #3`, `resolved #7`).
function closingRefs(body) {
  const out = new Set();
  const re = /\b(?:close[sd]?|fix(?:e[sd])?|resolve[sd]?)\s*:?\s+#(\d+)\b/gi;
  let m;
  while ((m = re.exec(body || ''))) out.add(Number(m[1]));
  return [...out];
}

async function reply(github, repo, number, body) {
  await github.rest.issues.createComment({ ...repo, issue_number: number, body });
}

async function claim(github, repo, issue, login) {
  const others = (issue.assignees || []).map((a) => a.login).filter((l) => l !== login);
  if (others.length) {
    await reply(github, repo, issue.number, `@${login} this issue is already claimed by @${others.join(', @')}.`);
    return false;
  }
  if ((issue.assignees || []).some((a) => a.login === login)) return true;
  await github.rest.issues.addAssignees({ ...repo, issue_number: issue.number, assignees: [login] });
  return true;
}

async function onComment({ github, context }) {
  const issue = context.payload.issue;
  if (issue.pull_request || issue.state !== 'open') return;
  const login = context.payload.comment.user.login;
  const repo = context.repo;
  const cmd = command(context.payload.comment.body);
  if (cmd === 'claim') {
    if (await claim(github, repo, issue, login)) {
      await reply(github, repo, issue.number, `@${login} the issue is yours. Comment \`/unclaim\` if you stop working on it; claims with no activity for ${STALE_DAYS} days are released.`);
    }
  } else if (cmd === 'unclaim') {
    await github.rest.issues.removeAssignees({ ...repo, issue_number: issue.number, assignees: [login] });
  }
}

// Claim the issues an open pull request closes for its author, where nobody has claimed them.
async function claimForPullRequest({ github, context, core }, pr) {
  const repo = context.repo;
  for (const n of closingRefs(pr.body)) {
    try {
      const { data: issue } = await github.rest.issues.get({ ...repo, issue_number: n });
      if (issue.pull_request || issue.state !== 'open' || (issue.assignees || []).length) continue;
      await github.rest.issues.addAssignees({ ...repo, issue_number: n, assignees: [pr.user.login] });
      core.info(`claimed #${n} for @${pr.user.login} (pull request #${pr.number})`);
    } catch (e) {
      core.warning(`could not claim #${n}: ${e.message}`);
    }
  }
}

async function sweep({ github, context, core }, now = Date.now()) {
  const repo = context.repo;
  const cutoff = now - STALE_DAYS * 24 * 3600 * 1000;
  const prs = await github.paginate(github.rest.pulls.list, { ...repo, state: 'open', per_page: 100 });
  for (const pr of prs) await claimForPullRequest({ github, context, core }, pr);
  const worked = new Set(prs.flatMap((p) => closingRefs(p.body)));
  const issues = await github.paginate(github.rest.issues.listForRepo, { ...repo, state: 'open', assignee: '*', per_page: 100 });
  for (const issue of issues) {
    if (issue.pull_request || worked.has(issue.number) || Date.parse(issue.updated_at) > cutoff) continue;
    const logins = issue.assignees.map((a) => a.login);
    await github.rest.issues.removeAssignees({ ...repo, issue_number: issue.number, assignees: logins });
    await reply(github, repo, issue.number, `Released the claim of @${logins.join(', @')}: no activity for ${STALE_DAYS} days and no open pull request. Anyone can \`/claim\` it now.`);
    core.info(`released #${issue.number}`);
  }
}

async function run(ctx) {
  const { context } = ctx;
  if (context.eventName === 'issue_comment' && context.payload.action === 'created') return onComment(ctx);
  if (context.eventName === 'schedule' || context.eventName === 'workflow_dispatch') return sweep(ctx);
}

module.exports = run;
module.exports.command = command;
module.exports.closingRefs = closingRefs;
