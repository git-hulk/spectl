import assert from 'node:assert/strict'
import test from 'node:test'
import { folderRows, initialSelection, linkedTask, projectLabel, recentTasks, taskLink } from '../src/projects.js'
import { githubLink, suggestWorkflow } from '../src/github.js'
import { interval } from '../src/graph.js'
import { canDeleteTask, current, firstView, isBugFix, makeLanes, pending, state, workflowType } from '../src/lanes.js'
import Prism from '../src/prism.js'
import { syncReviewFindings } from '../src/ui.js'
import { commentList, feedbackRequest } from '../src/feedback.js'
import { align } from '../src/patch.js'
import { searchTasks, taskFilters } from '../src/tasks.js'
import { taskResults } from '../src/results.js'
import { pullRequestDraft, taskSummary, versionToOpen } from '../src/versions.js'

globalThis.IntersectionObserver = class {}
const { diagnostic, failureOutput, roundFailures } = await import('../src/evidence.js')
const { printedLanguage } = await import('../src/output.js')

test('a follow-up keeps both sides of a line and sends only nonempty drafts', () => {
  const task = { runId: 'first', workflowType: 'build', branch: 'topic', baseGitSha: 'base', trace: {} }
  const left = { path: 'src/old', line: 3, side: 'LEFT', body: 'Restore <this>' }
  const right = { path: 'src/new', line: 3, side: 'RIGHT', body: 'Change this' }
  const draft = { candidateSha: 'reviewed', message: '   ', comments: new Map([
    [0, left], [1, right], [2, { ...right, line: 4, body: ' ' }],
  ]) }
  const request = feedbackRequest(task, draft, 'digest')
  assert.deepEqual(request, {
    branch: 'topic', baseSha: 'base', workflow: 'build', workflowDigest: 'digest', goal: '',
    followUp: { runId: 'first', candidateSha: 'reviewed', comments: [left, right] },
  })
  const html = commentList(request.followUp.comments)
  assert.match(html, /src\/old:3 \(old\)/)
  assert.match(html, /Restore &lt;this&gt;/)
  assert.match(html, /src\/new:3/)
  draft.message = '  Keep the interface  '
  assert.equal(feedbackRequest(task, draft, 'digest').goal, 'Keep the interface')
})

test('message-only follow-ups use the cumulative delivery base, including after rebase', () => {
  const task = { runId: 'next', workflowType: 'fixes', branch: 'main', baseGitSha: 'first',
    trace: { followUp: { baseSha: 'base' } } }
  const draft = { candidateSha: 'second', message: 'Add coverage', comments: new Map() }
  const request = feedbackRequest(task, draft, 'digest')
  assert.equal(request.baseSha, 'base')
  assert.equal(request.goal, 'Add coverage')
  assert.deepEqual(request.followUp, { runId: 'next', candidateSha: 'second', comments: [] })
  task.trace.rebase = { baseSha: 'rebased' }
  assert.equal(feedbackRequest(task, draft, 'digest').baseSha, 'rebased')
})

test('GitHub comments default to P0–P2 and keep manual changes to those defaults', () => {
  const diff = { choices: new Map(), anchors: new Map() }
  const boxes = () => ['P0', 'P1', 'P2', 'P3'].map((severity, i) => ({
    dataset: { finding: String(i), severity },
  }))
  const indices = (changed) => syncReviewFindings(diff, boxes(), changed).map((f) => f.index)
  assert.deepEqual(indices(), [0, 1, 2])
  assert.deepEqual(indices({ ...boxes()[1], checked: false }), [0, 2])
  assert.deepEqual(indices({ ...boxes()[3], checked: true }), [0, 2, 3])
  assert.deepEqual(indices(), [0, 2, 3])
})

