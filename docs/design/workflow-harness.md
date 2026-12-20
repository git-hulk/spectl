# 支持确定性多智能体工作流引擎（`spectl workflow`）

PRD: N/A — 工程侧发起
关联设计: [design.md](../design.md), [security.md](../security.md), [setup-teardown-script.md](setup-teardown-script.md), [profile-managed-services.md](profile-managed-services.md)
仓库: `spectl`

## 摘要（Summary）

新增正交的 `spectl-workflow` Crate、独立的一等公民工作流配置文件 **`workflows.yaml`**（`kind: Workflows`），并在 CLI 中仅暴露极简的四个子命令（`spectl workflow init | list | run | status`），将 `spectl` 扩展为单一静态二进制、跨语言的**确定性多角色团队工作流底座（Team Agents Harness）**。`spectl.config.yaml` 保持 **100% 零修改**；即便是尚未引入 HTTP API Spec 的纯代码库、CLI 或前端项目，仅凭一份 `workflows.yaml` 也能独立开箱使用。

工作流采用职责正交、权限受引擎硬控的 **Team Agents 四核 + 自由扩编模型**：由 **`@orchestrator`（编排者）** 统筹全局，先扇出并行的 **`@researcher`（调研者）** 摸清代码库现状与约束，基于调研证据完成顶层设计与正交波次拆片；再按专长派发给隔离沙盒中的 **`@implementer`（实现者）** 编码并通过 `spectl` 确定性验证门禁；最后拉起全新上下文的 **`@reviewer`（审查者）** 并行挑刺会审。除开箱即用的四大核心角色外，任意项目均可在配置中基于这四类权限底座**自由扩编专属领域角色**（如 `@security-reviewer`、`@dba-reviewer`、`@frontend-impl`、`@spec-author` 等），由编排者按角色的职责描述自动路由派单。`spectl-core` 保持 **100% 零 LLM 依赖**，所有推理轮次通过标准子进程协议委托给本地 Agent CLI（`claude`、`codex` 或 `custom`）。

## 背景与动机（Motivation）

`spectl` 目前已经具备了自治编码工作流最难构建的三块基石：

1. 带 SHA-256 `specDigest` 防篡改摘要的确定性外部行为契约，以及单向收敛的 `known-failures.yaml`（`XFAIL` / `XPASS`）回归棘轮；
2. 基于复杂度排序的任务队列（`spectl next --report`）与参考实现 vs 候选实现差分对比（`spectl diff`）；
3. [profile-managed-services.md](profile-managed-services.md) 引入的隔离进程组服务托管能力（`services.<name>.script`、`profile.setup` / `teardown`、`env_clear()` 与逆序 `killpg` 回收）。

但在实际跨项目落地 AI-Native 工作流时，各业务仓库仍需在 `spectl` 外围手搓脆弱的 Shell 或 Python 胶水脚本，面临三个突出痛点：

- **并发冲突与协调税（Swarm Tax）**：多个 Coding Agent 并行修改代码时，若不提前把共享接口抽到前置串行波次、不机械校验并发分片的写入范围（`ownedPaths`）互不重叠，极易产生大面积合并冲突。
- **单机多实例端口抢占**：正如 [profile-managed-services.md](profile-managed-services.md) 在局限性中所指出的，同一宿主机并发运行多个 `spectl` 实例会争抢固定端口，亟需由调度层按 Worktree 动态分配空闲端口并注入 `{env: VAR}`。
- **篡改测试作弊（Reward Hacking）与自审盲区**：Agent 在测试连续报错时倾向于弱化 Spec 断言、偷加 `XFAIL` 豁免或删改测试；同时，让同一个编码上下文审查自己的 Diff 极难发现边界遗漏。

把这套确定性控制面内置到 `spectl` 中，能让任何语言的项目通过一条 `spectl workflow init` 在 30 秒内获得生产级的多 Agent 并发研发闭环，同时避免把迭代极快的各家大模型 HTTP SDK 耦合进 `spectl`。

## 详细设计（Detailed Design）

### 1. 核心机制与架构决策

`spectl-workflow` 位于 `spectl-core` 之上，直接复用现有的进程组沙盒原语（`env_clear()`、受限输出捕获、敏感信息脱敏与 `killpg` 清理）。所有外部 Agent 均被视为“不可信子进程”，受前置与后置确定性门禁约束：

