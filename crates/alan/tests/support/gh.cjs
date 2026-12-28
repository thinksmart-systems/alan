// Injected after a test-selected scenario. Everything is served locally.
const fs = require('node:fs');
const argv = process.argv.slice(2);
const tokens = {
  fileserver: 'ghp_e2e_secret_token_do_not_leak',
  sigterm: 'ghp_watch_sigterm_secret',
  watch: 'ghp_watch_e2e_secret',
};
if (argv.join(' ') === 'auth token') {
  console.log(tokens[scenario]);
  return;
}
if (argv.shift() !== 'api') process.exit(1);
let method = 'GET',
  path = '',
  payload = {};
while (argv.length) {
  const arg = argv.shift();
  if (arg === '-X') method = argv.shift();
  else if (arg === '--input') {
    argv.shift();
    payload = JSON.parse(fs.readFileSync(0));
  } else if (['-H', '-F', '-f', '--jq'].includes(arg)) argv.shift();
  else if (!arg.startsWith('-')) path = arg.split('?')[0].replace(/^\//, '');
}
function respond(body, status = '200 OK', headers = {}) {
  const lines = [
    'HTTP/1.1 ' + status,
    ...Object.entries(headers).map(([k, v]) => k + ': ' + v),
    '',
    JSON.stringify(body),
  ];
  fs.writeFileSync(1, lines.join('\r\n'));
  process.exit(0);
}
function events(data, etag, remaining) {
  respond(data, '200 OK', {
    ETag: 'W/"' + etag + '"',
    'X-RateLimit-Limit': '5000',
    'X-RateLimit-Remaining': remaining,
  });
}
const actor = { login: 'morris' },
  labels = [{ name: 'alan:auto' }];
const base = 'repos/acme/alan';
const route = path === base ? '' : path.replace(base + '/', '');
const missing = () => respond({ message: 'unhandled ' + method + ' ' + path }, '404 Not Found');
if (scenario === 'fileserver' && !process.env.GH_TOKEN) process.exit(1);
if (path === base && method === 'GET')
  respond({ full_name: 'acme/alan' }, '200 OK', { 'Content-Type': 'application/json' });
if (route.endsWith('/comments') && method === 'GET') respond([]);
if (scenario !== 'fileserver') {
  if (method !== 'GET') missing();
  const two = scenario === 'sigterm';
  const issues = [42, 43].map((number, i) => ({
    number,
    state: 'open',
    user: i && !two ? { login: 'stranger' } : actor,
    labels,
    title: two
      ? ['First queued issue', 'Second queued issue'][i]
      : ['Allowlisted bug', 'Prompt injection attempt'][i],
    body: two
      ? ['First eligible work item.', 'Must never be spawned after SIGTERM.'][i]
      : ['Fix crash on empty input.', '--unsafe-host-account'][i],
    html_url: 'https://github.com/acme/alan/issues/' + number,
    updated_at: '2026-11-23T00:00:0' + (i + 1) + 'Z',
  }));
  if (route === 'issues') respond(issues);
  for (const issue of issues) if (route === 'issues/' + issue.number) respond(issue);
  if (route === 'pulls') respond([]);
  if (route === 'events') {
    const data = issues.map((issue, i) => ({
      id: two ? 'watch-sigterm-evt-' + (1 + i) : ['watch-evt-allow-1', 'watch-evt-stranger-2'][i],
      type: 'IssuesEvent',
      actor: issue.user,
      created_at: issue.updated_at,
      payload: { issue, action: i && !two ? 'opened' : 'labeled' },
    }));
    if (!two)
      data.push({
        id: 'watch-evt-loop-3',
        type: 'PushEvent',
        actor,
        created_at: '2026-11-23T00:00:03Z',
        payload: { ref: 'refs/heads/alan/issue-42-fix', head: 'deadbeef1234' },
      });
    events(data, two ? 'watch-sigterm-1' : 'watch-1', 4998);
  }
  missing();
}
const file = require('node:path').join(process.env.TMPDIR || '/tmp', 'gh_e2e_state.json');
const head = { ref: 'fix/ns-walk', sha: 'sha-2' };
const state = fs.existsSync(file)
  ? JSON.parse(fs.readFileSync(file))
  : {
      next_issue: 1,
      next_comment: 100,
      issues: {},
      sync_round: 0,
      pulls: {
        2: {
          number: 2,
          title: 'Existing PR',
          user: actor,
          head,
          base: { ref: 'main' },
          state: 'open',
          mergeable: true,
          labels,
          updated_at: '2026-11-22T00:00:00Z',
          html_url: 'https://github.com/acme/alan/pull/2',
        },
      },
    };
const save = () => fs.writeFileSync(file, JSON.stringify(state));
if (method === 'POST') {
  if (route === 'issues') {
    const number = state.next_issue++;
    const issue = {
      number,
      title: payload.title,
      body: payload.body || '',
      user: actor,
      state: 'open',
      labels: (payload.labels || []).map((name) => ({ name })),
      updated_at: '2026-11-22T01:00:00Z',
      html_url: 'https://github.com/acme/alan/issues/' + number,
    };
    state.issues[number] = issue;
    save();
    respond(issue, '201 Created');
  }
  if (route.endsWith('/comments')) {
    const id = state.next_comment++;
    save();
    respond(
      { id, user: actor, body: payload.body || '', created_at: '2026-11-22T01:05:00Z' },
      '201 Created',
    );
  }
  if (path === 'graphql')
    respond({
      data: {
        repository: {
          pullRequest: {
            reviewThreads: { pageInfo: { hasNextPage: false, endCursor: null }, nodes: [] },
          },
        },
      },
    });
}
if (method !== 'GET') missing();
if (route === 'issues') respond(Object.values(state.issues));
if (route.startsWith('issues/') && state.issues[route.slice(7)]) respond(state.issues[route.slice(7)]);
if (route === 'pulls') respond(Object.values(state.pulls));
if (route === 'pulls/2') respond(state.pulls[2]);
if (route === 'pulls/2/reviews') respond([]);
if (route === 'commits/sha-2/check-runs') respond({ check_runs: [] });
if (route === 'events') {
  const round = ++state.sync_round;
  state.events_emitted = true;
  save();
  const event = (id, time, payload, who = actor, type = 'IssuesEvent') => ({
    id: 'gh-evt-' + id,
    type,
    actor: who,
    created_at: '2026-11-22T02:' + time + 'Z',
    payload,
  });
  const labeled = { action: 'labeled', issue: { number: 1, labels } };
  events(
    round === 1
      ? [
          event(
            'pr-queued-2',
            '02:00',
            { action: 'labeled', number: 2, pull_request: { number: 2, labels, head } },
            actor,
            'PullRequestEvent',
          ),
          event('coalesce-1b', '01:30', labeled),
          event('allow-1', '01:00', labeled),
          event(
            'untrusted-0',
            '00:00',
            { action: 'opened', issue: { number: 99, labels: [] } },
            { login: 'stranger' },
          ),
        ]
      : [event('retry-1', '03:00', labeled)],
    'e2e-' + round,
    4999,
  );
}
missing();