test('GitHub comment selections survive a new diff render and exclude posted findings', () => {
  const inline = { path: 'parser.go', side: 'RIGHT' }
  const diff = { choices: new Map(), anchors: new Map([[2, inline]]) }
  const box = (index, checked = false) => ({ dataset: { finding: String(index), severity: 'P3' }, checked })
  const boxes = [box(2), box(0)]
  assert.deepEqual(syncReviewFindings(diff, boxes), [])
  assert.deepEqual(syncReviewFindings(diff, boxes, box(2, true)), [{ index: 2, inline }])
  assert.equal(boxes[0].checked, true)
  const restored = [box(2), box(0)]
  assert.deepEqual(syncReviewFindings(diff, restored), [{ index: 2, inline }])
  assert.equal(restored[0].checked, true)
  assert.deepEqual(syncReviewFindings(diff, [box(0)], box(0, true)), [{ index: 0, inline: undefined }])
  assert.deepEqual(syncReviewFindings(diff, [box(0)], box(0, false)), [])
})

test('declared workflow types control tabs independently of the selected name', () => {
  const full = ['graph', 'timeline', 'review', 'changes']
  const review = ['graph', 'timeline', 'review']
  assert.deepEqual(workflowType('audit', 'code-review').tabs, review)
  assert.equal(workflowType('audit', 'code-review').label, 'audit (Code Review)')
  assert.equal(workflowType('code-review', 'code-review').label, 'Code Review')
  assert.deepEqual(workflowType('code-review', 'feature', [{ kind: 'review' }]).tabs, full)
  assert.deepEqual(workflowType('code-review', undefined, [{ kind: 'implement' }]).tabs, full)
  assert.deepEqual(workflowType('legacy', undefined, [{ kind: 'review' }]).tabs, review)
  assert.equal(workflowType('custom').label, 'custom')
})

test('a blocking code review awaits fixes while execution and verification failures stay failed', () => {
  const summary = { hostState: 'finished', workflowType: 'audit', state: 'FAST_FAIL', reviewState: 'FAST_FAIL' }
  const task = {
    hostState: 'finished', state: 'FAST_FAIL', workflow: workflowType('audit', 'code-review'),
    stages: [{ name: 'review', kind: 'review', state: 'FAST_FAIL', roles: [{ name: 'design' }, { name: 'correctness' }] }],
    shards: [{ id: 'branch', round: 1, state: 'FAST_FAIL', rounds: [{ round: 1, state: 'FAST_FAIL' }] }],
    trace: {
      stages: [], shards: [],
      reviews: [{ shard: 'branch', round: 1, role: 'correctness' }],
      activities: [
        { stage: 'review', shard: 'branch', round: 1, role: 'correctness', passed: false },
        { stage: 'review', shard: 'branch', round: 1, role: 'design', passed: true },
      ],
    },
  }
  assert.deepEqual(state(summary), ['Awaiting fixes and re-review', 'changes', 'comment'])
  assert.deepEqual(state(task), state(summary))
  const lanes = makeLanes(task)
  assert.equal(current(lanes)[1].role, 'correctness')
  assert.equal(lanes[0].status[2], 'check')
  assert.equal(lanes[1].status[2], 'comment')
  assert.equal(makeLanes({ ...task, hostState: 'running', state: 'RUNNING' })[1].status[2], 'comment')
  assert.equal(state({ ...summary, state: 'ERROR', reviewState: 'REJECTED' })[0], 'Failed')
  assert.equal(state({ ...summary, reviewState: 'PENDING' })[0], 'Failed')
})

test('a rejection in a later review stage stays visible', () => {
  const task = {
    hostState: 'finished', state: 'FAST_FAIL', workflow: workflowType('audit', 'code-review'),
    stages: [
      { name: 'review', kind: 'review', state: 'PASSED', roles: [{ name: 'quality' }] },
      { name: 'security_review', kind: 'review', state: 'FAST_FAIL', roles: [{ name: 'security' }] },
    ],
    shards: [{ id: 'branch', round: 1, state: 'FAST_FAIL', rounds: [{ round: 1, state: 'FAST_FAIL' }] }],
    trace: {
      stages: [], shards: [],
      reviews: [{ shard: 'branch', round: 1, role: 'security' }],
      activities: [
        { stage: 'review', shard: 'branch', round: 1, role: 'quality', passed: true },
        { stage: 'security_review', shard: 'branch', round: 1, role: 'security', passed: false },
      ],
    },
  }
  assert.equal(state(task)[0], 'Awaiting fixes and re-review')
  const lanes = makeLanes(task)
  assert.deepEqual(lanes.map((l) => [l.stage.name, l.status[2]]), [['review', 'check'], ['security_review', 'comment']])
  assert.equal(current(lanes)[1].role, 'security')
})