| 架构决策点 | 选型方案 | 可证伪理由（何时另一种方案更优） |
| --- | --- | --- |
| Crate 边界与零 LLM SDK 依赖 | 所有编排逻辑放入新增的 `crates/spectl-workflow`；`crates/spectl-core` 不感知任何 Agent 概念；通过 OS 子进程（`stdin` 输入 → `jsonschema` 校验 `stdout`）调用本地 `claude`、`codex` 或 `custom` 命令 | 保持 `spectl-core` 纯净轻量、不触碰大模型 API Key，且允许团队为不同角色配备异构模型交叉制衡（如 `claude` 当 `@lead`/`@reviewer`、`codex` 当 `@coder`）。仅当目标运行环境完全无法安装任何本地 Agent CLI 时内置 HTTP SDK 才占优（即便如此，用 `backend: custom` 包装 20 行脚本即可覆盖）。 |
| 独立 `workflows.yaml` 配置文件（与 `spectl.config.yaml` 解耦） | 工作流定义存放在独立的 **`workflows.yaml`**（`apiVersion: spectl/v1alpha1`, `kind: Workflows`），默认初始化提供 `feature` 与 `fixes` 两套工作流；`spectl.config.yaml` 的 Schema 保持零改动，仅在 `verify` 阶段配置了 `profile` 时按需加载 `spectl.config.yaml` | 遵循关注点分离（API 契约环境配置 vs 研发团队 Agent 编排配置）；允许无 HTTP 接口的纯库/前端/CLI 项目不建 `spectl.config.yaml` 即可独立使用 `spectl workflow`，同时满足同一项目区分“新特性全流程（`feature`）”与“缺陷修复流（`fixes`）”的真实诉求。 |
| 顶层共享 `roles` 池 + 阶段编排（`roles` / `mode` / `requires`） | 在 `workflows.yaml` 顶层声明可跨多套工作流复用的 **`roles`** 定义池；在具体工作流的阶段下（`research`、`design`、`implement`、`verify`、`review`）通过有序列表 **`roles: [roleA, roleB]`** 引用（亦支持 `- {"roleA": {...}}` 做阶段局部参数覆写或临时内联角色），通过 **`mode: parallel \| sequential`** 控制并发或串行，通过 **`requires: [...]`** 构成阶段间 DAG | 既保证 `feature`、`fixes` 等多套工作流共用同一批角色配置（零重复拷贝），又让单条工作流的定义压缩到十几行，一眼看清工序流向；角色进入哪个阶段就自动套上该阶段的硬沙盒权限（只读调研、隔离 Worktree 受限写入、全新进程只读审查）。 |
| 极简四命令 CLI 暴露面（`init \| list \| run \| status`） | 不将内部 Worktree、波次合并与单步校验等底层机制泄漏为 CLI 子命令，对外仅暴露 4 个正交命令：`spectl workflow init`、`spectl workflow list`、`spectl workflow run`、`spectl workflow status`；运行期间实时将阶段与角色进度原子落盘至外部 `status.json` 供 `status` 随时观测 | 遵循最小公共契约面原则，所有沙盒生命周期与失败清理均在 `spectl workflow run` 进程内闭环保障，避免对外暴露十几条状态耦合的底层命令导致误操作或残留僵尸 Worktree。 |
| `requires` 阶段 DAG + 精准打回（Targeted Rework） | 引擎对 `workflow` 下各阶段按 `requires` 做无环拓扑调度（例如 `verify` 与 `review` 若都声明 `requires: ["implement"]` 则可在实现完成后并行执行；若 `review` 声明 `requires: ["verify"]` 则先过机审再进 AI 审查）；当 `verify` 或 `review` 未通过时，按报错文件路径精准打回 `implement` 阶段对应的负责角色重修，并自动重跑下游依赖阶段 | 通用 `requires` DAG 让团队能自由选择“省 Token 串行门禁（`implement → verify → review`）”或“低延迟并发验证审查（`implement → [verify, review]`）”，无需修改任何引擎代码。 |
| 仓库外 Worktree 存储与无损落盘 | 临时 `git worktree` 与实时运行状态（`status.json`）统一存放在仓库工作树之外（Linux 为 `$XDG_CACHE_HOME/spectl/workflows/<repo-id>/<run-id>/`，macOS 为 `~/Library/Caches/spectl/workflows/...`），通过临时分支 `spectl-wf/<run-id>/integration` 归并；收尾默认只将补丁干净应用回主工作区而不移动 `HEAD`（传 `--commit` 才生成每分片一笔原子提交） | 执行中途或触发 `FAST_FAIL` 时主工作区保持 100% 干净，不会产生未跟踪文件污染 `git status`，且允许在另一终端随时通过 `spectl workflow status` 查看实时阶段与各角色轮次进度。 |
| 分片级动态端口租约（`shardEnv`） | 每个分片执行验证前自动预留 `K` 个本地空闲 TCP 端口，展开 `defaults.shardEnv` 模板（`${PORT_0}`、`${PORT_1}`、`${SHARD_ID}`、`${WORKTREE_DIR}`）并覆盖注入 `verify.checks` 与 `spectl-core` Profile 解析环境 | 无需修改磁盘上的 `spectl.config.yaml`，直接咬合现有的 `baseUrl: {env: ORDER_HTTP_URL}` 与 `services.<name>.script`，让 4 个并发分片各自拉起独立端口的候选服务并行跑黑盒测试。 |
| 密码学级 `BaselineManifest` 与 Reviewer 只读树校验 | 启动时冻结 `baseGitSha`、`workflowsSha256`、`configSha256`、`knownFailuresSha256`、全量 `specId -> specDigest` 映射及 `protectedPaths` 文件哈希；每次 `verify` 与 `reviewer` 执行前后强制复核；`reviewer` 运行前后额外比对 Worktree 全树哈希 | 从机制上杜绝篡改 Spec 断言、偷加 `known-failures.yaml` 豁免或偷改配置蒙混过关（违规直接返回 Exit `2` `GUARDRAIL_VIOLATION`）；即便 `custom` Reviewer 缺乏系统级只读沙盒参数，改写任何一字节也会被树哈希比对当场拦截。 |
| 有界打回循环（`maxRounds` 熔断器） | 单分片 `Implement → Verify → Fresh Review` 循环上限为 `defaults.maxRounds`（默认 `3`）；每轮必须拉起**全新零历史进程**的 Reviewer；超限未过立即标记 `FAST_FAIL` 停机 | 全新 Reviewer 进程彻底消除前序对话的沉没成本偏见；`maxRounds` 践行快速止损（Fast-Fail），防止因需求歧义或分片粒度不当导致无限烧 Token。 |

