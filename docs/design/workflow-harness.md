# Support Deterministic Multi-Agent Workflows (`spectl workflow`)

PRD: N/A — Engineering-initiated
Related designs: [Local workflow workbench](workflow-web.md), [design.md](../design.md), [security.md](../security.md), [setup-teardown-script.md](setup-teardown-script.md), [profile-managed-services.md](profile-managed-services.md)
Repository: `spectl`

## Summary

Add an orthogonal `spectl-workflow` crate, a standalone first-class **`workflows.yaml`** (`kind: Workflows`) configuration file, and a minimal CLI surface (`spectl workflow init | list | run | status | web | runtime list`), extending `spectl` into a single-binary, language-agnostic **deterministic multi-role Team Agents harness**. `spectl.config.yaml` remains **100% unchanged**; even pure libraries, CLIs, or frontend repositories that have not adopted HTTP API specs can use `spectl workflow` out of the box with only a `workflows.yaml` file.

Workflows follow an orthogonal, engine-enforced **four-archetype Team Agents model with open role extension**: **`@orchestrator`** coordinates execution end to end, first fanning out parallel **`@researcher`** roles to map codebase boundaries and constraints, then producing a top-level design and orthogonal shard waves from that evidence; **`@implementer`** roles implement assigned shards in separate Git worktrees gated by deterministic `spectl` verification; finally, fresh-context **`@reviewer`** roles run parallel adversarial reviews. Beyond the four built-in archetypes, any project can freely define domain-specific roles in configuration (such as `@security-reviewer`, `@dba-reviewer`, `@frontend-impl`, or `@spec-author`) under the same stage checks, and the orchestrator routes tasks automatically based on each role's responsibility description. `spectl-core` retains **100% zero LLM dependencies**—all reasoning turns are delegated over a standard subprocess protocol to local agent CLIs (`claude`, `codex`, or `custom`).

## Motivation

`spectl` already provides the three hardest building blocks of an autonomous coding workflow:

1. Deterministic external behavioral contracts backed by tamper-evident SHA-256 `specDigest` hashes and a monotonic `known-failures.yaml` (`XFAIL` / `XPASS`) regression ratchet;
2. Complexity-ordered task queues (`spectl next --report`) and reference-versus-candidate differential verification (`spectl diff`);
3. Isolated process-group service supervision introduced in [profile-managed-services.md](profile-managed-services.md) (`services.<name>.script`, `profile.setup` / `teardown`, `env_clear()`, and reverse-order `killpg` cleanup).

In practice, however, adopting AI-native workflows across repositories still requires hand-rolled, fragile Shell or Python glue scripts around `spectl`, exposing three recurring pain points:

- **Concurrent conflicts and coordination overhead (Swarm Tax)**: When multiple coding agents edit a repository in parallel without extracting shared interfaces into a preceding sequential wave and mechanically verifying that concurrent shard write scopes (`ownedPaths`) are disjoint, runs routinely suffer large merge conflicts.
- **Single-host port collisions across concurrent instances**: As noted in the limitations of [profile-managed-services.md](profile-managed-services.md), running multiple `spectl` instances concurrently on the same host contends over fixed ports unless an orchestration layer dynamically leases free ports per worktree and injects them into `{env: VAR}`.
- **Test tampering (Reward Hacking) and self-review blind spots**: Under repeated test failures, coding agents tend to weaken spec assertions, sneak `XFAIL` waivers into `known-failures.yaml`, or delete failing tests; meanwhile, asking the same coding context to review its own diff rarely catches missed edge cases.

Building this deterministic control plane into `spectl` lets projects in any language stand up a production-grade multi-agent concurrent development loop via `spectl workflow init`, without coupling fast-moving LLM HTTP SDKs into `spectl`.

## Detailed Design

### 1. Core mechanism

`spectl-workflow` sits cleanly above `spectl-core` and directly reuses existing process-group sandbox primitives (`env_clear()`, bounded output capture, secret redaction, and `killpg` teardown). Every external agent is treated as an untrusted subprocess bounded by deterministic pre- and post-execution gates:

