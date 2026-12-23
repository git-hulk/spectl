import { esc, title } from './ui.js'

const reviewTabs = ['graph', 'timeline', 'review']
const standardTabs = [...reviewTabs, 'changes']
const workflowTypes = new Map([
  ['feature', { label: 'Feature', tabs: standardTabs, roundHistory: false }],
  ['fixes', { label: 'Bug Fixer', tabs: standardTabs, roundHistory: true }],
  ['code-review', { label: 'Code Review', tabs: reviewTabs, roundHistory: false }],
])
export function reviewOnly(stages) {
  return stages.some((s) => s.kind === 'review') && !stages.some((s) => s.kind === 'implement')
}
export function workflowType(name, kind, stages = []) {
  const type = workflowTypes.get(kind)
  if (type) return name === kind ? type : { ...type, label: `${name} (${type.label})` }
  return {
    label: name,
    tabs: reviewOnly(stages) ? reviewTabs : standardTabs,
    roundHistory: stages.some((s) => s.name === 'reproduce'),
  }
}

export const running = (t) => ['running', 'stopping', 'finalizing'].includes(t.hostState)
export const canDeleteTask = (t) =>
  ['finished', 'interrupted'].includes(t.hostState) && !['landing', 'rebasing'].includes(t.delivery)
// These changes passed every check and are not merged.
export const ready = (t) => t.delivery === 'pending_review'
// The user has to decide. A version that is already in the pull request is done.
export const pending = (t) => !running(t) && (t.pending ?? ready(t))
export const source = (t) => ({ web: 'Web', cli: 'CLI', legacy: 'Imported' })[t.source]
// A verification gate can also end a Code Review run before any reviewer starts.
export const changesRequested = (t) =>
  t.state === 'FAST_FAIL' && (t.reviewState === 'FAST_FAIL' ||
    !!t.stages?.some((s) => s.kind === 'review' && s.state === 'FAST_FAIL'))