下图展示了 `spectl workflow run` 跨阶段推进、多 Worktree 并行实现与对抗审查的完整时序：

```mermaid
sequenceDiagram
  participant User as "开发者 / 宿主 Agent / CI"
  participant Flow as "spectl-workflow (铁面门禁与沙盒引擎)"
  participant Orch as "@orchestrator (编排者, 只读总控)"
  participant Res as "@researcher-* (调研者, 并行只读)"
  participant Impl as "@implementer-* (实现者, 隔离 Worktree)"
  participant Core as "spectl-core (确定性 Verify 门禁)"
  participant Rev as "@reviewer-* (审查者, 全新只读进程)"

  User->>Flow: "spectl workflow run --type feature --goal ..."
  Flow->>Core: "冻结 BaselineManifest 并初始化实时 status.json"
  Flow->>Orch: "输入目标 + 团队角色名册 (team.roles) -> 生成并行调研议题"
  par "多路并行调研 (不污染主控上下文)"
    Flow->>Res: "摸底模块分层 / 调用链 / 相邻实现 / 兼容性约束 (只读)"
    Res-->>Orch: "返回高密度结构化调研证据 (文件行号 + 约束摘要)"
  end
  Orch-->>Flow: "基于调研证据产出顶层架构契约 + 波次分片计划与角色指派 (FlowPlan)"
  Flow->>Flow: "静态校验 FlowPlan Schema、角色权限边界与同波次 ownedPaths 无交集"
  loop "按序遍历每个开发波次 W"
    Flow->>Flow: "创建外部 git worktrees 并租借注入 shardEnv 空闲端口"
    par "并行执行波次 W 内各分片 S (派发给指定专长的 @implementer)"
      loop "第 1..maxRounds 轮"
        Flow->>Impl: "挂载角色专属 skills，在授权目录内编码实现"
        Flow->>Flow: "校验 BaselineManifest (防篡改测试) 与 ownedPaths ∩ writablePaths (防越界)"
        Flow->>Core: "跑白盒 verify.checks + 托管 service.script + spectl 黑盒契约"
        alt "护栏违规或确定性 Verify 未过"
          Flow-->>Impl: "提取结构化失败证据喂入下一轮修复"
        else "确定性 Verify 全绿 (Exit 0)"
          Flow->>Rev: "并行拉起指派的全新只读 @reviewer 角色会审 (git diff + 契约)"
          Flow->>Flow: "校验各 Reviewer 未改动 Worktree 树哈希，聚合会审结果"
          alt "全员 approved 且零 P0..P2 问题"
            Flow-->>Flow: "标记分片 S 为 PASSED"
          else "任一 Reviewer 检出 P0..P2 阻塞问题"
            Flow-->>Impl: "合并阻塞问题清单喂入下一轮修复"
          end
        end
      end
    end
    Flow->>Flow: "将 PASSED 分片按序 cherry-pick 到集成分支"
  end
  Flow->>Core: "在集成树上跑全量 verify.checks + spectl run --all 回归棘轮"
  Flow->>Flow: "Finalize 回写主工作区并清理全部临时资源"
  Flow-->>User: "输出按团队角色归档的 FlowReport 与确定性退出码"
```

### 2. 研发流变化对比