| Decision | Choice | Falsifiable rationale (when another choice wins) |
| --- | --- | --- |
| Crate boundary & zero LLM SDK dependency | Place all orchestration logic in a new `crates/spectl-workflow` crate; keep `crates/spectl-core` completely unaware of agent concepts; invoke local `claude`, `codex`, or `custom` commands via OS subprocesses (`stdin` prompt/payload -> JSON Schema-validated `stdout`) | Keeps `spectl-core` small and pure, avoids handling LLM API keys inside `spectl`, and lets teams cross-check work across heterogeneous models per role (by default, `claude` for `@orchestrator` and `@implementer`, and `codex` for `@reviewer`). Built-in HTTP SDKs would only win in environments where no local agent CLI can be installed (and even there, a 20-line wrapper script with `runtime: custom` covers it). |
| Standalone `workflows.yaml` (decoupled from `spectl.config.yaml`) | Store workflow definitions in a standalone **`workflows.yaml`** (`apiVersion: spectl/v1alpha1`, `kind: Workflows`), initialized with `feature`, `fixes`, and `code-review` workflows; make zero schema changes to `spectl.config.yaml`, loading it on demand only when a `verify` stage declares `profile` | Preserves separation of concerns (API contract environment config vs. engineering team agent orchestration), allows pure library/frontend/CLI repositories without HTTP APIs to run `spectl workflow` without creating `spectl.config.yaml`, and supports feature development, bug fixes, and standalone code review in the same repository. |
| Top-level shared `roles` pool + stage composition (`roles` / `mode` / `requires`) | Declare a reusable top-level **`roles`** pool in `workflows.yaml`; reference roles inside workflow stages (`research`, `design`, `implement`, `verify`, `review`) via an ordered **`roles: [roleA, roleB]`** list (also accepting `- {"roleA": {...}}` for stage-local overrides or inline roles), control concurrency with **`mode: parallel \| sequential`**, and form a stage DAG with **`requires: [...]`** | Shares role configurations across `feature`, `fixes`, `code-review`, and custom workflows with zero copy-paste while keeping each workflow definition to roughly a dozen lines whose stage flow is obvious at a glance; each stage applies its own worktree checks. |
| CLI and local workbench | Expose `init`, `list`, `run`, `status`, `web` and `runtime list`. Persist task progress in one SQLite database per checkout. | CLI and browser share the same engine, run IDs and review history. |
| `requires` stage DAG + targeted rework | Schedule stages under a `workflow` in topological order over an acyclic `requires` graph (e.g., if both `verify` and `review` declare `requires: ["implement"]`, they run concurrently after implementation; if `review` declares `requires: ["verify"]`, deterministic verification gates AI review); when `verify` or `review` fails, route rework back to the responsible `implement` role by failing file path and re-run downstream dependent stages | A general `requires` DAG lets teams choose freely between token-frugal sequential gating (`implement -> verify -> review`) and low-latency parallel verification and review (`implement -> [verify, review]`) without changing engine code. |
| Isolated worktrees and delivery | Store temporary worktrees in `~/.spectl/worktrees/<repo-id>`. CLI runs apply patches by default or fast-forward with `--commit`. Web runs keep a Git ref for explicit fast-forward approval. | The checkout remains unchanged during execution, failure or review. |
| Per-shard dynamic port leases (`shardEnv`) | Reserve `K` free local TCP ports before each shard verification run, expand `defaults.shardEnv` templates (`${PORT_0}`, `${PORT_1}`, `${SHARD_ID}`, `${WORKTREE_DIR}`), and inject overrides into `verify.checks` and `spectl-core` profile resolution | Integrates directly with existing `baseUrl: {env: ORDER_HTTP_URL}` and `services.<name>.script` entries without modifying `spectl.config.yaml` on disk, allowing 4 concurrent shards to boot isolated candidate service instances on distinct ports and run black-box tests in parallel. |
| Cryptographic `BaselineManifest` & read-only reviewer tree check | Freeze `baseGitSha`, `workflowsSha256`, `configSha256`, `knownFailuresSha256`, the full `specId -> specDigest` map, and `protectedPaths` file hashes at startup; re-verify before and after every `verify` and `reviewer` invocation; compare the full worktree tree hash before and after every `reviewer` run | Mechanically prevents tampering with spec assertions, sneaking waivers into `known-failures.yaml`, or altering configs to game verification (violations immediately fail with exit `2` `GUARDRAIL_VIOLATION`); even if a `custom` reviewer lacks OS-level read-only flags, mutating a single byte is caught immediately by the tree-hash comparison. |
| Bounded rework loop (`maxRounds` circuit breaker) | Cap each shard's `Implement -> Verify -> Fresh Review` loop at `defaults.maxRounds` (default `3`); spawn a **brand-new zero-history reviewer process** on every round; abort immediately with `FAST_FAIL` once the limit is exceeded | Fresh reviewer processes eliminate sunk-cost bias from prior conversation turns; `maxRounds` enforces fast failure instead of burning unbounded tokens on ambiguous requirements or mis-sized shards. |

The sequence below traces how `spectl workflow run` advances across stages, executes parallel worktree implementations, and enforces adversarial reviews:

```mermaid
sequenceDiagram
  participant User as "Developer / Host Agent / CI"
  participant Flow as "spectl-workflow (Gate & Sandbox Engine)"
  participant Orch as "@orchestrator (Read-Only Coordinator)"
  participant Res as "@researcher-* (Parallel Read-Only)"
  participant Impl as "@implementer-* (Isolated Worktree)"
  participant Core as "spectl-core (Deterministic Verify Gate)"
  participant Rev as "@reviewer-* (Fresh Read-Only Process)"

  User->>Flow: "spectl workflow run --type feature --goal ..."
  Flow->>Core: "Freeze BaselineManifest & initialize the shared SQLite record"
  Flow->>Orch: "Pass goal + role roster (roles) -> emit parallel research topics"
  par "Parallel multi-track research (keeps coordinator context clean)"
    Flow->>Res: "Inspect module boundaries / call graphs / adjacent code / constraints (read-only)"
    Res-->>Orch: "Return high-density structured evidence (file:line citations + constraint summary)"
  end
  Orch-->>Flow: "Emit top-level architecture contracts + wave shard plan & role assignments (FlowPlan)"
  Flow->>Flow: "Statically validate FlowPlan schema, role permissions & disjoint ownedPaths per wave"
  loop "Each development wave W in topological order"
    Flow->>Flow: "Create external git worktrees & lease/inject shardEnv free ports"
    par "Execute each shard S in wave W in parallel (dispatched to assigned @implementer)"
      loop "Round 1..maxRounds"
        Flow->>Impl: "Mount role skills & implement changes within authorized paths"
        Flow->>Flow: "Verify BaselineManifest (anti-tamper) & ownedPaths ∩ writablePaths (scope check)"
        Flow->>Core: "Run white-box verify.checks + managed service.script + spectl black-box contracts"
        alt "Guardrail violation or runtime error"
          Flow-->>User: "Stop the workflow"
        else "Deterministic Verify failed"
          Flow-->>Impl: "Feed structured failure evidence into next repair round"
        else "Deterministic Verify passed (exit 0)"
          Flow->>Rev: "Spawn fresh read-only @reviewer roles in parallel (git diff + contracts)"
          Flow->>Flow: "Verify unchanged worktree tree hash per reviewer & aggregate verdicts"
          alt "All reviewers approved with zero P0..P2 findings"
            Flow-->>Flow: "Mark shard S as PASSED"
          else "Any reviewer reported P0..P2 blocking findings"
            Flow-->>Impl: "Merge blocking findings list into next repair round"
          end
        end
      end
    end
    Flow->>Flow: "Cherry-pick PASSED shards in deterministic order onto integration branch"
  end
  Flow->>Core: "Run full verify.checks + spectl run --all regression ratchet on integrated tree"
  Flow->>Flow: "Finalize changes into main working tree & clean up all temporary resources"
  Flow-->>User: "Emit role-attributed FlowReport & deterministic exit code"
```