test('Bug Fixer uses round history for one shard, with stage fallback for older runs', () => {
  const task = { stages: [{ kind: 'implement' }, { kind: 'verify' }], shards: [{}] }
  const fix = workflowType('patch', 'fixes')
  assert.equal(fix.label, 'patch (Bug Fixer)')
  assert.equal(isBugFix({ ...task, workflow: fix }), true)
  assert.equal(isBugFix({ ...task, workflow: fix, shards: [] }), false)
  assert.equal(isBugFix({ ...task, workflow: workflowType('fixes', 'feature') }), false)
  task.stages.unshift({ name: 'reproduce', kind: 'research' })
  assert.equal(isBugFix({ ...task, workflow: workflowType('legacy', undefined, task.stages) }), true)
  assert.equal(isBugFix({ ...task, workflow: workflowType('patch', 'feature', task.stages) }), false)
  task.stages.push({ kind: 'review' })
  assert.equal(isBugFix({ ...task, workflow: fix }), false)
})

test('a task opens where its next decision is made', () => {
  const feature = workflowType('feature', 'feature')
  const review = workflowType('code-review', 'code-review')
  assert.equal(firstView({ workflow: feature, delivery: 'pending_review' }), 'changes')
  assert.equal(firstView({ workflow: feature, delivery: 'landed' }), 'graph')
  assert.equal(firstView({ workflow: review, state: 'FAST_FAIL', reviewState: 'FAST_FAIL' }), 'review')
  assert.equal(firstView({ workflow: review, state: 'PASSED' }), 'review')
  assert.equal(firstView({ workflow: review, state: 'RUNNING' }), 'graph')
})

test('a task shows its merged or newest version and opens the last one that passed', () => {
  const passed = (runId) => ({ runId, hostState: 'finished', state: 'PASSED', delivery: 'pending_review' })
  const failed = { runId: 'failed', hostState: 'finished', state: 'ERROR', delivery: 'unavailable' }
  const busy = { runId: 'busy', hostState: 'running', state: 'RUNNING', delivery: 'unavailable' }
  const landed = { ...passed('landed'), delivery: 'landed' }
  const show = (versions, pushed) => {
    const row = taskSummary({ versions, openedPullRequest: pushed && { runId: pushed } })
    return [state(row)[0], pending(row), versionToOpen(versions).runId]
  }
  assert.deepEqual(show([passed('one')]), ['Ready to merge', true, 'one'])
  assert.deepEqual(show([passed('one'), busy]), ['Running version 2', false, 'busy'])
  assert.deepEqual(show([passed('one'), failed]), ['Version 2 failed', true, 'one'])
  assert.deepEqual(show([passed('one'), { ...passed('two'), delivery: 'no_changes' }]), ['Version 2 made no changes', true, 'one'])
  assert.deepEqual(show([landed, failed]), ['Merged', false, 'landed'])
  assert.deepEqual(show([passed('one'), passed('two')], 'two'), ['Pull request opened', false, 'two'])
  assert.deepEqual(show([passed('one'), passed('two')], 'one'), ['Version 2 not pushed', true, 'two'])
  assert.deepEqual(show([passed('one'), failed], 'one'), ['Version 2 failed', false, 'one'])
})