```mermaid
flowchart LR
  Report["spectl run / diff / next 队列或用户需求"] -. "移除: 手工拼 Prompt 与脆弱胶水脚本" .-> Manual["单 Agent 直接改主工作区 & 争抢固定本地端口"]
  Report --> Plan["Planner / validate-plan (正交波次 DAG + BaselineManifest 冻结)"]
  Plan --> Setup["wave-setup (外部隔离 git worktrees + 动态 shardEnv 端口)"]
  Setup --> Loop["分片并行闭环: Coder -> 零信任 Verify -> 全新只读 Reviewer"]
  Manual -. "移除: 无护栏直接污染主干" .-> MainTree["主工作区 (Main Working Tree)"]
  Loop --> Integ["wave-integrate + 全量回归 verify-all (白盒单测 + spectl 棘轮)"]
  Integ --> Final["finalize (干净补丁或分片原子 Commit + 自动清理)"]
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

灰色节点为现有的 `spectl` 输入源与开发者主工作区，绿色节点与实线为新增的 `spectl-workflow` 确定性阶段，红色虚线为被替代的“单 Agent 直接在主工作区无隔离修改、共用固定端口”的手工模式。

### 3. 协议与 Schema 变更

#### 3.1 独立工作流配置 Schema（`schemas/v1alpha1/workflows.schema.json`）

`spectl.config.yaml`（`kind: Config`）与 `known-failures.yaml`（`kind: Baseline`）保持 **100% 原样不变**。新增独立配置文件 **`workflows.yaml`**（默认路径 `./workflows.yaml`，可通过 `--workflows <PATH>` 指定），`spectl workflow init` 默认初始化 `feature` 与 `fixes` 两套工作流：

```yaml
apiVersion: spectl/v1alpha1
kind: Workflows
defaultWorkflow: feature

defaults:
  backend: claude
  maxParallel: 4
  maxRounds: 3
  shardEnv:
    PORT: "${PORT_0}"
    ORDER_HTTP_URL: "http://127.0.0.1:${PORT_0}"
    ORDER_GRAPHQL_URL: "http://127.0.0.1:${PORT_0}/graphql"
  protectedPaths:
    - "scripts/verify.sh"
    - "migrations/**"

# 1. 顶层共享角色库：定义一次，跨多个工作流直接按名复用
roles:
  codebase:
    description: "调研代码库模块边界、上下游调用链与相邻特性实现"
  contracts:
    description: "调研外部 API 规范、兼容性与数据模型约束"
  orchestrator:
    description: "汇总调研证据，制定跨模块接口契约并拆解实现任务"
  backend:
    backend: codex
    writablePaths: ["crates/**", "internal/**"]
    skills: ["~/.agents/skills/wise-coding/SKILL.md"]
  frontend:
    writablePaths: ["web/**"]
    skills: ["~/.agents/skills/impeccable/SKILL.md"]
  design:
    description: "审查模块正交性、最小暴露面与顶层设计契约一致性"
  correctness:
    skills: ["~/.agents/skills/wise-code-review/SKILL.md"]
    description: "审查业务逻辑、边界条件、错误处理与资源生命周期"
  security:
    description: "审查认证鉴权、跨租户数据隔离与敏感信息泄漏"

# 2. 多套工作流编排：直接组合上面的 roles，用 mode 和 requires 控制并发与顺序
workflows:
  feature:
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
      profile: local            # 可选：填写后自动执行“局部跑关联用例 + 合入后跑 --all 全量回归”
      allowKnownFailures: true  # 可选（默认 true）：设为 false 时对 known-failures.yaml 豁免项零容忍
      checks:
        - id: fmt_clippy_unit
          script:
            shell: bash
            run: cargo fmt --all -- --check && cargo clippy --workspace --all-targets -- -D warnings && cargo test --workspace --locked
          timeout: 300000

    review:
      mode: parallel
      requires: ["verify"]      # 若设为 ["implement"]，则与 verify 阶段同时并行执行
      roles: [design, correctness, security]

  fixes:
    research:
      requires: []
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
    review:
      mode: parallel
      requires: ["verify"]
      roles: [correctness, security]