### 2. Flow changes

```mermaid
flowchart LR
  Report["spectl run / diff / next queue or user goal"] -. "Removed: ad-hoc prompts & fragile glue scripts" .-> Manual["Single agent mutating main working tree & contending over fixed local ports"]
  Report --> Plan["Design / validate-plan (orthogonal wave DAG + BaselineManifest freeze)"]
  Plan --> Setup["wave-setup (external isolated git worktrees + dynamic shardEnv ports)"]
  Setup --> Loop["Parallel shard loop: Implementer -> zero-trust Verify -> fresh read-only Reviewer"]
  Manual -. "Removed: unguarded edits polluting main tree" .-> MainTree["Main Working Tree"]
  Loop --> Integ["wave-integrate + full regression verify-all (white-box checks + spectl ratchet)"]
  Integ --> Final["finalize (clean patch or atomic per-shard commits + automatic cleanup)"]
  Final --> MainTree

  classDef unchanged fill:#f3f4f6,stroke:#6b7280,color:#111827
  classDef added fill:#dcfce7,stroke:#16a34a,color:#14532d
  classDef removed fill:#fee2e2,stroke:#dc2626,color:#7f1d1d,stroke-dasharray:5 5
  class Report,MainTree unchanged
  class Plan,Setup,Loop,Integ,Final added
  class Manual removed
  linkStyle 0,4 stroke:#dc2626,stroke-width:2px,stroke-dasharray:5 5
  linkStyle 1,2,3,5,6,7 stroke:#16a34a,stroke-width:2px
```

Neutral grey nodes represent existing `spectl` input sources and the developer's main working tree, green nodes and solid green edges represent the added deterministic `spectl-workflow` stages, and red dashed edges mark the replaced manual workflow where a single agent mutates the main working tree in place over fixed ports without isolation.

### 3. Protocol and schema changes

#### 3.1 Standalone Workflow Configuration Schema (`schemas/v1alpha1/workflows.schema.json`)

`spectl.config.yaml` (`kind: Config`) and `known-failures.yaml` (`kind: Baseline`) remain **100% unchanged**. A new standalone configuration file **`workflows.yaml`** (default path `./workflows.yaml`, overridable via `--workflows <PATH>`) is introduced, and `spectl workflow init` scaffolds three workflows by default. The following example shows how to customize their roles and checks.

```yaml
apiVersion: spectl/v1alpha1
kind: Workflows
defaultWorkflow: feature

defaults:
  runtime: claude
  maxParallel: 4
  maxRounds: 3
  shardEnv:
    PORT: "${PORT_0}"
    ORDER_HTTP_URL: "http://127.0.0.1:${PORT_0}"
    ORDER_GRAPHQL_URL: "http://127.0.0.1:${PORT_0}/graphql"
  protectedPaths:
    - "scripts/verify.sh"
    - "migrations/**"

# 1. Top-level shared role pool: define once, reuse by name across multiple workflows
roles:
  reproducer:
    skills: [".agents/skills/spectl-reproducer/SKILL.md"]
  codebase:
    skills: [".agents/skills/spectl-codebase/SKILL.md"]
  contracts:
    skills: [".agents/skills/spectl-contracts/SKILL.md"]
  orchestrator:
    skills: [".agents/skills/spectl-orchestrator/SKILL.md"]
  backend:
    skills: [".agents/skills/spectl-backend/SKILL.md"]
    writablePaths: ["crates/**", "internal/**"]
  frontend:
    skills: [".agents/skills/spectl-frontend/SKILL.md"]
    writablePaths: ["web/**"]
  design:
    skills: [".agents/skills/spectl-design/SKILL.md"]
    runtime: codex
  correctness:
    skills: [".agents/skills/spectl-correctness/SKILL.md"]
    runtime: codex
  security:
    skills: [".agents/skills/spectl-security/SKILL.md"]
    runtime: codex

# 2. Multi-workflow orchestration: compose shared roles above, controlling concurrency and order via mode and requires
workflows:
  feature:
    type: feature
    research:
      mode: parallel
      requires: []
      roles: [codebase, contracts]

    design:
      mode: sequential
      requires: ["research"]
      roles: [orchestrator]

    implement:
      mode: parallel
      requires: ["design"]
      roles: [backend, frontend]

    verify:
      mode: parallel
      requires: ["implement"]
      profile: local            # Optional: runs targeted specIds per shard loop + full --all regression after integration
      allowKnownFailures: true  # Optional (default true): set false for zero tolerance on known-failures.yaml waivers
      checks:
        - id: fmt_clippy_unit
          script:
            shell: bash
            run: cargo fmt --all -- --check && cargo clippy --workspace --all-targets -- -D warnings && cargo test --workspace --locked
          timeout: 300000

    review:
      mode: parallel
      requires: ["verify"]      # If set to ["implement"], runs concurrently alongside the verify stage
      roles: [design, correctness, security]

  fixes:
    type: fixes
    reproduce:
      kind: research
      requires: []
      roles: [reproducer]
    research:
      requires: ["reproduce"]
      roles: [codebase]
    implement:
      requires: ["research"]
      roles: [backend]
    verify:
      requires: ["implement"]
      profile: local
      checks:
        - id: unit_test
          script: { run: "cargo test --workspace --locked" }

  code-review:
    type: code-review
    review:
      mode: parallel
      requires: []
      roles: [design, correctness, security]
```