// Opens a task where its next decision is made.
export function firstView(t) {
  const reviewed = changesRequested(t) || (t.state === 'PASSED' && !t.workflow.tabs.includes('changes'))
  const view = ready(t) ? 'changes' : reviewed ? 'review' : 'graph'
  return t.workflow.tabs.includes(view) ? view : 'graph'
}
export const needsFixes = ['Needs fixes', 'changes', 'comment']
export function state(t) {
  const version = t.version > 1 ? 'Version ' + t.version : ''
  if (t.hostState === 'interrupted') return [version ? version + ' interrupted' : 'Interrupted', 'bad', 'stop']
  if (t.hostState === 'stopping') return ['Stopping', 'muted', 'stop']
  if (t.hostState === 'finalizing') return ['Finishing', 'active', 'clock']
  if (running(t)) return [version ? 'Running version ' + t.version : 'Running', 'active', 'spinner']
  if (t.delivery === 'rebasing') return ['Rebasing and verifying', 'active', 'clock']
  if (ready(t) && t.openedPullRequest)
    return pending(t) ? [version + ' not pushed', 'good', 'pen'] : ['Pull request opened', 'good', 'ok']
  if (ready(t)) return ['Ready to merge', 'good', 'pen']
  if (t.delivery === 'landed') return ['Merged', 'good', 'ok']
  if (t.delivery === 'landing') return ['Merging', 'active', 'clock']
  if (t.delivery === 'applied') return ['Applied', 'good', 'ok']
  if (version && t.delivery === 'no_changes') return [version + ' made no changes', 'muted', 'check']
  if (t.state === 'CANCELLED') return [version ? version + ' canceled' : 'Canceled', 'muted', 'stop']
  if (t.state === 'PASSED') return ['Passed', 'good', 'ok']
  if (changesRequested(t)) return [version ? version + ' needs fixes' : 'Awaiting fixes and re-review', 'changes', 'comment']
  return [version ? version + ' failed' : 'Failed', 'bad', 'reject']
}
export const roundRecord = (l, p) => l.shard?.rounds.find((r) => r.round === p.round)
// Older runs reported the same missing workflow as both removed and deleted.
export function runDiagnostics({ diagnostics, baseGitSha }) {
  const missing = diagnostics.find(
    (d) =>
      d.code === 'GUARDRAIL_VIOLATION' &&
      d.file &&
      d.message === `protected workflows file '${d.file}' was removed`,
  )
  if (!missing) return diagnostics
  const { file, code } = missing
  const duplicate = `protected file '${file}' was deleted`
  const message = `The isolated worktree was missing '${file}'. Check that the file exists in the base commit (${baseGitSha.slice(0, 9)}) before retrying.`
  return diagnostics
    .filter((d) => d.code !== code || d.file !== file || d.message !== duplicate)
    .map((d) => (d === missing ? { ...d, message } : d))
}
export function isBugFix(task) {
  return task.shards.length === 1 && task.workflow.roundHistory &&
    !task.stages.some((s) => s.kind === 'review' || s.kind === 'design')
}
export function makeLanes(task) {
  const rows = []
  const stages = task.stages
  const fix = isBugFix(task)
  // A guardrail could previously end a run before its active shard was marked rejected.
  const unfinished = task.shards.filter((s) => s.state === 'RUNNING' || s.state === 'REJECTED')
  const implement = stages.find((s) => s.kind === 'implement')
  const reviews = stages.filter((s) => s.kind === 'review')
  const shardStage = implement || reviews[0]
  const stageByName = (name) => stages.find((s) => s.name === name)
  const feedback = changesRequested(task)
  function historical(stage, role, { round, state }) {
    const changes = feedback && stage.kind === 'review' && state !== 'PASSED'
    return {
      key: 'h' + rows.length + 'r' + round,
      round,
      type: state === 'PASSED' ? 'ok' : changes ? 'changes' : 'block',
      role: role.name,
      stage: stage.name,
      short: changes ? needsFixes[0] : title(state.toLowerCase()),
      historical: true,
    }
  }
  function activities(stage, role, shard) {
    const pieces = []
    task.trace.activities.forEach((a, i) => {
      if (fix) {
        if (a.stage !== stage.name || a.role !== role.name) return
      } else if (shard ? a.shard !== shard.id : a.shard || a.stage !== stage.name || a.role !== role.name) return
      const activityStage = stageByName(a.stage)
      const { kind } = activityStage
      const integrated = fix && kind === 'verify' && !a.shard
      // Older tasks recorded one final integration check without its implementation round.
      const round = integrated && !role.round && !a.response ? task.shards[0].round :
        shard || (kind === 'verify' && fix) ? a.round : 0
      const start = a.startMs / 1000,
        end = a.endMs == null ? task.at : a.endMs / 1000
      let type =
        a.passed == null ? (a.endMs == null && running(task) ? 'live' : 'stopped') : a.passed ? 'ok' : 'block'
      // While other reviewers are running, only a recorded verdict distinguishes feedback from an agent error.
      if (type === 'block' && kind === 'review' && !implement &&
        (feedback || task.trace.reviews.some((v) => v.shard === a.shard && v.round === round && v.role === a.role)))
        type = 'changes'
      const short = integrated ? 'Integration' :
        kind === 'implement' ? (round > 1 ? 'Rework' : 'Code') : title(activityStage.name)
      pieces.push({
        ...a,
        key: 'p' + i,
        kind,
        start,
        end,
        round,
        type,
        short,
        label: (round ? 'R' + round + ' · ' : '') + short +
          (type === 'changes' ? ' · Changes requested' : type === 'block' ? ' rejected' : ''),
      })
    })
    if (shard && !pieces.length) return shard.rounds.map((r) => historical(stage, role, r))
    return pieces
  }
  function lane(stage, role, parents, name, shard, group) {
    const pieces = group
      ? group.pieces.filter((p) => stage.kind === 'review'
        ? p.kind === 'review' && p.stage === stage.name && p.role === role.name
        : p.kind !== 'review')
      : activities(stage, role, shard)
    // Imported runs have no intervals. Role progress is unambiguous for a single shard.
    if (group?.last?.historical && stage.kind === 'review' && role.round && ['PASSED', 'REJECTED'].includes(role.state))
      pieces.push(historical(stage, role, role))
    const last =
      pieces.find((p) => p.type === 'live') ||
      pieces.findLast((p) => p.round === pieces.at(-1).round && p.type === 'block') ||
      pieces.findLast((p) => p.type === 'changes') ||
      pieces.at(-1)
    // A shard's verdict covers all reviewers. Each branch has its own outcome.
    const state = group ? null : shard?.state || role.state
    const failed = group
      ? group.failure && group.last === last
      : task.state === 'ERROR' &&
        (state === 'REJECTED' ||
          (stage.state === 'REJECTED' && shard && unfinished.length === 1 && unfinished[0] === shard))
    if (!fix && failed && last?.type === 'ok' && shard && !shard.rounds.some((r) => r.round === last.round)) {
      last.type = 'block'
      last.label += task.diagnostics[0]?.code === 'GUARDRAIL_VIOLATION' ? ' · Check failed' : ' · Failed'
    }
    let status = ['Waiting', 'muted', 'clock']
    if (state === 'PASSED' || (group && last?.type === 'ok')) status = ['Passed', 'good', 'check']
    else if (failed) status = ['Failed', 'bad', 'reject']
    else if (last?.type === 'live')
      status = [
        last.short,
        last.round > 1 ? 'heat' : 'active',
        last.round > 1 ? 'redo' : last.kind === 'review' ? 'shield' : 'spinner',
      ]
    else if (last?.type === 'stopped') status = ['Stopped', 'muted', 'stop']
    else if (last?.type === 'changes') status = needsFixes
    else if (last?.type === 'block' || ['REJECTED', 'FAST_FAIL'].includes(state))
      status = [task.state === 'ERROR' ? 'Failed' : 'Rejected', 'bad', 'reject']
    else if (last?.type === 'ok' && !shard) status = ['Complete', 'good', 'check']
    else if (!running(task)) status = ['Stopped', 'muted', 'stop']
    const stageName = esc(title(stage.name))
    const showRole = stage.roles.length > 1 && stage.roles.some((r) => r.name === role.name)
    return {
      stage,
      stageName,
      stageLabel: showRole ? `${stageName}<span class="stage-role">${esc(role.name)}</span>` : stageName,
      role: role.name,
      parents,
      column: parents.length ? Math.max(...parents.map((p) => p.column)) + 1 : 0,
      name: group ? group.name : esc(name),
      shard,
      group,
      pieces,
      failure: failed ? task.diagnostics[0]?.message : null,
      last,
      primary: shard?.rounds.some((r) => r.round === last?.round)
        ? pieces.find((a) => a.round === last.round && a.kind === 'implement') || last
        : last,
      status,
      waiting: shard ? 'Waiting for dependencies' : 'Not started',
    }
  }
  function addRoles(stage, roles, parents, group) {
    const sequential = task.trace.stages.find((s) => s.id === stage.name)?.mode === 'sequential'
    const branches = []
    for (const role of roles) {
      const name = stage.kind === 'design' && roles.length === 1 ? 'Plan' : title(role.name)
      const row = lane(stage, role, parents, name, group?.shard, group)
      rows.push(row)
      branches.push(row)
      if (sequential) parents = [row]
    }
    return sequential ? parents : branches
  }
  let parents = []
  for (const stage of stages.filter((s) => ['research', 'design'].includes(s.kind)))
    parents = addRoles(stage, stage.roles, parents)
  if (shardStage) {
    const exits = new Map()
    if (!task.shards.length) {
      if (implement && implement.roles.length === 1) {
        parents = [lane(implement, { name: 'Awaiting plan' }, parents, 'Shards')]
        rows.push(...parents)
      } else for (const stage of implement ? [implement] : reviews) parents = addRoles(stage, stage.roles, parents)
    }
    for (const shard of task.shards) {
      const plan = task.trace.shards.find((s) => s.id === shard.id)
      const required = plan?.requires || task.shards.filter((s) => s.wave === shard.wave - 1).map((s) => s.id)
      let inputs = required.length ? required.flatMap((id) => exits.get(id)) : parents
      const name = plan?.title || shard.id
      const group = lane(shardStage, { name: shard.role }, inputs, name, shard)
      if (reviews.flatMap((s) => s.roles).length > 1 && (!group.last?.historical || task.shards.length === 1)) {
        if (implement) {
          inputs = [lane(implement, { name: shard.role }, inputs, name, shard, group)]
          rows.push(...inputs)
        }
        let assigned = plan?.reviewRoles
        if (!assigned && shard.state === 'PASSED')
          assigned = group.pieces.filter((p) => p.kind === 'review').map((p) => p.role)
        for (const stage of reviews) {
          const roles = stage.roles.filter((r) => assigned?.includes(r.name))
          inputs = addRoles(stage, roles.length ? roles : stage.roles, inputs, group)
        }
        exits.set(shard.id, inputs)
      } else {
        rows.push(group)
        exits.set(shard.id, [group])
      }
    }
    for (const plan of task.trace.shards) for (const id of plan.requires) exits.delete(id)
    if (exits.size) parents = [...exits.values()].flat()
  }
  for (const stage of stages.filter((s) => s.kind === 'verify')) {
    parents = [lane(stage, stage.roles[0], parents, 'Integration')]
    rows.push(...parents)
  }
  return rows
}
export function current(lanes, selected) {
  const row =
    lanes.find((l) => l.pieces.some((p) => p.key === selected)) ||
    lanes.find((l) => l.shard?.round > 1 && l.last?.type === 'live') ||
    lanes.find((l) => l.last?.type === 'live') ||
    lanes.find((l) => l.failure && l.last) ||
    lanes.find((l) => l.group && ['block', 'changes'].includes(l.last?.type) && l.last.round === l.shard.round) ||
    lanes.find((l) => l.shard?.round > 1 && l.last) ||
    lanes.find((l) => l.shard && l.last) ||
    lanes.findLast((l) => l.last)
  return [row, row?.pieces.find((p) => p.key === selected) || row?.primary]
}