```

字段约束与静态/运行时语义：

- **`defaultWorkflow`**（可选字符串）：未在 CLI 指定工作流名时默认选用的 `workflows.<name>`；若省略且 `workflows` 仅有一个条目则自动选用该条目。
- **`defaults`**（全局默认参数，可被具体工作流或角色覆写）：
  - `backend`（默认 `"claude"`）、`maxParallel`（`1..=32`，默认 `4`）、`maxRounds`（`1..=10`，默认 `3`）、`portsPerShard`（`1..=16`，默认 `3`）、`shardEnv`（动态端口模板映射）以及 `protectedPaths`（运行时自动将 `workflows.yaml` 本身，以及存在 `spectl.config.yaml` 时的 `spectl.config.yaml`、`knownFailuresFile`、`specDir/**` 并入锁死清单）。
- **`roles.<name>`**（顶层可复用角色池）：
  - 集中声明每个角色的 `backend`（`"claude" | "codex" | "custom"`）、`command`（`configScriptBlock`）、`description`、`skills`、`instructions`、`writablePaths`（仅在 `implement` 阶段生效）及 `timeout`。
  - 顶层 `roles` 无需重复标注角色类型，被哪个阶段引用就自动受该阶段的硬沙盒约束。
- **`workflows.<name>.<stage>`**（扁平阶段块，每个键即为一个阶段名）：
  - **阶段类型自动推导与自由扩展**：内置标准阶段名 `research`、`design`、`implement`、`verify`、`review` 自动绑定对应的沙盒语义；若项目自定义额外阶段（如 `proto_implement`、`security_review`），只需显式声明 `kind: research | design | implement | verify | review` 即可继承对应沙盒权限。
  - **`requires`**（阶段依赖数组）：构成阶段级有向无环图（DAG）。引擎做环检测并按拓扑顺序解锁阶段——例如当 `verify` 和 `review` 均声明 `requires: ["implement"]` 时，实现完成后**确定性验证与多角色 Review 可同时并行开跑**；当 `review` 声明 `requires: ["verify"]` 时，则等验证全绿后再拉起 Review 省 Token。
  - **`mode`**（`"parallel" | "sequential"`，默认 `"parallel"`，其中 `design` 默认 `"sequential"`）：
    - `"parallel"`：并发运行该阶段下的 `roles`（或 `verify.checks`），受 `defaults.maxParallel` 并发上限保护；
    - `"sequential"`：严格按 `roles` 列表书写顺序逐个串行执行（例如在 `review` 中设 `mode: sequential` 可实现“一旦 `correctness` 报错立即快速失败打回，不必继续消耗 `security` 的 Token”）。
  - **`roles`**（阶段角色引用有序列表）：
    - 支持直接按名称字符串引用顶层 `roles`（如 `roles: [design, correctness, security]`，引用不存在的角色名时预检报 `UNKNOWN_ROLE`），同时兼容单键对象 `- {"security": {"timeout": 120000}}` 做阶段局部覆写或临时内联角色。
    - 引擎按所属阶段的语义自动套上硬沙盒：`research` 阶段**严格只读**；`design` 阶段**全局只读并输出 `FlowPlan`**；`implement` 阶段**运行于独立外部 `git worktree`，仅可写入 `shard.ownedPaths ∩ role.writablePaths` 且禁碰 `protectedPaths`**；`review` 阶段**每次拉起全新零历史进程且运行前后强制比对文件树哈希确保零写入**。
  - **`verify` 阶段专属字段**：
    - `checks[*]`：白盒编译/Linter/单测脚本列表（复用 `profileHookStep`）；
    - `profile`（可选字符串）：当仓库存在 `spectl.config.yaml` 时指向其中的 Profile 名。只要配置了 `profile`，引擎默认自动执行**“单任务循环内仅跑关联 `specIds` 秒级快检，全任务合入集成树后跑 `--all` 全量回归”**；若仓库无 HTTP 接口，省略 `profile` 即可纯靠 `checks` 运行；
    - `allowKnownFailures`（可选布尔值，默认 `true`）：是否容忍 `known-failures.yaml` 中的已知豁免项（`XFAIL`）；在发版收敛流中设为 `false` 即等价于 `spectl run --require-all-pass`。

#### 3.2 计划、审查结论与工作流报告 Schema

在 `schemas/v1alpha1/` 下新增三份 Draft 2020-12 Schema：

1. **`flow-plan.schema.json`**（`FlowPlan`，由 `design` 阶段的 `orchestrator` 生成，由引擎内部静态校验并按 `requires` 拓扑调度）：
   - `apiVersion: "spectl/v1alpha1"`、`kind: "FlowPlan"`、`goal`（非空目标描述）。
   - `design`：`{ summary: string, contracts: string[], assumptions?: string[] }`（顶层模块边界、跨模块共享接口签名、保守假设记录）。
   - `shards`（编码阶段任务图，由引擎按 `requires` 自动拓扑排序为并行执行批次）：
   - `ShardPlan` 核心字段：
     - `id`（`^[a-zA-Z0-9._-]+$`，全局唯一）；
     - `requires`（可选前置任务 `id` 数组；引擎执行无环检测，确保所有 `requires` 前置任务完成合并后才解锁当前任务）；
     - `role`（指派的 `implement` 阶段角色名，如 `"backend"`、`"frontend"`，必须存在于 `workflow.implement.roles` 中）；
     - `reviewRoles`（可选，覆盖默认 `workflow.review.roles` 的审查角色子集，如 `["design", "correctness", "security"]`）；
     - `title` 与可选 `commitSubject`（`<= 72` 字符）；
     - `ownedPaths`（非空相对路径/Glob 列表；经 `requires` 拓扑分层后处于同一并行批次的任意两任务，`ownedPaths` 必须严格无交集，否则报 `PLAN_OVERLAP` 要求补齐 `requires` 或收窄路径）；
     - `specIds`（可选 `Scenario.id` 列表，静态校验必须存在于当前工程编译后的 Specs 中）与 `specTags`；
     - `designNotes`（分片设计要点）与 `acceptanceCriteria`（非空验收条件列表）；
     - `allowProtected`（布尔值，默认 `false`；仅当用户在 CLI 显式传入 `--allow-protected-plan` 授权编写新契约波次时才允许为 `true`）；
     - `maxRounds`（可选，覆盖 `defaults.maxRounds`）。
2. **`flow-agent-io.schema.json`**：
   - `CoderOutput`：`{ summary: string, assumptions: string[], selfVerified: boolean }`。
   - `ReviewVerdict`：`{ approved: boolean, findings: [{ severity: "P0"|"P1"|"P2"|"P3", title: string, file: string, line?: integer, detail: string }], verificationNote: string }`。仅当 `approved == true` 且不存在任何 `P0` / `P1` / `P2` 级别问题时判定审查通过。
3. **`workflow-status.schema.json`**（`WorkflowStatus` / `FlowReport`，供 `spectl workflow status` 实时读取及 `run` 结束时输出）：
   - 记录 `runId`、`workflowType`、`goal`、`state`（`RUNNING | PASSED | FAST_FAIL | ERROR | CANCELLED`）、`startedAt` / `elapsedMs`、`baseGitSha`、`baselineManifestDigest`、各阶段与各角色的实时状态与轮次轨迹（`PENDING | RUNNING | PASSED | REJECTED | FAST_FAIL`、每次 `verify` 的结果摘要、已修复的阻塞项、`P3` 建议、集成 Commit SHA）、最终全量总验结果、`diagnostics` 与 `exitCode`。

#### 3.3 CLI 子命令与退出码（Exit Codes）

在 `spectl-cli`（[cli.rs](file:///Users/hulk/code/rust/spectl/crates/spectl-cli/src/cli.rs)）新增顶层 `spectl workflow` 子命令组（共享可选参数 `--workflows <PATH>`，默认 `./workflows.yaml`），仅包含 4 个极简子命令：

```bash
spectl workflow init                                      # 自动探测项目技术栈，生成默认 workflows.yaml (含 feature / fixes)
spectl workflow list                                      # 离线校验并列出可用工作流 (如 feature / fixes) 及其阶段与角色拓扑
spectl workflow run --type "feature" --goal "..."         # 运行指定类型工作流直至验证会审通过并落盘
spectl workflow status                                    # 查看当前运行中或最近一次工作流的阶段、角色与轮次实时状态
```

| 命令 | 参数选项 | 功能说明 |
| --- | --- | --- |
| `spectl workflow init` | `[--force]` | 自动识别仓库语言栈（`Cargo.toml`、`go.mod`、`package.json`、`pyproject.toml`、`Makefile` 及可选 `spectl.config.yaml`），在当前目录生成包含 `feature` 与 `fixes` 默认工作流的 `workflows.yaml`（已存在时拒绝覆盖，除非传 `--force`）。 |
| `spectl workflow list` | `[--format console\|json]` | 纯离线校验 `workflows.yaml` 的 Schema、`roles` 引用合法性及阶段 `requires` 无环拓扑，按序输出已声明的工作流列表（如 `feature` [default]、`fixes`）及其阶段链路。 |
| `spectl workflow run` | `[--type <NAME>] --goal <TEXT> [--commit] [--format console\|json] [--output <PATH>]` | 运行 `--type` 指定的工作流（省略时取 `defaultWorkflow`）：在内部完成 `BaselineManifest` 冻结、阶段 DAG 推进、外部 `git worktree` 与动态端口隔离、有界打回循环、全量合并总验与主工作区落盘，全程实时刷新外部 `status.json`。 |
| `spectl workflow status` | `[--id <RUN_ID>] [--format console\|json]` | 只读查询当前仓库正在运行（或最近一次结束）的工作流状态面板：展示当前所处阶段、各并行角色的进度与当前轮次（如 `implement.backend: round 2/3`）、验证/审查结论及耗时；无运行记录时返回提示并退出 `4`。 |

退出码与 `spectl_core::error::ExitCode` 严格对齐：

- `0`：`init` 生成成功；`list` 校验合法；`status` 查询成功；`run` 全部阶段通过验证与审查并成功落盘。
- `1`：`run` 中任一任务触发 `FAST_FAIL`（在 `maxRounds` 内未通过 `verify` 或仍存在 `P0`–`P2` `REVIEW_REJECTED`），或合并后全量总验失败。
- `2`：`workflows.yaml` 或 `FlowPlan` 预检/护栏违规（`SCHEMA_ERROR`、未知 `--type` 或 `UNKNOWN_ROLE`、`PLAN_OVERLAP`、`BaselineManifest` / `protectedPaths` 被篡改触发 `GUARDRAIL_VIOLATION`、越出 `ownedPaths` 触发 `SCOPE_VIOLATION`、脏工作区下强开 `--commit`）。
- `3`：基础设施或运行时执行错误（`WORKTREE_ERROR`、`AGENT_EXECUTION_FAILED`、`AGENT_OUTPUT_INVALID`、`SERVICE_START_FAILED`、`PROFILE_HOOK_FAILED` 或落盘补丁冲突）。
- `4`：`spectl workflow list` 未定义任何工作流，或 `spectl workflow status` 未找到对应运行记录。
- `130`：收到 `Ctrl-C` 中断信号；立即将 `status.json` 标记为 `CANCELLED` 并对所有运行中的 Agent 子进程组与托管服务进程组执行 `killpg` 回收与临时 Worktree 清理。

#### 3.4 诊断码、凭证隔离与离线保证

- 在 [error.rs](file:///Users/hulk/code/rust/spectl/crates/spectl-core/src/error.rs) 体系对应的工作流诊断层新增稳定诊断码：`UNKNOWN_WORKFLOW`、`UNKNOWN_ROLE`、`STAGE_CYCLE`、`PLAN_OVERLAP`、`GUARDRAIL_VIOLATION`、`SCOPE_VIOLATION`、`AGENT_EXECUTION_FAILED`、`AGENT_OUTPUT_INVALID`、`REVIEW_REJECTED`、`WORKTREE_ERROR`。
- **被测服务凭证与编码 Agent 硬隔离**：`research`、`design`、`implement`、`review` 各角色子进程仅继承基础工具链环境白名单（`PATH`、`HOME`、`USER`、`LANG`、`TERM`、`TMPDIR`、编译缓存与本地 Agent CLI 自身所需认证环境），**绝不注入** `profiles.<profile>.auth` 中的被测业务 API Token，防止代码库测试夹具中的恶意提示词诱导 Agent 外泄业务凭证；所有诊断输出统一经过 `mask_secrets_and_controls` 脱敏。
- **离线命令零副作用**：`spectl validate`、`spectl lint`、`spectl workflow list` 与 `spectl workflow status` 保持 100% 纯离线，不发起网络请求、不拉起任何服务或 Agent 进程、不创建 Worktree。

### 4. 兼容性与回滚策略（Compatibility and Rollback）

| 影响面 | 影响评估与缓解措施 |
| --- | --- |
| 现有 `spectl.config.yaml` 与 `spectl-core` 调用方 | `spectl.config.yaml` 的 Schema **零改动**；工作流独立存放在 `workflows.yaml`，编排代码隔离在 `crates/spectl-workflow` 与 `crates/spectl-cli`；无 HTTP 接口的纯库/CLI 项目甚至无需 `spectl.config.yaml` 即可独立运行 `spectl workflow`。 |
| 现有 `Scenario` 的 `specDigest`、`known-failures.yaml` 与 `Report` | 完全不变；`spectl workflow` 直接消费 `spectl-core` 的 `Report` 结构，与现有的 `spectl next` 及 CI JUnit 流水线 100% 兼容。 |
| 回滚方式 | 删除 `workflows.yaml` 并回退 `spectl` 二进制即可，对既有 `spectl.config.yaml` 与测试套件零影响。 |

### 5. 测试计划（Test Plan）

| 风险点 | 测试层级 | 可验证断言 |
| --- | --- | --- |
| 同批次并发任务路径重叠引发合并冲突 | 单测 + 集成 | 内部计划校验器对同一并行批次同时声明 `"crates/foo"` 与 `"crates/foo/src/lib.rs"`（或 `"src/**/*.rs"` 与 `"src/api/mod.rs"`）返回 Exit `2`（`PLAN_OVERLAP`）；对 `"src/*.rs"` vs `"src/*.md"` 或通过 `requires` 声明先后的任务放行。 |
| Implementer 偷改 Spec 断言或往 `known-failures.yaml` 塞豁免作弊 | 集成测试 | 在分片 Worktree 内修改一行 `specs/orders.yaml` 断言或新增一条 `known-failures.yaml` 记录后，`verify` 阶段在发起任何网络请求前直接判定 `GUARDRAIL_VIOLATION`（Exit `2`，提示 `specDigest` 不一致）。 |
| Implementer 越界修改 `ownedPaths` 之外的文件 | 集成测试 | 修改或新建白名单外文件时 `verify` 阶段报 `SCOPE_VIOLATION`；而 `verify.checks` 运行期自身产生的临时缓存文件会被自动清理，不触发误报。 |
| 多分片并发验收争抢本地端口 | 集成测试 | 3 个分片并行通过 `services.order-api.script` 与 `shardEnv.ORDER_HTTP_URL: "http://127.0.0.1:${PORT_0}"` 启动 `order-api-mock` 时，三个独立进程组绑定不同空闲端口并发通过验收，退出后零残留子进程。 |
| 只读 Reviewer 违规改动工作树文件 | 集成测试 | 构造一个向文件追加注释的 Mock `custom` Reviewer，触发前后树哈希不一致，`spectl-workflow` 立即返回 Exit `2`（`GUARDRAIL_VIOLATION`）。 |
| Reviewer 首轮报 `P1` 打回、次轮修复过审闭环 + `status` 实时可查 | 集成测试 | 使用确定性 Mock Agent：第 1 轮 Reviewer 返回 `P1`（`approved: false`），运行中途执行 `spectl workflow status --format json` 可观测到 `round: 2`；第 2 轮修复过审后干净回写主工作区且主分支 `HEAD` 不变。 |
| 死循环修不好无限消耗 Token | 集成测试 | 构造持续失败的 Mock Implementer，在 `maxRounds: 2` 后准时停机返回 Exit `1`，`spectl workflow status` 显示 `FAST_FAIL`，主工作区保持零改动且托管服务进程组全部回收。 |
| 被测服务 `auth` 密钥泄漏给编码 Agent | 集成测试 | 在 `profiles.local.auth` 配置 `TENANT_A_AUTH="Bearer secret"`，用打印环境变量的 Mock Implementer 验证其子进程环境中不存在 `TENANT_A_AUTH`，而随后的 `spectl-core` 场景请求能正常携带该 Header。 |

### 6. 实施里程碑（Implementation Milestones）

1. **Milestone 1 — `workflows.yaml` 编译校验与 `init` / `list`**：
   新建 `crates/spectl-workflow`，实现 `workflows.schema.json` 校验、`roles` 引用与阶段 `requires` 无环 DAG 拓扑排序、技术栈自动探测脚手架 `spectl workflow init`（生成 `feature` / `fixes`）以及离线 `spectl workflow list`。
2. **Milestone 2 — 沙盒守卫与确定性 `verify` 内核**：
   在 `spectl-workflow` 内部实现 `FlowPlan` 路径正交检查、`BaselineManifest`（`specDigest` + 受保护文件哈希冻结）、仓库外 `git worktree` 管理、`shardEnv` 空闲端口池、白盒 `checks` + `spectl-core` 黑盒联动验证与无损工作区落盘。
3. **Milestone 3 — 多角色 Agent 进程调度、`spectl workflow run` 与 `status`**：
   基于 `env_clear()` 进程组接入 `claude` / `codex` / `custom` 角色执行器、阶段 `mode: parallel | sequential` 并发控制、Reviewer 树哈希只读校验、精准打回与 `maxRounds` 熔断，以及实时 `status.json` 落盘与 `spectl workflow status` 面板。

## 局限与权衡（Drawbacks）

- **多 Worktree 在编译型语言下的磁盘与编译开销**：Rust、Go、C++ 等项目在多个独立 `git worktree` 下默认会各自触发增量编译目录；若通过环境变量共享 `CARGO_TARGET_DIR`，虽能节省磁盘和重复编译，但并发 `cargo` 之间会产生文件锁等待（推荐使用 `sccache` 或共享 `GOCACHE` 缓解）。
- **外部 Agent CLI 参数演进漂移**：将推理委托给 `claude`、`codex` 等外部 CLI 后，第三方工具升级可能调整命令行参数；通过允许任意阶段角色配置 `command` 随时覆盖内置 Backend 模板来兜底。

## 备选方案（Alternatives）

- **直接在 `spectl` 内置 OpenAI / Anthropic / Gemini HTTP 客户端与 Tool-Calling 循环** —— 已否决：在 `spectl` 内重造文件编辑、Shell 沙盒与上下文压缩会与专业 Coding Agent 重复建设，引入云端 API Key 管理负担，且无法复用开发者已有的 Agent 订阅与本地 MCP 工具链。
- **不使用 `git worktree`，仅靠 `ownedPaths` 文件锁在主工作区原地并发改代码** —— 已否决：因为编译器与测试命令（`cargo test`、`go test`、`spectl run`）观测的是整个工作树，任一并发分片写出半截语法错误都会导致其他健康分片的 `verify` 同步挂掉，无法隔离失败爆炸半径。
- **让同一个 Coder 会话在提交前自我 Review** —— 已否决：同上下文自审极易顺着既有的实现假设自我合理化；必须采用全新进程（甚至异构模型）在只读约束下仅凭 Diff 与契约做对抗性审查。

## 未决问题（Unresolved Questions）

无

## 参考资料（References）

1. [Shopify Engineering — Rewriting the Storefront Renderer with Specification Queues and Ratchets](https://shopify.engineering/)
2. [Playwright Test Configuration — `webServer` Lifecycle](https://playwright.dev/docs/test-webserver)