The Bug Fixer workflow (`fixes`) runs `reproduce → research → implement → verify`. Before research starts, the reproducer must return `"reproduced": true` and a read-only Bash `regressionScript`. The runner executes that script on the original code. If the agent reports `false` or the script already passes, the workflow stops with `FAST_FAIL` and `NOT_REPRODUCED`. Missing or invalid output causes `ERROR` and `AGENT_OUTPUT_INVALID`.

The researcher receives the reproduction evidence in `context.research` and the implementer receives both reports. During `implement`, turn the script's inputs and expected behavior into a permanent test in the project's normal suite. In the isolated shard worktree, stage only the tests with `git add` before editing production code. Keep that snapshot staged through retries and leave the fix unstaged. This also works for inline tests in the same file as the fix. Run the test before and after the fix and report it in `regressionTests` on every round.

For Go subtests, report the full name printed by `go test -v`, such as `TestHandler/single`. The staged patch can add the subtest label in a `t.Run` call or a table row inside the parent test. Stage any changes to `go.mod` and `go.sum` needed by the test. For each reported `_test.go` file, the runner includes those staged changes from the nearest enclosing Go module in the baseline.

Each `verify` round reruns the reproduction script on the candidate. The runner applies the staged test changes from the reported files to a fresh worktree at the shard's base commit and checks that the candidate still contains those changes. It runs the same focused command in both trees. The original must fail with the expected assertion and the candidate must pass. Both runs must print the test name and the corresponding literal output marker. An inconclusive baseline stops verification with an error.

The Bug Fixer returns missing tests and failed verification checks to `implement` in `context.reworkFeedback`. This includes failures from the integrated candidate. The implementer keeps the previous changes and the staged tests in its isolated worktree. The runner repeats `implement → verify` without repeating `reproduce` or `research`. Each round records its failure reasons in `blockingFindings`.

Both verification passes share `defaults.maxRounds`, including the first implementation attempt. The default of three rounds allows two retries. A successful round ends the loop. Exhaustion returns `FAST_FAIL` without delivering changes. Cancellation, guardrail violations and runtime errors stop the workflow immediately. A later **Rebase & Verify** reruns the reproduction script, regression tests and configured checks on the rebased candidate without starting a new repair loop.

The runner executes the script and test commands from the worktree root under Bash with `-eo pipefail` and the workflow's `shardEnv`. Use a trusted, isolated runner. Commands must leave the worktree unchanged and contain no credentials. The following exit codes apply to `regressionScript` only.

| Script exit | Original code | Candidate code |
| --- | --- | --- |
| `0` | Expected behavior already present. Stop. | Fix confirmed. Continue verification. |
| `1` | Reported bug confirmed. Continue to research. | Bug still present. Fail verification. |
| Other exit or timeout | Stop with a runtime error. | Stop with a runtime error. |

When a workflow has a `review` stage and no `implement` stage, the reviewers run once. For a text goal, the runner reviews the committed branch diff (`git diff <main-branch>...HEAD`). This includes changes since the merge base and excludes uncommitted edits and changes made only on the main branch. The runner checks local Git refs in order (`origin/HEAD`, `main`, `origin/main`, `master`, `origin/master`) without fetching.

To review a GitHub pull request, sign in with `gh auth login` and use the full `https://github.com/OWNER/REPO/pull/NUMBER` URL as the goal in the workbench or CLI. The runner reads the PR base and head commit IDs with `gh pr view`, fetches both commits over HTTPS with the active `gh` account, and checks out the head in the isolated worktree. Reviewers receive `git diff <base>...<head>`, including for fork PRs. The local checkout, index and tracking branches stay unchanged. The workflow and role skills come from the selected checkout. The PR worktree must pass the same workflow file check. Only review trusted code on an isolated runner because built-in agents have full access. A failed lookup, fetch, missing base or empty diff stops the review before any reviewer starts.