test('a pull request starts from the task, every version and the linked issue', () => {
  const task = {
    taskId: 'a1b2', goal: 'Reject workflow gates that can never run\nKeep the messages short',
    trace: {
      githubSource: { url: 'https://github.com/acme/data/issues/38', title: 'Reject workflow gates that can never run, because they only fail after a long wait' },
      followUp: { history: [{ summary: 'Rejects gates.' }] },
    },
    shards: [{ rounds: [{ implementSummary: 'Old' }, { implementSummary: 'Names the stage.' }] }],
  }
  assert.deepEqual(pullRequestDraft(task, 'unit', 'Acme/data'), {
    branch: 'spectl/reject-workflow-gates-that-can-never-run',
    title: 'Reject workflow gates that can never run, because they only fail after',
    body: 'Rejects gates.\n\nNames the stage.\n\nChecks passed: unit.\n\nCloses #38.',
  })
  assert.match(pullRequestDraft(task, '', 'fork/data').body, /Closes acme\/data#38\.$/)
  task.trace = {}
  assert.equal(pullRequestDraft(task, '', 'acme/data').title, 'Reject workflow gates that can never run')
  task.goal = '拒绝无法运行的关卡'
  assert.equal(pullRequestDraft(task, '', 'acme/data').branch, 'spectl/a1b2')
})

test('task results use the latest round of every shard', () => {
  const role = (name) => ({ name, runtime: 'claude' })
  const activity = (stage, role, shard, round, passed) =>
    ({ stage, role, shard, round, startMs: round * 1000, endMs: round * 1000 + 500, passed })
  const verdict = (shard, round, findings) =>
    ({ role: 'security', shard, round, verdict: { approved: findings.every((f) => f.severity === 'P3'), findings } })
  const task = {
    start: new Date(2026, 0, 1), at: 10, state: 'PASSED', hostState: 'finished',
    stages: [
      { name: 'implement', kind: 'implement', roles: [role('backend')] },
      { name: 'review', kind: 'review', roles: [role('security')] },
    ],
    shards: ['a', 'b'].map((id) => ({ id, role: 'backend', state: 'PASSED', round: 2, rounds: [] })),
    trace: {
      stages: [], shards: [],
      activities: [
        activity('implement', 'backend', 'a', 1, true), activity('review', 'security', 'a', 1, false),
        activity('implement', 'backend', 'a', 2, true), activity('review', 'security', 'a', 2, true),
        activity('implement', 'backend', 'b', 1, true), activity('review', 'security', 'b', 1, true),
      ],
      reviews: [verdict('a', 1, [{ severity: 'P1' }]), verdict('a', 2, []), verdict('b', 1, [{ severity: 'P3' }])],
    },
  }
  const reviewer = (scope) => taskResults(task, makeLanes(task), scope).find((s) => s.kind === 'review')
  assert.equal(reviewer().result[0], 'Approved')
  assert.equal(reviewer().note, '1 suggestion')
  assert.equal(reviewer({ shard: 'a', round: 1 }).result[0], 'Changes requested')
  task.trace.reviews.push(verdict('b', 2, [{ severity: 'P0' }]))
  assert.equal(reviewer().result[0], 'Changes requested')
  assert.equal(reviewer().note, '1 blocking')
})

test('task search matches every word across title, project and status', () => {
  const tasks = [
    { runId: 'one', goal: 'Fix the parser', projectId: 'a', delivery: 'pending_review', state: 'PASSED' },
    { runId: 'two', goal: 'Fix the reporter', projectId: 'b', delivery: 'landed', state: 'PASSED' },
  ]
  const find = (query) => searchTasks(tasks, query, (t) => t.projectId === 'a' ? 'spectl' : 'orders').map((t) => t.runId)
  assert.deepEqual(find('  '), ['one', 'two'])
  assert.deepEqual(find('FIX orders'), ['two'])
  assert.deepEqual(find('parser orders'), [])
  assert.deepEqual(find('ready to merge'), ['one'])
  const awaiting = taskFilters.find(([id]) => id === 'sign-off')[2]
  assert.deepEqual(tasks.filter(awaiting).map((t) => t.runId), ['one'])
})

test('graph and timeline keep a selected activity while another role is running', () => {
  const task = {
    start: new Date(2026, 0, 1, 10),
    at: 4,
    hostState: 'running',
    stages: [
      { name: 'research', kind: 'research', roles: [{ name: 'codebase' }, { name: 'contracts' }] },
      { name: 'design', kind: 'design', roles: [{ name: 'planner' }] },
    ],
    shards: [],
    trace: {
      stages: [{ id: 'research', mode: 'parallel' }],
      activities: [
        { stage: 'research', role: 'codebase', startMs: 0, endMs: 1200, passed: true },
        { stage: 'research', role: 'contracts', startMs: 500 },
      ],
    },
  }
  const lanes = makeLanes(task)
  assert.deepEqual(lanes[2].parents, lanes.slice(0, 2))
  const [, live] = current(lanes)
  assert.equal(live.role, 'contracts')
  assert.equal(interval(task, live), '10:00:00.5 – 10:00:04.0')
  const [, selected] = current(lanes, lanes[0].last.key)
  assert.equal(selected.role, 'codebase')
  assert.equal(interval(task, selected), '10:00:00.0 – 10:00:01.2')
})

test('Prism loads the workbench grammars and highlights only on request', () => {
  assert.equal(Prism.manual, true)
  for (const name of ['bash', 'console', 'log', 'json', 'diff', 'markdown', 'rs', 'tsx']) {
    assert.ok(Prism.languages[name], name)
  }
  assert.match(Prism.highlight('fn main() {}', Prism.languages.rs, 'rs'), /class="token-keyword">fn</)
})

test('commands and their results are highlighted, including commands wrapped in a shell', () => {
  const highlight = (text, language) => Prism.highlight(text, Prism.languages[language], language)
  const command = highlight(`/bin/zsh -lc "rg -n 'a b' src && cargo test"`, 'bash')
  for (const part of ['token-function">rg<', `token-string">'a b'<`, 'token-function">cargo<']) assert.ok(command.includes(part), part)

  const log = highlight('test a ... ok\ntest b ... FAILED\nerror[E0308]: mismatched types\nTypeError: x is undefined\nok  \tpkg\t0.1s', 'log')
  assert.equal(log.match(/token-inserted">ok</g).length, 2)
  assert.match(log, /token-error">FAILED</)
  assert.match(log, /token-error">error</)
  assert.match(log, /token-error">TypeError</)

  assert.equal(printedLanguage(`/bin/zsh -lc "sed -n '1,40p' src/lib.rs"`), 'rs')
  assert.equal(printedLanguage("nl -ba web/a.js | sed -n '1,80p'"), 'js')
  for (const other of ['cargo test', 'cat a.rs | grep fn', 'cat > a.rs <<EOF', 'cat notes.unknown']) assert.equal(printedLanguage(other), undefined)
})

test('GitHub links keep surrounding instructions and normalize copied tabs and anchors', () => {
  const url = 'https://github.com/acme/widgets/pull/42'
  for (const suffix of ['/files?diff=split#r123', '/commits/abc', '/', '#discussion_r7']) {
    assert.deepEqual(githubLink('Check parsing\n' + url + suffix), {
      url, repo: 'acme/widgets', number: '42', pr: true, instructions: 'Check parsing',
    })
  }
  const issue = githubLink('https://github.com/a/b.js/issues/7#issuecomment-1 保持兼容')
  assert.equal(issue.url, 'https://github.com/a/b.js/issues/7')
  assert.equal(issue.instructions, '保持兼容')
  for (const input of ['text', url + 'abc', url.replace('42', '0'), url.replace('.com', '.com.other'), url.replace('acme', '..')])
    assert.equal(githubLink(input), null)
})

test('recommend only available workflows, including custom names and legacy review stages', () => {
  const audit = { name: 'audit', type: 'code-review', stages: [{ kind: 'review' }] }
  const feature = { name: 'build', type: 'feature', stages: [{ kind: 'implement' }] }
  const fixes = { name: 'patch', type: 'fixes', stages: [{ kind: 'implement' }] }
  const flows = [feature, audit, fixes]
  assert.equal(suggestWorkflow(flows, true), audit)
  assert.equal(suggestWorkflow(flows, false, ['Bug']), fixes)
  assert.equal(suggestWorkflow(flows, false, ['enhancement']), feature)
  assert.equal(suggestWorkflow(flows, false, ['docs']), undefined)
  assert.equal(suggestWorkflow([feature], true), undefined)
  assert.equal(suggestWorkflow([feature], false, ['bug']), undefined)
  assert.equal(suggestWorkflow([{ ...audit, type: undefined }], true)?.name, 'audit')
})

test('task deletion is limited to inactive runs outside merge and verification', () => {
  for (const hostState of ['running', 'stopping', 'finalizing']) assert.equal(canDeleteTask({ hostState }), false)
  for (const delivery of ['rebasing', 'landing']) assert.equal(canDeleteTask({ hostState: 'finished', delivery }), false)
  for (const delivery of ['pending_review', 'landed', 'unavailable']) assert.equal(canDeleteTask({ hostState: 'finished', delivery }), true)
  assert.equal(canDeleteTask({ hostState: 'interrupted' }), true)
})

test('the folder list includes ordinary directories and marks the selected checkout', () => {
  const html = folderRows({
    folders: ['/code/backend', '/code/notes', '/code/web & app'], root: '/code/web & app',
  })
  assert.match(html, /data-path="\/code\/notes" aria-pressed="false"/)
  assert.match(html, /data-path="\/code\/web &amp; app" aria-pressed="true"/)
  assert.match(html, /data-path="\/code\/backend" aria-pressed="false"/)
  assert.match(folderRows({ folders: [] }), /No folders/)
})

test('task selection and recent history distinguish checkouts even with identical run IDs', () => {
  const one = { id: 'one', name: 'service', path: '/a/service', runs: [
    { runId: 'same', startedAt: '2026-06-01T14:00:00Z', hostState: 'running' },
  ] }
  const two = { id: 'two', name: 'service', path: '/b/service', runs: [
    { runId: 'same', startedAt: '2026-06-01T15:00:00Z', delivery: 'pending_review' },
  ] }
  const projects = [one, two]
  assert.equal(projectLabel(projects, one), one.path)
  assert.equal(projectLabel([one], one), one.name)
  assert.deepEqual(recentTasks(projects).map((r) => r.projectId), ['two', 'one'])
  assert.deepEqual(initialSelection(projects), { id: 'two', runId: 'same' })
  assert.deepEqual(initialSelection(projects, 'two'), { id: 'two', runId: 'same' })
  assert.deepEqual(initialSelection([{ ...one, error: 'Unavailable' }, two], 'one'), { id: 'two', runId: 'same' })
  assert.deepEqual(initialSelection([{ ...one, runs: [] }, two], 'one'), { id: 'one', runId: undefined })
})

test('a copied link reopens its task, even one older than the listed tasks', () => {
  const projects = [
    { id: 'one', runs: [{ runId: 'wf-1', startedAt: '2026-06-01T14:00:00Z' }] },
    { id: 'two', runs: [{ runId: 'wf-1', startedAt: '2026-06-01T15:00:00Z' }] },
  ]
  const open = (search) => initialSelection(projects, 'one', linkedTask(search))
  for (const runId of ['wf-1', 'wf-0']) assert.deepEqual(open(taskLink('two', runId)), { id: 'two', runId })
  assert.deepEqual(open(taskLink('two')), { id: 'two', runId: null })
  assert.deepEqual(open(taskLink('gone', 'wf-1')), { id: 'one', runId: 'wf-1' })
  assert.equal(linkedTask('?project=one&run=../workspace').runId, null)
})

test('the failed replay identifies the round, phase and compiler error ahead of hints and log noise', () => {
  const reason = 'storage/kafka/manager_test.go:21:2: no required module provides package example.org/kfake'
  const log = `FAIL\tstorage/kafka [setup failed]\n${reason}; to add it:\n\tgo get example.org/kfake\nFAIL`
  const message = `Could not confirm the expected assertion for 'TestPanic'. verify check 'TestPanic' exited with code 1: ${log}`
  const part = { round: 2, response: { failures: [message], commands: [
    { phase: 'beforeFix', name: 'TestPanic', exitCode: 1, output: log },
  ] } }
  const task = { runId: 'replay', trace: { activities: [part] } }
  const [brief, details] = diagnostic({ code: 'PROFILE_HOOK_FAILED', message }, task).split('<details>')
  assert.match(brief, /Round 2.*Before fix · TestPanic.*Exit code 1/s)
  assert.ok(brief.includes(reason))
  assert.doesNotMatch(brief, /go get|to add it|PROFILE_HOOK_FAILED/)
  assert.match(details, /PROFILE_HOOK_FAILED/)
  assert.match(details, /go get example.org\/kfake/)
  const feedback = roundFailures([message], part)
  assert.match(feedback, /Before fix · TestPanic/)
  assert.equal(feedback.match(/TestPanic/g).length, 1)
})

test('an expected failure before the fix does not hide a failed check after the fix', () => {
  const message = "Regression test 'unit' still fails. verify check 'unit' exited with code 1: FAIL"
  const part = { response: { failures: [message], commands: [
    { name: 'unit', phase: 'beforeFix', exitCode: 1, output: 'expected failure' },
    { name: 'unit', phase: 'afterFix', exitCode: 1, output: 'Error: bad input\nFAIL', outputTruncated: true },
  ] } }
  const task = { runId: 'after', trace: { activities: [part] } }
  const [brief] = diagnostic({ code: 'PROFILE_HOOK_FAILED', message }, task).split('<details>')
  assert.match(brief, /After fix · unit.*Error: bad input/s)
  assert.doesNotMatch(brief, /expected failure/)
  assert.match(failureOutput(message, part), /Earlier output omitted/)
})

test('round limit summarizes repeated feedback and round history keeps every missing case', () => {
  const findings = ['TestA', 'Test<B>'].map((name) =>
    `regressionTests lists '${name}' in 'file.go', but the staged test patch does not add that case. Stage only the test changes and report the exact name and path.`)
  const message = "shard 'main' exhausted maxRounds (3): " + findings.join('; ')
  const task = { runId: 'limit', shards: [{ id: 'main', rounds: [{ blockingFindings: findings }] }], trace: { activities: [] } }
  const [brief, details] = diagnostic({ code: 'PROFILE_HOOK_FAILED', message }, task).split('<details>')
  assert.match(brief, /3 rounds/)
  assert.match(brief, /2 regression tests/)
  assert.doesNotMatch(brief, /regressionTests lists/)
  assert.match(details, /TestA.*Test&lt;B&gt;/)
  const feedback = roundFailures(findings)
  assert.equal(feedback.match(/file.go/g).length, 1)
  assert.match(feedback, /TestA.*Test&lt;B&gt;/s)
  assert.doesNotMatch(feedback, /<B>/)
})

test('a failed step shows the end of its output and escapes it', () => {
  const lines = Array.from({ length: 30 }, (_, i) => 'line ' + (i + 1))
  const agent = failureOutput("role 'contracts' exited with code 1: Error: <token> expired")
  assert.match(agent, /contracts<\/strong><small>Exit code 1/)
  assert.match(agent, /Error: &lt;token&gt; expired/)
  assert.doesNotMatch(agent, /Full output/)

  const task = { runId: 'agent', trace: { activities: [] } }
  const messageFor = (message) => diagnostic({ code: 'AGENT_EXECUTION_FAILED', message }, task).split('<details>')[0]
  assert.match(messageFor("role 'contracts' exited with code 1: reading src\nError: expired\n"), /<p>Error: expired<\/p>/)
  assert.match(messageFor('Another task is updating this checkout.'), /<p>Another task is updating this checkout\.<\/p>/)

  // The message holds a shortened tail. The recorded check has every line.
  const message = "verify check 'unit' exited with code 101: line 29\nline 30"
  const part = { response: { failures: [message], commands: [
    { phase: 'check', name: 'lint', output: 'clean' }, { phase: 'check', name: 'unit', output: lines.join('\n') },
  ] } }
  const [tail, full] = failureOutput(message, undefined, part).split('<details>')
  assert.doesNotMatch(tail, /line 10\n/)
  assert.match(tail, /line 11\n[\s\S]*line 30</)
  assert.match(full, /Full output \(30 lines\)[\s\S]*line 1\n/)
  assert.equal(failureOutput('[P1][security] src/a.ts:1: Check the key'), '')
})

test('a render keeps existing elements when others appear, disappear or change', () => {
  const el = (nodeName, id = '') => ({ nodeName, id, dataset: {} })
  const text = { nodeName: '#text' }
  const tabs = el('DIV'), note = el('DIV'), panel = el('SECTION')
  assert.deepEqual(align([tabs, text, panel], [tabs, text, note, text, panel]), [0, 1, -1, -1, 2])
  assert.deepEqual(align([tabs, text, note, text, panel], [tabs, text, panel]), [0, 1, 4])
  const [a, b, c] = ['a', 'b', 'c'].map((id) => el('BUTTON', id))
  assert.deepEqual(align([a, b], [c, a, b]), [-1, 0, 1])
  assert.deepEqual(align([a, b, c], [a, c]), [0, 2])
  assert.deepEqual(align([el('DIV', 'first')], [el('DIV', 'second')]), [-1])
})