For a GitHub Issue or PR URL passed as the entire `--goal`, the CLI checks the current checkout and direct subfolders of the launch directory for a matching GitHub `origin`. The [workbench](workflow-web.md#interface) also checks saved projects first. The CLI clones a missing repository into `<launch directory>/<repo>` and runs the equivalent of `workflow init` if `workflows.yaml` is absent. A custom `--workflows` path selects its own checkout. Run `workflow status` in the selected checkout to see its history. Only run URLs for repositories whose workflows, skills and checks you trust.

An explicit `--type` takes priority. Otherwise a PR selects an available review workflow. Issue labels `bug` and `enhancement` select available fixes and feature workflows respectively. When no suggestion applies, the normal `defaultWorkflow` rules apply. Agents receive the Issue title and description as untrusted reference material.

The goal sets the review focus. The CLI and workbench show findings for a single `branch` shard. Rejection or a P0–P2 finding fails the run immediately after review. P3 suggestions are advisory. There is no rework or patch to land. For GitHub PRs, the trace retains the URL and full base and head commit IDs so you can [post comments or approve from the workbench](workflow-web.md#publishing-a-github-review). Running the workflow alone never publishes a review.

Field constraints and static/runtime semantics:

- **`defaultWorkflow`** (optional string): Default `workflows.<name>` selected when `--type` is omitted on the CLI; if omitted and `workflows` contains exactly one entry, that entry is selected automatically.
- **`defaults`** (global defaults overridable per workflow or role):
  - `runtime` (default `"claude"`), `maxParallel` (`1..=32`, default `4`), `maxRounds` (`1..=10`, default `3`), `portsPerShard` (`1..=16`, default `3`), `shardEnv` (dynamic port template map), and `protectedPaths` (at runtime, `workflows.yaml` itself—plus `spectl.config.yaml`, `knownFailuresFile`, and `specDir/**` whenever `spectl.config.yaml` is present—are automatically merged into the immutable set).
- **`roles.<name>`** (top-level reusable role pool):
  - `spectl workflow init` creates `.agents/skills/spectl-<role>/SKILL.md` alongside the workflow configuration for each generated role, including `frontend` when detected. Edit these files to customize the role procedures and commit them with the configuration. The runner resolves relative `skills` paths from the workflow directory and includes the file contents in each role's prompt or custom command input. A skill file that cannot be read stops the run before any agent starts. When loading a project without a `workflows.yaml`, `list`, `run` and the workbench use the offline stack defaults in memory without calling an agent. Existing skill files at the generated paths still apply, and built-in instructions replace missing ones. A missing file with any other name is an error.
  - Centrally declares each role's `runtime` (`"claude" | "codex" | "custom"`), optional `model`, `command` (`configScriptBlock`), `description`, `skills`, `instructions`, `writablePaths` (enforced only in `implement` stages), and `timeout`.
  - Generated roles omit `writablePaths`. After resolving stage overrides, an implementation role with no paths uses `["**"]`, which matches every repository path. A nonempty list limits the role to the specified paths. Without a design stage, the single shard inherits these paths.
  - Every agent receives the user's original request in `context.goal`. Implementers use it to interpret their shard. Reviewers also check the shard against it, because a plan can misread the request. Work assigned to other shards does not count as missing.
  - Planners receive `implementRoles` and `writablePathsByRole`. Implementers receive `role.writablePaths` and `shard.ownedPaths`. Both receive `protectedPaths`. An explicitly authorized `allowProtected` shard still has to preserve the workflow file.
  - An explicit `model` is passed as `--model` for built-in agents or as the optional `model` field in the JSON input of a role command. A stage can override the role model. Changing the runtime clears an inherited model. Omitting the model preserves runtime defaults. The [workbench](workflow-web.md#node-status-and-runtime) records the requested identifier with the run.
  - Built-in agents run with **Full Access** in every stage. Codex uses `--dangerously-bypass-approvals-and-sandbox` and Claude Code uses `--dangerously-skip-permissions`. A role with a custom `command` controls its own permissions. Use a trusted repository and an isolated runner. Worktree checks cannot prevent changes elsewhere on the host.
- **`workflows.<name>.type`** optionally selects the [workbench views](workflow-web.md#interface). Use `feature`, `fixes` or `code-review`. Multiple workflows can share a type. For example, a workflow named `audit` can declare `type: code-review` and run with `spectl workflow run --type audit --goal "Review the branch"`. The CLI flag still selects the workflow by name. The declared type only affects presentation. Each workflow needs at least one stage.
- **`workflows.<name>.<stage>`** (stage definitions alongside the optional type declaration):
  - **Automatic stage-kind inference and custom stages**: Built-in stage names `research`, `design`, `implement`, `verify`, and `review` select the corresponding worktree checks automatically; custom stages (such as `proto_implement` or `security_review`) simply declare `kind: research | design | implement | verify | review` explicitly to inherit the matching checks. A workflow can declare several `research`, `design` and `review` stages, and all of them run. It can declare only one `implement` and one `verify` stage, so combine their `roles` or `checks`.
  - **`requires`** (array of upstream stage names): Forms a stage-level directed acyclic graph (DAG). The engine performs cycle detection and unlocks stages in topological order—for example, when both `verify` and `review` declare `requires: ["implement"]`, **deterministic verification and multi-role reviews run concurrently** as soon as implementation finishes; when `review` declares `requires: ["verify"]`, review waits until deterministic verification is completely green to save tokens. Review stages run one after another in dependency order, and the first stage with blocking findings ends the round.
  - **`mode`** (`"parallel" | "sequential"`, default `"parallel"`, except `design` which defaults to `"sequential"`):
    - `"parallel"`: Runs `roles` (or `verify.checks`) under the stage concurrently, bounded by `defaults.maxParallel`;
    - `"sequential"`: Executes `roles` strictly one by one in list order (for instance, setting `mode: sequential` on `review` fails fast as soon as `correctness` rejects a change without spending tokens on `security`).
  - **`roles`** (ordered list of stage role references):
    - Accepts bare role name strings referencing top-level `roles` (e.g., `roles: [design, correctness, security]`, failing preflight with `UNKNOWN_ROLE` if undefined) as well as single-key objects `- {"security": {"timeout": 120000}}` for stage-local overrides or inline roles.
    - `research`, `design` and `review` must leave the worktree unchanged. The engine compares tree hashes before and after execution. Design emits a `FlowPlan` and each review starts a fresh process. For `implement`, the engine checks changes in the shard worktree against `shard.ownedPaths ∩ role.writablePaths` and rejects edits to `protectedPaths`.
  - **`verify`-stage fields**:
    - `checks[*]`: White-box build, linter, and unit-test script steps (reusing `profileHookStep`);
    - `profile` (optional string): References a profile in `spectl.config.yaml` when present. Configuring `profile` automatically runs **fast targeted `specIds` checks inside each shard loop and a full `--all` regression suite after all shards integrate**; repositories without HTTP APIs simply omit `profile` and rely purely on `checks`;
    - `allowKnownFailures` (optional boolean, default `true`): Whether to tolerate `XFAIL` waivers recorded in `known-failures.yaml`; setting `false` in a release-convergence workflow is equivalent to `spectl run --require-all-pass`.

#### 3.2 Plan, Review Verdict, and Workflow Status Schemas

Add three Draft 2020-12 JSON Schemas under `schemas/v1alpha1/`:

1. **`flow-plan.schema.json`** (`FlowPlan`, generated by `orchestrator` during the `design` stage, statically validated by the engine, and scheduled topologically by `requires`):
   - `apiVersion: "spectl/v1alpha1"`, `kind: "FlowPlan"`, `goal` (non-empty goal statement).
   - `design`: `{ summary: string, contracts: string[], assumptions?: string[] }` (top-level module boundaries, shared cross-module interface signatures, and conservative assumptions).
   - `shards` (implementation task graph topologically partitioned into parallel execution waves by `requires`):
   - Core `ShardPlan` fields:
     - `id` (`^[a-zA-Z0-9._-]+$`, globally unique);
     - `requires` (optional array of prerequisite shard `id`s; the engine verifies acyclicity and unlocks a shard only after all `requires` shards pass and integrate);
     - `role` (assigned `implement`-stage role name, e.g., `"backend"` or `"frontend"`, which must appear in `workflow.implement.roles`);
     - `reviewRoles` (optional subset of the review roles, e.g., `["design", "correctness", "security"]`; a review stage with none of its roles selected runs all of them, so a plan cannot skip a stage);
     - `title` and optional `commitSubject` (`<= 72` characters);
     - `ownedPaths` (non-empty list of relative paths or globs; any two shards placed in the same parallel wave after topological layering by `requires` must have strictly disjoint `ownedPaths`, otherwise validation fails with `PLAN_OVERLAP` requiring explicit `requires` ordering or narrower paths);
     - `specIds` (optional list of `Scenario.id`s statically verified against compiled project specs) and `specTags`;
     - `designNotes` (shard-specific design guidance) and `acceptanceCriteria` (non-empty list of checkable acceptance criteria);
     - `allowProtected` (boolean, default `false`; allowed to be `true` only when the user explicitly authorizes a contract-authoring wave on the CLI via `--allow-protected-plan`);
     - `maxRounds` (optional override for `defaults.maxRounds`).
2. **`flow-agent-io.schema.json`**:
   - A research stage named `reproduce` returns `{ reproduced: boolean, summary: string, regressionScript?: string, citations?: string[], constraints?: string[] }`. Include `regressionScript` exactly when `reproduced` is `true`. Otherwise, explain what prevented reproduction in `summary`.
   - `CoderOutput` contains `{ summary: string, assumptions: string[], selfVerified: boolean, regressionTests?: [{ file: string, name: string, command: string, failure: string, success: string }] }`. A shard with a reproduction script must report at least one test. Use the repository-relative file path, the exact new case name, a focused Bash command and distinct failure and success markers from the test runner.
   - `ReviewVerdict`: `{ approved: boolean, findings: [{ severity: "P0"|"P1"|"P2"|"P3", title: string, file: string, line?: integer, side?: "LEFT"|"RIGHT", detail: string, suggestedFix?: string }], verificationNote: string }`. Use `detail` for the problem and its impact. Put the concrete correction in `suggestedFix` when available. Use the repository-relative path and one-based line number in the reviewed diff. `RIGHT` identifies the new version and `LEFT` the original. An omitted side defaults to the new version for existing files and the original for deleted files. Omit the line for file comments. A review passes if and only if `approved == true` and zero `P0`, `P1`, or `P2` findings are present.
3. **`workflow-status.schema.json`** (`WorkflowStatus` / `FlowReport`, read live by `spectl workflow status` and emitted when `run` finishes):
   - Records `runId`, `workflowType`, `goal`, `state` (`RUNNING | PASSED | FAST_FAIL | ERROR | CANCELLED`), `startedAt` / `elapsedMs`, `baseGitSha`, `baselineManifestDigest`, per-stage and per-role live states and round trajectories (`PENDING | RUNNING | PASSED | REJECTED | FAST_FAIL`, per-round `verify` summaries, resolved blocking findings, `P3` suggestions, integrated commit SHAs), final full-suite verification results, `diagnostics`, and `exitCode`.

#### 3.3 CLI Subcommands and Exit Codes

Initialization asks Claude Code to inspect project instructions, CI, manifests and test scripts. If the call fails, spectl tries Codex. Each call has a 60-second timeout. The agent should prefer local targets that manage dependencies and return two single-line Bash commands, one for feature checks and one for bug fix regression tests. spectl checks their syntax without running them. A missing or invalid recommendation falls back to the existing stack rules for both commands. Stack detection still determines the roles and optional spectl profile.

Add a top-level `spectl workflow` subcommand group in `spectl-cli` ([cli.rs](../../crates/spectl-cli/src/cli.rs)) sharing `--workflows <PATH>` (default `./workflows.yaml`):

```bash
spectl workflow init                                      # Analyze project checks and scaffold workflows.yaml and role skills
spectl workflow list                                      # Validate offline and list available workflows with stage & role topology
spectl workflow run --type "feature" --goal "..."         # Run the selected workflow through verification, review, and landing
spectl workflow run --type code-review --goal "Check error handling on this branch"
spectl workflow run --goal "https://github.com/OWNER/REPO/issues/42"
spectl workflow run --goal "https://github.com/OWNER/REPO/pull/123"
spectl workflow run --type code-review --goal "https://github.com/OWNER/REPO/pull/123"
spectl workflow status                                    # Inspect live stage, role, and round status of the active or latest run
spectl workflow runtime list                              # Detect local agent runtimes, versions, and authentication status
```

| Command | Flags | Behavior |
| --- | --- | --- |
| `spectl workflow init` | `[--force]` | Ask a read-only agent to choose verification commands, then generate `workflows.yaml` with `feature` (default), `fixes`, `code-review` and their role skills. Use `--force` to replace the workflow configuration. Existing skill files are preserved. |
| `spectl workflow list` | `[--format console\|json]` | Validate `workflows.yaml` schema, `roles` references, and acyclic stage `requires` topology completely offline, then print declared workflows (e.g., `code-review`, `feature` [default], `fixes`) and their stage graphs in deterministic order. |
| `spectl workflow run` | `[--type <NAME>] --goal <TEXT> [--commit] [--format console\|json] [--output <PATH>]` | Execute the workflow selected by `--type` (defaulting to `defaultWorkflow`): freeze `BaselineManifest`, advance the stage DAG, isolate external `git worktree`s and dynamic ports, run bounded rework loops, run full integrated verification, land changes into the main working tree, and update the shared SQLite snapshot throughout execution. |
| `spectl workflow web` | `[--port <PORT>]` | Serve the local [workflow workbench](workflow-web.md) with the same task history as the CLI. |
| `spectl workflow status` | `[--id <RUN_ID>] [--format console\|json]` | Read-only inspection of the currently running (or most recently completed) workflow for the repository: displays current stage, parallel role progress and active round (e.g., `implement.backend: round 2/3`), verification/review verdicts, and elapsed time; exits `4` with an informational message if no run record exists. |
| `spectl workflow runtime list` | `[--format console\|json]` | Probe supported runtimes (`claude`, `codex`, `custom`) under `spectl-workflow`'s isolated agent environment, reporting availability (`READY \| UNAUTHENTICATED \| MISSING`), binary path, CLI version, and active authentication mode (subscription with its plan vs. API key). |

Exit codes align strictly with `spectl_core::error::ExitCode`:

- `0`: `init` scaffolded successfully; `list` validated cleanly; `status` queried successfully; `run` passed all verification and review gates and landed cleanly.
- `1`: Reproduction failed (`NOT_REPRODUCED`), a shard hit `FAST_FAIL` (failed `verify` or still had `P0`–`P2` `REVIEW_REJECTED` findings within `maxRounds`), or post-integration full verification failed.
- `2`: `workflows.yaml` or `FlowPlan` preflight / guardrail violation (`SCHEMA_ERROR`, unknown `--type` or `UNKNOWN_ROLE`, `PLAN_OVERLAP`, `BaselineManifest` / `protectedPaths` tampering triggering `GUARDRAIL_VIOLATION`, writes outside `ownedPaths` triggering `SCOPE_VIOLATION`, or `--commit` requested on a dirty main working tree).
- `3`: Infrastructure or runtime execution error (`WORKTREE_ERROR`, `AGENT_EXECUTION_FAILED`, `AGENT_OUTPUT_INVALID`, `SERVICE_START_FAILED`, `PROFILE_HOOK_FAILED`, or patch landing conflict).
- `4`: `spectl workflow list` found zero workflows defined, or `spectl workflow status` found no matching run record.
- `130`: Interrupted by `Ctrl-C`; marks the run as `CANCELLED`, sends `killpg` to all active agent subprocess groups and managed service process groups, and removes temporary worktrees.

#### 3.4 Diagnostic Codes, Credential Isolation, and Offline Guarantees

- Add stable workflow diagnostic codes aligned with the [error.rs](../../crates/spectl-core/src/error.rs) hierarchy: `UNKNOWN_WORKFLOW`, `UNKNOWN_ROLE`, `STAGE_CYCLE`, `PLAN_OVERLAP`, `GUARDRAIL_VIOLATION`, `SCOPE_VIOLATION`, `AGENT_EXECUTION_FAILED`, `AGENT_OUTPUT_INVALID`, `NOT_REPRODUCED`, `REVIEW_REJECTED`, and `WORKTREE_ERROR`.
- **Hard isolation between target service credentials and coding agents**: `research`, `design`, `implement`, and `review` role subprocesses inherit only a minimal toolchain environment allowlist (`PATH`, `HOME`, `USER`, `LANG`, `TERM`, `TMPDIR`, build caches, and the local agent CLI's own authentication variables) and **never receive** business API tokens from `profiles.<profile>.auth`, preventing prompt-injection payloads inside test fixtures from exfiltrating service credentials; all diagnostic outputs pass through `mask_secrets_and_controls`.
- **Zero side effects for offline commands**: `spectl validate`, `spectl lint`, `spectl workflow list`, and `spectl workflow status` remain 100% offline—they make no network calls, spawn no service or agent processes, and create no worktrees.

### 4. Compatibility and rollback

| Surface | Impact and mitigation |
| --- | --- |
| Existing `spectl.config.yaml` and `spectl-core` callers | Zero schema changes to `spectl.config.yaml`; workflow configuration lives independently in `workflows.yaml` and orchestration logic is isolated in `crates/spectl-workflow` and `crates/spectl-cli`; pure library/CLI projects without HTTP endpoints can run `spectl workflow` without `spectl.config.yaml`. |
| Existing `Scenario` `specDigest`, `known-failures.yaml`, and `Report` | Completely unchanged; `spectl workflow` consumes `spectl-core`'s existing `Report` structure directly, remaining 100% compatible with `spectl next` and CI JUnit pipelines. |
| Rollback | Remove `workflows.yaml` and revert the `spectl` binary; existing `spectl.config.yaml` files and specification suites are unaffected. |

### 5. Test plan

| Risk | Level | Checkable assertion |
| --- | --- | --- |
| Overlapping paths across concurrent shards in the same wave cause merge conflicts | unit + integration | Plan validator returns exit `2` (`PLAN_OVERLAP`) when two shards in the same parallel wave declare `"crates/foo"` and `"crates/foo/src/lib.rs"` (or `"src/**/*.rs"` and `"src/api/mod.rs"`), while allowing `"src/*.rs"` vs. `"src/*.md"` or shards ordered via `requires`. |
| Implementer tampers with spec assertions or adds waivers to `known-failures.yaml` | integration | Modifying an assertion line in `specs/orders.yaml` or appending an entry to `known-failures.yaml` inside a shard worktree causes `verify` to fail immediately with `GUARDRAIL_VIOLATION` (exit `2`, reporting `specDigest` mismatch) before sending any network requests. |
| Implementer modifies files outside `ownedPaths` | integration | Editing or creating files outside the authorized path set fails `verify` with `SCOPE_VIOLATION`, whereas transient cache artifacts generated during `verify.checks` itself are cleaned automatically without false positives. |
| Concurrent shard verifications collide on local ports | integration | When 3 concurrent shards boot `order-api-mock` via `services.order-api.script` and `shardEnv.ORDER_HTTP_URL: "http://127.0.0.1:${PORT_0}"`, three isolated process groups bind distinct free ports, pass verification concurrently, and leave zero child processes behind on exit. |
| Read-only reviewer mutates worktree files | integration | A mock `custom` reviewer that appends a comment to a tracked file triggers a before/after worktree tree-hash mismatch, causing `spectl-workflow` to abort immediately with exit `2` (`GUARDRAIL_VIOLATION`). |
| Reviewer rejects round 1 with `P1`, passes round 2 after repair, and `status` reflects live progress | integration | Using deterministic mock agents: round 1 reviewer returns `P1` (`approved: false`), querying `spectl workflow status --format json` mid-run observes `round: 2`, and round 2 passes review and lands a clean patch onto the main working tree without moving `HEAD`. |
| Unconverged repair loop burns unbounded tokens | integration | A mock implementer that fails continuously halts promptly at `maxRounds: 2` with exit `1`; `spectl workflow status` reports `FAST_FAIL`, the main working tree remains untouched, and all managed service process groups are reaped. |
| Target service `auth` secrets leak to coding agents | integration | With `TENANT_A_AUTH="Bearer secret"` configured in `profiles.local.auth`, an environment-dumping mock implementer observes no `TENANT_A_AUTH` variable in its subprocess environment, while subsequent `spectl-core` scenario requests still send the header normally. |

### 6. Implementation milestones

1. **Milestone 1 — `workflows.yaml` compiler validation, `init`, and `list`**:
   Create `crates/spectl-workflow`, implement `workflows.schema.json` validation, `roles` resolution, and acyclic stage `requires` DAG topological sorting, plus stack-detecting `spectl workflow init` (`feature` / `fixes` / `code-review` scaffolding) and offline `spectl workflow list`.
2. **Milestone 2 — Sandbox guardrails and deterministic `verify` kernel**:
   Implement `FlowPlan` path-disjointness checks, `BaselineManifest` (`specDigest` + protected file hash freezing), out-of-tree `git worktree` management, `shardEnv` free-port leasing, combined white-box `checks` + `spectl-core` black-box verification, and non-destructive main-tree landing inside `spectl-workflow`.
3. **Milestone 3 — Multi-role agent process scheduling, `spectl workflow run`, and `status`**:
   Wire `claude` / `codex` / `custom` runtime executors over `env_clear()` process groups, enforce stage `mode: parallel | sequential` concurrency, read-only reviewer tree-hash checks, targeted rework routing, `maxRounds` circuit breaking, transactional SQLite persistence, and `spectl workflow status`.

## Drawbacks

- **Disk and build overhead across multiple worktrees in compiled languages**: Rust, Go, and C++ repositories trigger separate incremental build directories per external `git worktree` by default; sharing `CARGO_TARGET_DIR` via environment variables saves disk space and duplicate builds, but introduces Cargo file-lock contention across concurrent shards (mitigated by `sccache` or a shared `GOCACHE`).
- **External agent CLI flag drift**: Delegating reasoning to external CLIs such as `claude` and `codex` exposes runtime adapters to upstream flag changes across CLI upgrades; mitigated by allowing any role or stage override to specify `command` and replace the built-in `runtime` template immediately.

## Alternatives

- **Embed OpenAI / Anthropic / Gemini HTTP clients and tool-calling loops directly in `spectl`** — Rejected because rebuilding file editing, shell sandboxing, and context compaction inside `spectl` duplicates dedicated coding agents, introduces cloud API key management overhead, and cannot reuse developers' existing agent subscriptions or local MCP toolchains.
- **Skip `git worktree` isolation and edit the main working tree concurrently with `ownedPaths` file locks** — Rejected because compilers and test suites (`cargo test`, `go test`, `spectl run`) observe the entire working tree; a half-written syntax error in one shard would break `verify` across all healthy sibling shards instead of isolating the blast radius.
- **Have the same coder session self-review before committing** — Rejected because same-context self-review readily rationalizes existing implementation assumptions; adversarial review requires a fresh process (and optionally a heterogeneous model) operating read-only over only the diff and contract.

## Unresolved Questions

None

## References

1. [Shopify Engineering — Rewriting the Storefront Renderer with Specification Queues and Ratchets](https://shopify.engineering/)
2. [Playwright Test Configuration — `webServer` Lifecycle](https://playwright.dev/docs/test-webserver)
