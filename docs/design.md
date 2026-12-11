# spectl — Phase 1 Technical Design (v1.1)

> Implementation handoff for a Rust Coding Agent

| Item | Decision |
|---|---|
| Status | Proposed / ready for implementation |
| Scope | HTTP/JSON, GraphQL over HTTP |
| Implementation language | Rust, stable toolchain, edition 2024 |
| Product shape | Local-first CLI + reusable Rust library |
| Project & CLI name | `spectl` (`spectl-core` + `spectl-cli`) |
| Specification version | `spec/v1alpha1` |
| Design revision | 1.1 — 2026-12-10 (Refined: `SpecValue`, `expected` visibility, optional `reset` hook) |

## 0. Instructions for the implementing Agent

本文件是 Phase 1 的实现契约，而不是简单的架构建议。实现 Agent 应首先阅读全文，按 §15 的里程碑提交代码，每个里程碑必须能够独立编译并通过测试。

- MUST / MUST NOT 表示强制要求，SHOULD 表示默认设计。若需要偏离 MUST，先在 PR 中说明原因，不得静默改变语义。
- 不要为了实现通用 DSL 而增加脚本、循环、条件分支、任意表达式、数据库或容器编排。
- 优先实现一个小而完整的 vertical slice：加载一个 Spec → 执行 HTTP 请求 → 判断结果 → 输出 JSON Report → 返回正确的 Exit Code。
- 所有验收测试使用本地、可控的 HTTP 服务；不依赖外网、LLM 或真实业务凭证。
- 协议字段和语义以本文为准；Rust 接口示例是设计草图，可以调整实现细节，但不能改变外部契约。
- 禁止通过修改已批准的断言、吞掉错误、跳过测试或扩大 known failure 来使验收通过。
- 交付时运行 `cargo fmt --all -- --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo test --workspace --locked`，并报告真实结果。

## 1. 背景与目标

### 1.1 要解决的问题

代码集成测试已经能完成复杂的系统验证。本项目不试图替代它们，而是将适合标准化的外部行为转化为可独立维护的 Specification，并为人类和 Agent 提供统一、确定性的验证反馈。

核心资产不是 YAML 文件本身，而是具有稳定 ID、来源、业务规则、明确输入与验收断言的行为定义。它能够跨语言、跨实现复用，并在代码变更后持续验证。

借鉴 Shopify 的两个公开实践：Storefront Renderer 重写中的失败规范工作队列和严格的回归棘轮，以及 `liquid-spec` 中的独立行为样例、适配器边界、难度排序和参考实现对比。[1][2] 本项目是独立设计，并非 Shopify 内部引擎的移植或官方规范。

### 1.2 Goals

| ID | Goal |
|---|---|
| G1 | 用同一套 Spec 验证不同语言实现的 HTTP / GraphQL API。 |
| G2 | 不需要理解特定业务框架即可编写、搜索和执行常见外部行为规范。 |
| G3 | 通过确定性的断言和结构化失败证据，为 Coding Agent 提供可靠反馈。 |
| G4 | 支持已知失败列表及 strict XFAIL / XPASS，形成单向回归门禁。 |
| G5 | 在隔离的参考实现与候选实现上进行显式行为对比。 |
| G6 | 在本地和 CI 使用一致的协议、执行语义和退出状态。 |

### 1.3 Non-goals

Phase 1 仅支持两个内置 Action：`http` 和 `graphql`。以下能力明确不做：数据库 Fixture / SQL、Kafka、gRPC、Redis、浏览器 UI、Shell / native test 执行、动态插件、JSON-RPC 子进程协议、容器编排、中心化 Registry、MCP Server、LLM 调用、自动生成规范、生产流量回放、模糊测试、Property-based Testing、并发场景、GraphQL subscription / SSE / WebSocket / multipart incremental delivery、OpenAPI 或 GraphQL SDL 自动导入、完整协议合规性测试。

复杂的事务、故障注入和并发测试继续由已有集成测试负责。测试环境的启动、数据库初始化和隔离是被测项目或 CI 的责任。

### 1.4 Terminology

| Term | Definition |
|---|---|
| Specification / Spec | 一个具有稳定 ID 的外部行为契约；Phase 1 的最小单位是 Scenario。 |
| Scenario | 一组顺序执行的 setup、steps、cleanup 操作。 |
| Step | 一次 HTTP 或 GraphQL 请求及其断言和变量捕获。 |
| Target | 被测 API 的逻辑名称，例如 `order-api`。 |
| Profile | 一组目标环境的绑定及认证信息来源。 |
| Observation | 对一次实际响应的规范化表示。 |
| Oracle | 明确的断言，或经明确选择的参考实现输出。 |
| Spec Digest | 对规范语义内容的稳定 SHA-256 摘要，用于审计和 known failure 绑定。 |
| Evidence | 某次验证的状态、断言结果、差异和执行元数据。 |

## 2. Architecture

```mermaid
flowchart TD
    H[Human / Coding Agent / CI] --> CLI[spectl]
    S[Versioned specs + config] --> C[Loader / Compiler]
    CLI --> C
    C --> P[Typed Execution Plan]
    P --> R[Scenario Runner]
    R --> A[HTTP Adapter]
    R --> B[GraphQL Adapter]
    B --> T[Shared HTTP Transport]
    A --> T
    T --> API[Target APIs]
    API --> T
    T --> O[Normalized Observation]
    O --> V[Assertion Engine]
    V --> R
    R --> E[Verification Evidence]
    E --> K[Known Failure Gate / Comparator]
    K --> REP[Console / JSON / JUnit + Exit Code]
```

### 2.1 Module boundaries

| Module | Responsibility | Must not do |
|---|---|---|
| Loader | 安全读取 YAML/JSON、保留错误位置、发现文件 | 发起网络请求 |
| Compiler | 结构校验、语义校验、引用解析、生成 Plan、摘要 | 解析运行时凭证、执行请求 |
| Runner | 生命周期、变量、超时、Step 顺序、状态聚合 | 理解业务字段或 GraphQL 业务语义 |
| HTTP Transport | URL 构造、HTTP 请求、响应限制、TLS、取消 | 业务断言、自动重试 |
| HTTP Adapter | 将 HTTP Action 映射至请求和 Observation | 决定业务成功与否 |
| GraphQL Adapter | GraphQL POST 编码、响应封装与 errors policy | 本地执行 GraphQL / 依赖 schema server |
| Assertion Engine | JSON Pointer、比较、断言结果 | 网络、时钟、随机数或 LLM |
| Known Failure Gate | 将原始 FAIL/PASS 与批准豁免匹配 | 修改规范或自动扩大豁免 |
| Comparator | 对参考与候选的显式投影进行精确比较 | 猜测应忽略的字段 |
| Reporter | 结构化输出、脱敏、退出码 | 改变原始判定 |

### 2.2 Adapter design decision

`liquid-spec` 使用 JSON-RPC 连接不同语言的模板引擎。本项目直接验证网络 API，HTTP 本身已提供跨语言协议边界，因此 Phase 1 不需要再引入 RPC bridge。HTTP 与 GraphQL 使用同一套连接、超时、安全及响应处理机制，只保留内部 typed Action / Adapter 边界。

后续增加外部 Adapter 时，可以在这个边界之上引入版本化 RPC；当前不冻结或实现该协议。也不需要预先设计一个通用 Plugin Framework。

### 2.3 Repository layout

```text
spectl/
├── Cargo.toml                  # workspace
├── Cargo.lock
├── rust-toolchain.toml
├── crates/
│   ├── spectl-core/
│   │   ├── Cargo.toml
│   │   ├── schemas/v1alpha1/   # self-contained schemas for cargo package
│   │   ├── src/
│   │   │   ├── lib.rs
│   │   │   ├── error.rs
│   │   │   ├── model.rs
│   │   │   ├── parser/         # mod.rs, json.rs, yaml.rs
│   │   │   ├── value/          # mod.rs, number.rs
│   │   │   ├── schema.rs
│   │   │   ├── loader.rs
│   │   │   ├── pointer.rs
│   │   │   ├── compiler/       # mod.rs, config.rs, scenario.rs, digest.rs
│   │   │   ├── profile.rs
│   │   │   ├── assertion.rs
│   │   │   ├── runner.rs
│   │   │   ├── transport.rs
│   │   │   ├── adapter/        # mod.rs, http.rs, graphql.rs
│   │   │   ├── known_failures.rs
│   │   │   ├── compare.rs
│   │   │   └── evidence.rs
│   │   └── tests/
│   ├── spectl-cli/
│   │   ├── Cargo.toml          # [[bin]] name = "spectl"
│   │   ├── src/
│   │   │   ├── main.rs
│   │   │   ├── cli.rs
│   │   │   ├── commands/       # mod.rs, init.rs, inspect.rs, run.rs, compare.rs, next.rs
│   │   │   └── reporter/       # mod.rs, console.rs, junit.rs, writer.rs
│   │   └── tests/
│   └── order-api-mock/         # publish = false shared fixture server
├── schemas/
│   └── v1alpha1/
│       ├── scenario.schema.json
│       ├── project.schema.json
│       ├── known-failures.schema.json
│       └── report.schema.json
├── examples/
│   └── order-api/
│       ├── spectl.config.yaml
│       ├── known-failures.yaml
│       ├── specs/              # system/, catalog/, orders/{http,create,cancel,security,graphql}/
│       └── README.md
├── docs/
│   ├── design.md
│   ├── specification.md
│   ├── cli.md
│   └── security.md
├── AGENTS.md
├── README.md
└── .github/workflows/ci.yml
```

避免过早拆分大量 crates。`spectl-core` 不依赖 CLI、终端输出或 CI provider；`spectl-cli` 只负责参数、配置路径、调用 core 与呈现结果。测试 mock server 通过 dev-dependency / test helper 构建。

## 3. Technology choices

| Concern | Suggested Rust technology |
|---|---|
| Async runtime | `tokio` |
| HTTP client | `reqwest`, TLS via rustls |
| Serialization & AST | `serde`, `serde_json`（报告/Schema 桥接）, 以及引擎自有 `SpecValue` AST（消除 `f64` 精度丢失与重复 Key 吞没） |
| YAML / JSON Strict Loader | 自有 RFC 8259 严格 JSON 解析器 + `saphyr-parser` 事件流 YAML 解析器，构建 `SpecValue` 并强制深度 <= 64、拒绝重复 Key / 锚点 / Tag / 多文档 |
| CLI | `clap` derive |
| JSON Schema | `jsonschema`，支持 Draft 2020-12；离线验证 |
| URL / HTTP types | `url`, `http` 或 reqwest 等价类型 |
| Errors | `thiserror` for core；CLI 可使用 `anyhow` 组织错误链 |
| Hash | `sha2` |
| Decimal comparison | `bigdecimal` 或等价的精确数值比较；避免 `f64` |
| Logging | `tracing`，默认不记录请求/响应数据 |
| Local mock server | `axum` + `tokio` in integration tests |

依赖版本由实现 Agent 按兼容的 stable Rust 版本选择并提交 Cargo.lock。不要依赖 nightly。上述 crates 是建议，不代表已集成或通过编译。对于安全相关行为，必须显式配置并测试，不依赖库的默认值；例如 reqwest 默认可能跟随 redirect 或使用系统 proxy。[6]

## 4. Project configuration

### 4.1 Example

`spectl.config.yaml`：

```yaml
apiVersion: spec/v1alpha1
kind: Project
name: order-service
specDir: specs
knownFailuresFile: known-failures.yaml

defaults:
  stepTimeoutMs: 10000
  scenarioTimeoutMs: 60000
  cleanupTimeoutMs: 15000
  maxRequestBytes: 1048576
  maxResponseBytes: 2097152

profiles:
  local:
    targets:
      order-api:
        kind: http
        origin: {env: ORDER_HTTP_ORIGIN}
        actors:
          tenant_a:
            headers:
              authorization: {env: TENANT_A_AUTH}
          tenant_b:
            headers:
              authorization: {env: TENANT_B_AUTH}
      order-graphql:
        kind: graphql
        origin: {env: ORDER_GRAPHQL_ORIGIN}
        graphqlPath: [graphql]
        actors:
          tenant_a:
            headers:
              authorization: {env: TENANT_A_AUTH}
          tenant_b:
            headers:
              authorization: {env: TENANT_B_AUTH}
  reference:
    targets:
      order-api:
        kind: http
        origin: {env: REF_HTTP_ORIGIN}
        actors:
          tenant_a:
            headers:
              authorization: {env: REF_TENANT_A_AUTH}
      order-graphql:
        kind: graphql
        origin: {env: REF_GRAPHQL_ORIGIN}
        graphqlPath: [graphql]
        actors:
          tenant_a:
            headers:
              authorization: {env: REF_TENANT_A_AUTH}
  candidate:
    targets:
      order-api:
        kind: http
        origin: {env: CANDIDATE_HTTP_ORIGIN}
        actors:
          tenant_a:
            headers:
              authorization: {env: CANDIDATE_TENANT_A_AUTH}
      order-graphql:
        kind: graphql
        origin: {env: CANDIDATE_GRAPHQL_ORIGIN}
        graphqlPath: [graphql]
        actors:
          tenant_a:
            headers:
              authorization: {env: CANDIDATE_TENANT_A_AUTH}
```

说明：`TENANT_A_AUTH` 等环境变量包含完整的 header value，例如 `Bearer test-token`。不要把 token 写入配置文件。`reference` / `candidate` 示例只声明了对比场景所需的 actor；若要在这些 profile 上执行其他场景，则必须补齐所需 actor。GraphQL 与 HTTP 可以绑定同一服务的不同路径或独立服务。

### 4.2 Configuration rules

| Field | Semantics |
|---|---|
| `apiVersion`, `kind`, `name` | 必填，严格匹配版本和类型。 |
| `specDir` | 默认 `specs`，相对项目根目录；只遍历其中的 `.yaml`, `.yml`, `.json`。 |
| `knownFailuresFile` | 可选，相对项目根目录。未配置则无豁免；若配置却缺失文件，INVALID。 |
| `defaults` | 可选；上述示例值为内置默认值。所有数值为正整数；由实现设置合理的硬上限。 |
| `profiles` | 至少一个；每个 profile 至少一个 target。 |
| `target.kind` | `http` 或 `graphql`；与 Action 类型匹配。 |
| `target.origin` | 字符串 URL 或严格形如 `{env: VAR}` 的对象。仅 `http://` 和 `https://`；不允许用户信息、query、fragment 或非根路径。 |
| `graphqlPath` | 仅 GraphQL target；必填的非空静态路径段数组。 |
| `actors` | 可选映射，actor 名称与 target 绑定；每个 actor 包含 `headers`。 |
| `actor.headers` | 字符串或环境变量引用；认证及 Cookie 等敏感 header 必须来自环境变量。 |
| `profile.reset` | 可选对象 `{target, actor?, method?, path, expectedStatus?}`；配置后在每个 Scenario 的 `setup` 前调用以执行无损环境/沙箱重置，失败判 `ERROR`（`RESET_FAILED`）。 |
| `profile.redactValues` | 可选布尔值，默认 `true`；仅本地合成环境可设为 `false` 以显示脱敏后的 `actual` 值（等价于 `--show-values`，但 `--require-all-pass` 或 `--redact-values` 强制覆盖为 `true`）。 |
| `profile.traceHeaders` | 可选布尔值，默认 `false`；开启后自动向请求注入 `x-spectl-run-id` 与 `x-spectl-scenario-id` 便于服务端按场景隔离状态。 |

所有路径以配置文件所在目录为项目根。禁止绝对路径、`..` 越界、symlink 逃逸；Spec 不可指定 URL、任意文件路径或系统环境变量。`validate` 不解析 env 值、不联网；运行前只解析选中 profile 中被选中场景引用的 target / actor，缺失值或非法 URL 是配置错误，禁止静默回退。

`--profile` 对执行命令是必填项，没有隐式生产环境或默认 profile。配置和 profile 必须由调用者信任；不能仅依赖 URL 中是否包含 `prod` 来识别生产环境。

## 5. Specification Protocol v1alpha1

### 5.1 Scenario document

每个文件包含且仅包含一个 Scenario。所有字段名称大小写敏感，未声明字段拒绝。结构采用 JSON-compatible YAML 子集，JSON 是等价的输入格式。

```yaml
apiVersion: spec/v1alpha1
kind: Scenario
metadata:
  id: orders.cancel.pending
  title: Pending order can be cancelled
  owner: order-team
  source: ORDER-1024
  tags: [orders, cancellation]
  complexity: 20
rule: Cancelling a pending order changes its externally observable status to CANCELLED.
setup: []
steps:
  - id: get_order
    action:
      type: http
      target: order-api
      actor: tenant_a
      method: GET
      path: [orders, order-001]
    expect:
      - {id: status, path: /status, op: eq, value: 200}
      - {id: order_state, path: /body/status, op: eq, value: CANCELLED}
cleanup: []
```

上例只展示结构，并非完整取消流程；完整可执行示例见 §10。

| Field | Required | Meaning |
|---|---|---|
| `apiVersion` | yes | `spec/v1alpha1` |
| `kind` | yes | `Scenario` |
| `metadata.id` | yes | 项目全局唯一、稳定；`^[a-z][a-z0-9_-]*(\.[a-z0-9_-]+)*$`，最多 128 字符 |
| `metadata.title` | yes | 简短的人类可读标题 |
| `metadata.owner` | yes | 业务或服务责任人 |
| `metadata.source` | no | 需求、Bug、契约或其他来源的字符串引用 |
| `metadata.tags` | no | 唯一字符串数组，默认空 |
| `metadata.complexity` | no | 0–1000 的整数，默认 100；只用于排序，不决定正确性 |
| `rule` | yes | 非空的业务规则描述；不参与自动自然语言判定 |
| `setup` | no | Step 数组，默认空 |
| `steps` | yes | 至少一个 Step |
| `cleanup` | no | Cleanup Step 数组，默认空 |

Step 字段：

| Field | Required | Meaning |
|---|---|---|
| `id` | yes | `^[a-z][a-z0-9_]*$`；在整个 Scenario 的三个阶段全局唯一 |
| `action` | yes | `http` / `graphql` tagged union |
| `expect` | yes | 非空 Assertion 数组；每步至少有一个明确 `/status` 的 `eq` 或 `one_of` 断言 |
| `capture` | no | `variable_name: JSON Pointer`；默认空；cleanup 禁止定义 capture |
| `compare` | no | 非空 JSON Pointer 数组；仅 `steps` 可声明；仅在 compare 命令中执行 |
| `timeoutMs` | no | 正整数；有效超时为该值、项目默认值及阶段剩余预算的最小值 |
| `requires` | cleanup only | 清理步骤所需的已捕获变量；缺失则跳过该步骤并记录原因 |

断言 ID 与 Step ID 使用相同的语法，在 Step 内唯一。`setup` / `steps` / `cleanup` 内均使用同一 Action 和 Assertion 结构；没有独立 Fixture DSL。

### 5.2 Data references

采用结构化变量引用，而非通用字符串插值：

```yaml
path: [orders, {$ref: order_id}]
json:
  orderId: {$ref: order_id}
```

- `{$ref: variable_name}` 是一个保留对象形式，必须只有 `$ref` 字段且值为合法变量名（`^[a-z][a-z0-9_]*$`）。任何包含 `$ref` 的其他对象都拒绝。Phase 1 不支持以 `$ref` 为普通业务字段的请求 JSON；需要时使用后续版本的显式 literal escape。
- JSON body / GraphQL variables 递归解析引用，保留 JSON 类型。路径段和 query value 的引用结果必须是字符串，不能隐式转换数字或对象。
- capture 在 Step 的协议校验和全部断言通过后执行；从 Observation 的 JSON Pointer 读取原值，包括 `null`。字段不存在导致执行错误。
- 变量仅在当前 Scenario 内有效；名称不可重定义；只能引用先前 setup / steps 已声明的 capture。不能引用同一步输出、后续步骤或另一个 Scenario 的变量。
- 不支持 `${...}` 字符串模板、表达式、函数、随机值和读取任意环境变量。Header 不接受变量引用；测试身份通过 actor 绑定。
- cleanup 的每个变量引用都必须出现在该 Step 的 `requires` 中，且引用已声明的 capture。`requires` 不允许声明不存在的变量。

### 5.3 File loading and validation

Loader 必须拒绝重复 JSON/YAML key、多个 YAML 文档、自定义 tag、anchor / alias、merge key、非字符串 mapping key、非有限数、非 JSON-compatible 类型。不能通过先反序列化到会吞掉重复 key 的 map 来做检查。

使用 JSON Schema Draft 2020-12 [3] 描述结构，并结合 Rust 类型与语义检查实现真实执行契约。Schema 对 fixed object 使用 `additionalProperties: false` 或等价约束；动态 JSON payload 和明确声明的映射例外。禁止远程 `$ref` 或远程 schema 下载，schema 随 Binary 发布。

实现需限制输入：单个 Spec 默认 1 MiB，项目配置 / ledger 各 1 MiB，JSON/YAML 最大嵌套深度 64，Scenario 最多 100 个 Step（含 setup/cleanup），每步最多 100 个断言，整个项目默认最多 10,000 个 Spec。超限返回 INVALID。实现可采用更严格、文档化的内部资源限制，不能发生 panic 或不受控分配。

JSON 数值规范：最多 128 个有效数字，指数绝对值不超过 308；输入与 Observation 使用同样限制。按精确数值比较，`1` 和 `1.0` 相等；不允许 NaN/Infinity、隐式字符串转数字或浮点精度丢失。YAML 数值转换必须保留此语义；若 parser 无法可靠做到，先支持严格 JSON 数字范围并拒绝不可无损转换的 YAML 输入，不得静默舍入。实现应在文档中声明 parser 选择及此限制。

### 5.4 Compilation

```text
bytes → strict parse → schema validation → typed model
      → ID & reference validation → target/actor resolution (logical)
      → compiled plan + digest
```

全局校验所有 Spec 的格式、唯一 ID、变量引用顺序、断言 operator 参数和 path 语法。执行命令还要对选择范围进行 profile 绑定检查。选择范围之外的其他 profile 可以不声明该 Scenario 的全部 target；不能因为 profile 不相关而误报缺失。`validate --profile NAME` 可对全量或所选范围额外验证逻辑绑定。

Compiler 无网络副作用，也不读取凭证值。输出 ExecutionPlan 保留阶段、Step 原始顺序、来源文件与可用的行列号。错误包含 `code`, `file`, `specId`, `stepId`（适用时）和字段路径。

`specDigest = sha256(canonical_json(typed_normalized_scenario))`。canonical JSON 是本项目定义的确定性序列化：对象 key 递归按 UTF-8 字节序排序、数组保留顺序、去掉无意义空白、统一缺省字段、按精确 JSON 数字文本序列化；数值文本不同允许产生不同摘要，即使数值比较相等。不是 RFC 8785 实现。不得包含环境值、文件绝对路径或运行时间。digest 格式为 `sha256:` 加 64 个小写十六进制字符；需要跨进程 golden test。

所有参与 CI 信任边界的配置、ledger 和引擎版本另行记录摘要。摘要仅用于追踪，不能替代独立审批或签名验证。

## 6. HTTP and GraphQL Action contracts

### 6.1 Common action behavior

共同字段：`type`, `target`, 可选 `actor`, 可选 `headers`。Target 决定 origin；actor 决定身份。Step 不允许覆盖 origin、代理或 TLS 设置。

Header 名称大小写不敏感，内部统一小写；拒绝大小写归一化后的重复 header 名称。Step header 值必须为合法静态字符串。Step 不得设置 `authorization`, `cookie`, `proxy-authorization`, `host`, `content-length`, `transfer-encoding`, `connection`, `upgrade` 或其他 hop-by-hop header。Actor header 不允许控制传输层保留字段，认证和 Cookie 只能从配置的 env 引用读取。Actor 和 Step 同名 header 冲突时 INVALID，而不是静默覆盖。

认证、Cookie、proxy credential 不应出现在 Spec、日志、命令行参数或 Report 中。Phase 1 不维护自动 cookie jar；需要认证时使用明确的 actor。

### 6.2 HTTP Action

```yaml
action:
  type: http
  target: order-api
  actor: tenant_a
  method: POST
  path: [orders]
  query:
    - {name: dry_run, value: 'false'}
  headers:
    x-test-case: order-cancel
  json:
    product_id: product-001
    quantity: 1
  response: json
```

| Field | Semantics |
|---|---|
| `method` | 必填，`GET`, `HEAD`, `POST`, `PUT`, `PATCH`, `DELETE`, `OPTIONS`；不支持 CONNECT / TRACE。 |
| `path` | 必填，数组，可空数组表示 `/`；每段为字符串或变量引用。 |
| `query` | 可选，顺序保留的 `{name, value}` 数组，支持重复 query 名称；value 为字符串或引用。 |
| `headers` | 可选静态 header map。 |
| `json` | 可选，任意 JSON 值（包含显式 `null`）；字段缺失表示没有 body。GET/HEAD 禁止携带。 |
| `response` | `json`（默认）、`text` 或 `empty`。 |

URL 必须由结构化 URL API 构建；path 段逐段编码，不能通过字符串拼接生成 URL。拒绝空段、`.`、`..`、含 `/`、`\\` 或控制字符的段（包含引用解析后的值）；字面 `%` 作为普通数据编码，不接受预编码路径片段。query 通过标准 URL encoding 添加。不得允许 path/query 改变 scheme、host 或 port。

HTTP JSON request 默认 `Content-Type: application/json`，若显式设置则必须为 `application/json` 或 `application/*+json`。默认 `Accept: application/json`（json mode），其他 mode 不强加 Accept。无 `json` 时不主动添加 Content-Type。

收到完整 HTTP 响应（包括 4xx/5xx）后，Adapter 返回 Observation，不能直接使用 `error_for_status()` 作为业务判断。

Response modes：

| Mode | Successful decoding condition | Observation body |
|---|---|---|
| `json` | 非空 UTF-8、严格 JSON，media type 是 `application/json` 或 `application/*+json`（允许参数） | JSON value，包括 null |
| `text` | 非空或空 UTF-8 body；不要求 JSON media type | string |
| `empty` | body 字节长度为 0 | null |

媒体类型或响应格式不满足声明时是协议/契约失败 `FAIL`，不属于可豁免的显式断言失败。HTTP 状态是否正确仍由 `/status` 断言决定。HEAD / 204 等无响应体的场景使用 `response: empty`。Phase 1 不支持 multipart 请求、二进制响应、文件上传或压缩响应；默认请求不协商压缩，关闭透明解压；非 identity Content-Encoding 按不支持的响应格式处理。

### 6.3 GraphQL Action

GraphQL 不只是换一种 HTTP request body。需要独立的 response envelope 检查和错误语义，同时复用 HTTP Transport。

```yaml
action:
  type: graphql
  target: order-graphql
  actor: tenant_a
  document: |
    query GetOrder($id: ID!) {
      order(id: $id) { id status }
    }
  operationName: GetOrder
  variables:
    id: {$ref: order_id}
  errors: none
```

| Field | Required | Semantics |
|---|---|---|
| `document` | yes | 非空 GraphQL 文档字符串，原样传输。 |
| `operationName` | no | 非空字符串；省略则不发送。 |
| `variables` | no | JSON object；递归解析变量引用；省略则不发送。 |
| `errors` | no | `none`（默认）、`present`、`allow`。 |

固定发送 `POST` 至 target 配置的 `graphqlPath`，请求体为：

```json
{
  "query": "query GetOrder($id: ID!) { order(id: $id) { id status } }",
  "operationName": "GetOrder",
  "variables": {"id": "order-001"}
}
```

固定 `Content-Type: application/json`，`Accept: application/graphql-response+json, application/json`。GraphQL Action 和 actor 不得覆盖这两个 header。Phase 1 支持普通 query/mutation 和可预期的请求/执行错误，不实现 SDL introspection、APQ、batching、GET transport 或 streaming。GraphQL 文档由被测服务器解析及校验，避免本地 parser 阻止负向语法测试；订阅/增量响应不在支持范围内。

#### GraphQL Response semantics

遵循 GraphQL response format 和 GraphQL over HTTP 的相关约定 [4][5]，但本工具不是完整的 GraphQL 协议一致性认证工具。

1. 接受 `application/graphql-response+json` 或 `application/json`（可带参数），严格解析单个 JSON object。
2. 至少有 `data` 或 `errors`；若存在 `data`，必须为 object 或 null。若存在 `errors`，必须是非空数组，每个元素为 object 且 `message` 为字符串；若存在 `extensions`，必须为 object。额外顶层字段 Phase 1 不用于协议判断；可以显式断言其存在或不存在。
3. `errors: none` 要求没有 `errors` 字段且 `data` 为 object；`errors: present` 要求非空 errors；`errors: allow` 接受成功、请求错误及带部分 data 的执行错误，但仍要求合法 envelope。
4. `present` 模式必须至少有一个 `/body/errors` 或其子路径上的显式断言，且不能只断言 `exists`；`allow` 模式必须至少有一个 `/body/data` 或 `/body/errors`（含子路径）的显式断言。其目的在于防止仅检查 HTTP 200 就认为业务验证成功。
5. 每个 GraphQL Step 必须显式断言 `/status`。不能硬编码全部 GraphQL 错误都返回 200，也不能假设非 2xx 一定是业务失败。HTTP status 和 GraphQL errors 分别验证。
6. 负向 GraphQL 用例若要验证 HTML 网关错误、非 GraphQL JSON、无 body 或故意不合规的 envelope，应使用 raw `http` Action，绑定同服务的 HTTP target，并显式构造请求 JSON。GraphQL adapter 本身对不符合其 envelope 或 errors policy 的响应返回 FAIL。

Examples:

| HTTP | GraphQL body | Policy | Result before explicit assertions |
|---|---|---|---|
| 200 | `{"data":{"order":{"id":"1"}}}` | none | valid |
| 200 | `{"data":{"order":null},"errors":[{"message":"Forbidden"}]}` | none | FAIL |
| 200 | same partial data/errors | present | valid |
| 400 | `{"errors":[{"message":"Invalid query"}]}` | present | valid |
| 200 | `{"data":null,"errors":[{"message":"Error"}]}` | allow | valid |
| 200 | `{"data":{},"errors":[]}` | any | FAIL |
| 200 | `{"foo":1}` | any | FAIL |
| 502 | HTML proxy body | any | FAIL (use raw HTTP to assert this behavior) |

### 6.4 Unified Observation

HTTP and GraphQL adapters share the following internal JSON shape:

```json
{
  "status": 200,
  "headers": {"content-type": ["application/json"]},
  "bodyKind": "json",
  "body": {"data": {"order": {"id": "123", "status": "PENDING"}}},
  "durationMs": 12
}
```

- `headers`: lowercase name → ordered array of values; values that cannot be represented as valid UTF-8 are represented as JSON null, not silently dropped. Header values are never automatically exported in reports.
- `bodyKind`: `json`, `text`, `empty` according to declared mode. Invalid responses are represented by protocol failure evidence instead of a successful Observation.
- `durationMs`: monotonic elapsed time from request start to full bounded response read, rounded down to integer milliseconds; diagnostic only. Capture, assertions and compare projections MUST NOT reference it. Phase 1 does not enforce latency SLAs.
- Missing JSON field and JSON null are distinct. Empty HTTP response with `bodyKind: empty` differs from JSON response `null` with `bodyKind: json`.
- Observation is an internal, ephemeral structure. Reporting follows §11 and never dumps it by default.

## 7. Assertion Engine

### 7.1 JSON Pointer

Use RFC 6901 JSON Pointer [7], not JSONPath or an expression interpreter.

`/status`, `/body/data/order/status`, `/body/errors/0/extensions/code`, `/headers/content-type/0`.

Validate pointer syntax, including `~0` and `~1`. Array indices use canonical nonnegative decimal representation; leading zero (except `0`), `-`, and overflow are invalid for array access. Traversing a missing member or wrong container type returns Missing, except a syntactically invalid array index produces evaluation error. Empty root pointer is intentionally disallowed for assertions/captures/compare to avoid accidentally including nondeterministic and sensitive Observation fields. First token must be `status`, `headers`, `bodyKind` or `body`; forbidden sensitive headers cannot be captured or compared (see §12). Missing is a separate enum variant, never coerced to null.

### 7.2 Assertion format

```yaml
expect:
  - {id: status, path: /status, op: eq, value: 200}
  - {id: result, path: /body/data/order/status, op: eq, value: CANCELLED}
  - {id: no_errors, path: /body/errors, op: not_exists}
```

`value` is literal JSON (including null), not a variable reference or expression. For `exists` / `not_exists` the `value` field MUST be absent. All other operators require value. A `/status` gate must use an integer HTTP status 100–599, or a non-empty integer array for `one_of` within the same range.

| Operator | Expected value | Semantics |
|---|---|---|
| `eq` | JSON value | Deep equality; object member order ignored, array order significant. |
| `neq` | JSON value | Logical negation of equality for an existing value; Missing still FAIL. |
| `one_of` | Non-empty JSON array | Actual equals at least one candidate. |
| `exists` | absent | Present value, including JSON null. |
| `not_exists` | absent | Missing value only. |
| `contains` | string or JSON value | Actual string contains expected string, or actual array contains an exactly equal element. |
| `length` | Nonnegative integer | Actual array length, object member count or Unicode scalar count of a string equals expected. |
| `gt`, `gte`, `lt`, `lte` | JSON number | Exact numeric comparison. |

No implicit coercion. Incompatible actual type returns FAIL for an otherwise valid assertion; invalid operator or malformed expected value is INVALID at compile time. For `neq`, values of different JSON types are unequal; users requiring a specific type should assert a concrete value or use additional assertions. Structural equality recursively follows the numeric rules in §5.3.

Assertion semantics examples:

| Actual | Operator | Expected | Result |
|---|---|---|---|
| missing | eq | null | FAIL |
| missing | neq | 5 | FAIL |
| null | exists | — | PASS |
| null | eq | null | PASS |
| null | not_exists | — | FAIL |
| 200 | eq | `"200"` | FAIL |
| 1.0 | eq | 1 | PASS |
| 9007199254740993 | eq | 9007199254740992 | FAIL |
| `[1,2]` | eq | `[2,1]` | FAIL |
| `{"a":1,"b":2}` | eq | `{"b":2,"a":1}` | PASS |

All assertions for the current valid Observation execute in declaration order, collecting all failures. Do not stop after the first assertion in a Step. Subsequent business Steps do not execute after a failed Step.

### 7.3 Rust conceptual interface

```rust
pub enum Resolved<'a> {
    Missing,
    Present(&'a SpecValue),
}

pub fn resolve<'a>(
    observation: &'a SpecValue,
    pointer: &JsonPointer,
) -> Result<Resolved<'a>, EvaluationError>;

pub fn evaluate(
    observation: &Observation,
    assertion: &CompiledAssertion,
) -> Result<AssertionOutcome, EvaluationError>;
```

Core function must be deterministic and free of network/time/random dependencies. Expected vs actual are kept only in bounded in-memory evidence until reporting policy is applied.

## 8. Runner semantics

### 8.1 Scenario lifecycle

```mermaid
flowchart TD
    P[Compile / validate selection] --> B[Resolve profile and prepare client]
    B --> S[Setup steps]
    S -->|success| X[Business steps]
    S -->|fail / error| C[Cleanup]
    X -->|success / fail / error / timeout| C
    C --> R[Aggregate raw result]
    R --> K[Known failure gate]
    K --> E[Emit evidence]
```

Pseudocode:

```text
for scenario in selected_specs_sorted_by_complexity_then_id:
    context = new empty variable store and independent HTTP client
    start scenario deadline
    execute setup steps sequentially; fail fast between steps
    if setup succeeds:
        execute business steps sequentially; fail fast between steps
    execute declared cleanup steps in order with independent cleanup deadline
    aggregate primary + cleanup outcomes
    evaluate known_failure policy (run mode only)
    record result
```

`execute_step` resolves all input refs, validates the resolved request, sends one request, validates response mode / GraphQL envelope, evaluates all assertions, captures variables only if all pass, and retains a bounded record of explicitly selected comparison values when in compare mode.

### 8.2 Isolation and environment ownership

Phase 1 deliberately does not start services or databases. The caller supplies a dedicated local/CI test deployment, seeded through project-owned tools or public APIs. The Runner resets all internal mutable state for each Scenario, but **does not guarantee that server-side state is isolated**.

- Run all scenarios sequentially; no `--jobs` in v1alpha1.
- Each Scenario has its own client and variables. No automatic cookies or cross-scenario state.
- Prefer setup through APIs and explicitly created resources; avoid relying on shared fixed IDs unless the environment is reset.
- Cleanup executes even after setup failure, business failure or timeout, within its own bounded deadline. Cleanup runs in declaration order; each eligible cleanup step is attempted even if a previous one fails, subject to deadline.
- `requires` guards cleanup when earlier capture did not happen. Skipped cleanup must be recorded, including missing variable names. If a primary PASS is followed by a required cleanup that cannot execute, classify ERROR; never silently pass.
- Cleanup assertion failure, transport error, timeout or unfinished eligible cleanup changes the aggregate scenario result to ERROR, retaining the primary result separately.
- Setup assertion or protocol failure is FAIL and is never eligible for XFAIL. Setup transport/capture errors are ERROR.
- If a server commits a side effect but its response is lost or capture fails, the Runner may be unable to delete that resource. The caller must use a disposable namespace/environment or reset mechanism; cleanup is best-effort, not a transaction rollback guarantee.

### 8.3 Timeout and cancellation

All network requests are bounded by `min(stepTimeoutMs, defaults.stepTimeoutMs, remaining_phase_budget)`. Scenario deadline includes setup and business steps but excludes cleanup, which has its own deadline. Response body streaming reads and request send share the same deadline. DNS/connect/TLS/headers/body/timeout/cancellation errors classify ERROR with stage-specific codes.

No automatic retry, polling, redirect, or mutation replay. A timeout may occur after the server committed a mutation, so automatic retries would be unsafe. Eventual consistency should initially be tested with existing code tests or a deterministic service-provided test API; bounded eventual assertions may be designed later.

Handle first Ctrl-C by cancelling current main execution, attempting cleanup with separate cancellation budget, marking remaining scenarios not run, then exiting nonzero. A forced process termination cannot guarantee cleanup. Report a partial suite when feasible; never return success for interrupted execution.

### 8.4 Status model

| Raw scenario status | Meaning |
|---|---|
| PASS | All setup, business and cleanup checks succeeded. |
| FAIL | Contract/response policy/explicit assertion mismatch, with cleanup completed. |
| ERROR | Unable to obtain trustworthy result: transport, missing capture, invalid resolved input, cancellation or cleanup failure. |
| INVALID | Static configuration/spec invalid; abort before any selected request is made. |

Gate status adds `XFAIL` (strict approved known failure), `XPASS` (known failure now unexpectedly passes). `NOT_RUN` is used only for skipped scenarios after abort/interruption and never counts as pass. Cleanup steps may have `SKIPPED` status; normal business steps not executed after failure have `NOT_RUN`.

Explicit mismatch vs infrastructure error must remain distinct. A request returning HTTP 500 with a valid body can be an expected behavior if assertions say so. A TCP timeout cannot be treated as an expected HTTP 500.

### 8.5 Rust interfaces (illustrative)

```rust
pub enum CompiledAction {
    Http(HttpPlan),
    Graphql(GraphqlPlan),
}

pub struct CompiledScenario {
    pub id: SpecId,
    pub digest: SpecDigest,
    pub complexity: u16,
    pub setup: Vec<CompiledStep>,
    pub steps: Vec<CompiledStep>,
    pub cleanup: Vec<CompiledStep>,
}

pub struct ScenarioContext {
    pub variables: BTreeMap<String, serde_json::Value>,
    // Client and profile bindings are scoped by runner;
    // secrets are wrapped and must not derive unrestricted Debug/Serialize.
}

impl Runner {
    pub async fn run(
        &self,
        plan: &CompiledScenario,
        profile: &ResolvedProfile,
        options: &RunOptions,
    ) -> ScenarioResult {
        // See lifecycle contract above.
        todo!()
    }
}
```

`HttpAdapter` and `GraphqlAdapter` compile typed actions to a shared `RequestPlan` and invoke `HttpTransport`. Use enum dispatch rather than public async dynamic plugin trait unless a concrete need arises. Do not introduce an execution graph, workflow scheduler or persistent state machine for Phase 1.

## 9. Known failure and reference comparison

### 9.1 Strict Known Failure (Regression Ratchet)

Known failures are intentionally kept outside Scenario files, scoped by profile and tied to the exact spec digest. This separates the definition of correctness from a temporary implementation gap. The design follows the strict expected-failure concept described by Shopify [1], with additional restrictions for trustworthy automation.

`known-failures.yaml`:

```yaml
apiVersion: spec/v1alpha1
kind: KnownFailures
entries:
  - specId: orders.cancel.pending
    profile: candidate
    specDigest: sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa
    failures:
      - {stepId: verify_order, assertionId: state}
    reason: Cancellation has not yet been implemented.
    issue: ORDER-1024
```

The digest above is illustrative and must be replaced with the actual compiled spec digest. A new project may start with `entries: []`.

Rules:

- `(specId, profile)` is unique. Entry refers to a real Spec and profile, exact digest, non-empty set of existing business-step assertion IDs and non-empty reason/issue. Unknown, stale or duplicate entries are INVALID when ledger is loaded, even if outside the execution selection.
- Entry can only designate assertions from a single business Step because Runner stops before the next Step on failure.
- A known failure matches only when raw result is FAIL, setup/cleanup succeeded, failure is an explicit business assertion mismatch, and the entire set of failed `(stepId, assertionId)` exactly equals the approved set. Different or extra failures remain FAIL. Transport errors, protocol failures, capture errors and cleanup failures cannot be waived.
- Raw PASS with an active entry becomes XPASS. This blocks CI until an approved change removes the entry. It is never auto-removed.
- `run --require-all-pass` treats XFAIL as nonzero in release gates; default development mode permits matching XFAIL, but reports it separately.

| Raw | Approved entry | Gate result |
|---|---|---|
| PASS | none | PASS |
| FAIL | none | FAIL |
| FAIL | exact assertion set | XFAIL |
| FAIL | different set / wrong failure category | FAIL |
| PASS | matching digest and entry | XPASS |
| ERROR | any | ERROR |

No `--accept-failures`, automatic expectation update or wildcard waiver command. The CLI `show` exposes the actual digest for intentional review. In CI, allowing removal of an approved ledger entry requires independent validation and review of that change (see §12).

### 9.2 Explicit differential comparison

Reference comparison is a narrowly scoped Phase 1 capability after the normal run path is complete. It is not production shadowing or automatic discovery.

```yaml
# Within a business Step (alongside action and expect):
compare:
  - /status
  - /body/data/order/status
```

`spectl compare --reference reference --candidate candidate --id orders.cancel.pending`

For each selected Scenario, run the reference and candidate independently, including setup, capture and cleanup in each profile. Each has its own variable store, origin bindings and credentials. The reference run must complete with raw PASS before candidate starts. The candidate must complete with raw PASS to pass comparison. The known-failure gate is not applied in compare mode; the goal is raw behavioral evidence.

Then compare only declared projections, using deep JSON equality (§7). Missing differs from null; both missing is a comparison failure (`projection_missing_both`) to avoid vacuous pass. `compare` must have at least one pointer in every selected Scenario; selecting a scenario without projection is INVALID. Ordinary `run` ignores compare projections.

| Case | Comparison status |
|---|---|
| Reference raw PASS, candidate raw PASS, projections equal | PASS |
| Reference raw FAIL | ERROR / REFERENCE_CONTRACT_FAILED; candidate not run |
| Reference raw ERROR | ERROR / REFERENCE_EXECUTION_ERROR; candidate not run |
| Candidate raw FAIL | FAIL / CANDIDATE_CONTRACT_FAILED |
| Candidate raw ERROR | ERROR / CANDIDATE_EXECUTION_ERROR |
| Both PASS, projection mismatch or missing | FAIL / BEHAVIOR_DIFFERENCE |

Projection values are copied before cleanup but comparison is decided only after both cleanup phases succeed. Only successful business Steps can contribute. Dynamic generated IDs, timestamps, request IDs, ordered/unordered ambiguity and nondeterministic output must be excluded by explicit projection selection. No automatic normalization, wildcard JSONPath, object-field deletion or sorting.

The profiles MUST differ and the resolved origins used by one side must not overlap with those used by the other side. This is a guardrail, not proof of isolation: different origins can still share a database. The caller must provide independent state and equivalent initialization. Mutating compare scenarios must never target live production or the same mutable environment. Reference behavior may contain bugs and must not automatically become an approved expected result.

### 9.3 Agent-friendly backlog

`spectl next --report results.json` selects from FAIL / XFAIL in a normal run report, ordered by complexity ascending and then stable ID. Default output first actionable scenario; `--limit N` optionally returns more. ERROR / INVALID / XPASS are separate diagnostic/review tasks and are not normal implementation backlog items. The report may be stale, so the Agent must rerun the selected Spec before implementing.

No central scheduler, lease or agent orchestration. The workflow is simply:

```text
run → next → show → implement → run → remove resolved waiver (review) → full CI run
```

## 10. End-to-end specification examples

这些示例定义一个虚构的 Order API，仅用于参考实现和测试，不代表实际业务系统的接口或业务规则。所有示例可以在 §4 的 `local` profile 上执行；第一个示例也可以在 `reference` / `candidate` 上执行。

### 10.1 Mixed HTTP + GraphQL lifecycle

`specs/orders/cancel/pending.yaml`：

```yaml
apiVersion: spec/v1alpha1
kind: Scenario
metadata:
  id: orders.cancel.pending
  title: Pending order can be cancelled
  owner: order-team
  source: ORDER-1024
  tags: [orders, cancellation]
  complexity: 20
rule: A pending order can be cancelled and the new state is observable through the API.

setup:
  - id: create_order
    action:
      type: http
      target: order-api
      actor: tenant_a
      method: POST
      path: [orders]
      json:
        productId: product-001
        quantity: 1
    expect:
      - {id: status, path: /status, op: eq, value: 201}
      - {id: initial_state, path: /body/status, op: eq, value: PENDING}
    capture:
      order_id: /body/id

steps:
  - id: cancel_order
    action:
      type: graphql
      target: order-graphql
      actor: tenant_a
      document: |
        mutation CancelOrder($id: ID!) {
          cancelOrder(id: $id) { id }
        }
      operationName: CancelOrder
      variables:
        id: {$ref: order_id}
      errors: none
    expect:
      - {id: status, path: /status, op: eq, value: 200}
      - {id: result_exists, path: /body/data/cancelOrder/id, op: exists}
    compare:
      - /status

  - id: verify_order
    action:
      type: graphql
      target: order-graphql
      actor: tenant_a
      document: |
        query GetOrder($id: ID!) {
          order(id: $id) { id status }
        }
      operationName: GetOrder
      variables:
        id: {$ref: order_id}
      errors: none
    expect:
      - {id: status, path: /status, op: eq, value: 200}
      - {id: state, path: /body/data/order/status, op: eq, value: CANCELLED}
    compare:
      - /status
      - /body/data/order/status

cleanup:
  - id: delete_order
    requires: [order_id]
    action:
      type: http
      target: order-api
      actor: tenant_a
      method: DELETE
      path: [orders, {$ref: order_id}]
      response: empty
    expect:
      - {id: status, path: /status, op: eq, value: 204}
```

这里分别使用 HTTP 创建资源、GraphQL mutation 修改状态、GraphQL query 验证外部可观测状态，再用 HTTP 清理。不直接依赖数据库表结构。对比运行忽略动态生成的 ID，只比较显式选择的稳定输出。该例还与 §9.1 的 known failure（`verify_order.state`）对应。

### 10.2 GraphQL tenant isolation / expected errors

`specs/orders/security/cross-tenant.yaml`：

```yaml
apiVersion: spec/v1alpha1
kind: Scenario
metadata:
  id: orders.security.cross_tenant
  title: A tenant cannot read another tenant's order
  owner: order-team
  source: SECURITY-100
  tags: [orders, security, tenant-isolation]
  complexity: 30
rule: An order owned by tenant A must not be readable by tenant B.
setup:
  - id: create_private_order
    action:
      type: http
      target: order-api
      actor: tenant_a
      method: POST
      path: [orders]
      json:
        productId: product-001
        quantity: 1
    expect:
      - {id: status, path: /status, op: eq, value: 201}
      - {id: id_exists, path: /body/id, op: exists}
    capture:
      private_order_id: /body/id
steps:
  - id: owner_can_read
    action:
      type: graphql
      target: order-graphql
      actor: tenant_a
      document: |
        query GetOrder($id: ID!) {
          order(id: $id) { id status }
        }
      operationName: GetOrder
      variables:
        id: {$ref: private_order_id}
      errors: none
    expect:
      - {id: status, path: /status, op: eq, value: 200}
      - {id: state, path: /body/data/order/status, op: eq, value: PENDING}
  - id: unauthorized_read
    action:
      type: graphql
      target: order-graphql
      actor: tenant_b
      document: |
        query GetOrder($id: ID!) {
          order(id: $id) { id status }
        }
      operationName: GetOrder
      variables:
        id: {$ref: private_order_id}
      errors: present
    expect:
      - {id: status, path: /status, op: eq, value: 200}
      - {id: no_data, path: /body/data/order, op: eq, value: null}
      - {id: error_code, path: /body/errors/0/extensions/code, op: eq, value: FORBIDDEN}
      - {id: error_count, path: /body/errors, op: length, value: 1}
cleanup:
  - id: delete_private_order
    requires: [private_order_id]
    action:
      type: http
      target: order-api
      actor: tenant_a
      method: DELETE
      path: [orders, {$ref: private_order_id}]
      response: empty
    expect:
      - {id: status, path: /status, op: eq, value: 204}
```

负向场景必须先确保资源确实存在且 owner 可访问，避免“不存在的订单”使租户隔离测试假通过。实际 SaaS 服务可能约定 404 / NOT_FOUND 来避免泄露资源存在性；应以批准的业务契约为准，不能将示例中的 FORBIDDEN 当作通用要求。

### 10.3 Plain HTTP negative case

`specs/orders/create/invalid-quantity.yaml`：

```yaml
apiVersion: spec/v1alpha1
kind: Scenario
metadata:
  id: orders.create.invalid_quantity
  title: Zero quantity is rejected
  owner: order-team
  tags: [orders, validation]
  complexity: 5
rule: Creating an order with zero quantity is rejected.
steps:
  - id: create_invalid_order
    action:
      type: http
      target: order-api
      actor: tenant_a
      method: POST
      path: [orders]
      json:
        productId: product-001
        quantity: 0
    expect:
      - {id: status, path: /status, op: eq, value: 422}
      - {id: code, path: /body/code, op: eq, value: INVALID_QUANTITY}
```

该示例只验证拒绝响应，不证明没有数据库写入。如果业务需要验证没有副作用，应增加可观测的 API 查询或保留既有集成测试。错误响应正确不等于系统状态正确。

## 11. CLI and verification evidence

### 11.1 Command contract

Global option: `--config <path>` (default `./spectl.config.yaml`). 所有输出可由 CI 解析；除 `run` / `compare` 外没有网络副作用。

| Command | Behavior |
|---|---|
| `spectl init` | 创建最小项目配置、示例 Spec、空 ledger 和 AGENTS.md；不得覆盖已有文件。 |
| `spectl validate [--profile NAME]` | 校验所有 Spec、配置、ledger；若提供 profile，检查全量逻辑 target / actor 绑定；不执行网络请求。 |
| `spectl list [--tag TAG] [--format console\|json]` | 返回 metadata、文件路径、digest；complexity、ID 排序。 |
| `spectl show <ID> [--format console\|json]` | 显示规范及编译摘要（含 digest、各阶段、target 引用），不解析凭证。 |
| `spectl run --profile NAME (--id ID\|--tag TAG\|--all)` | 执行匹配的 Scenario；支持 `--require-all-pass`。 |
| `spectl compare --reference NAME --candidate NAME (--id ID\|--tag TAG\|--all)` | 独立执行两个 profile 并比较显式投影。 |
| `spectl next --report PATH [--limit N] [--format console\|json]` | 从普通 run 的已有报告提取有序失败任务。 |
| `spectl version` | 输出 binary version 与支持的 spec/report protocol version；`--version` 同样可用。 |

`--id`、`--tag`、`--all` 互斥且必须提供一个，不允许未指定范围时默认执行整个项目。`--tag` 精确匹配，选择为空返回 exit 4。`run` / `compare` 支持 `--format console|json|junit`、`--output PATH`（省略则 stdout）、`--show-values`（显式不安全数据输出选项）。`--show-values` 必须在可信的本地合成测试环境使用，CI 不应启用。`next` 不要求项目配置，直接校验 report schema；空 backlog 正常返回空结果及 0。`init` 与 `version` 也不读取项目配置。

Examples:

```bash
spectl validate
spectl validate --profile local
spectl list --tag orders --format json
spectl show orders.cancel.pending
spectl run --profile local --id orders.cancel.pending
spectl run --profile local --all --format json --output results.json
spectl run --profile local --all --require-all-pass
spectl next --report results.json --limit 5 --format json
spectl compare --reference reference --candidate candidate --id orders.cancel.pending
```

所有输出到 stdout 的 JSON / JUnit 必须是单个完整文档，不夹杂进度日志。诊断日志写 stderr；不得泄露凭证或不可信响应文本。如果指定文件，采用同目录临时文件 + 原子 rename（失败则非零退出），禁止覆盖 Spec、配置、ledger 或其他项目输入文件；输出文件路径由可信调用者指定，不由 Spec 决定。

### 11.2 Console report example

```text
$ spectl run --profile local --all
PASS   orders.create.invalid_quantity
FAIL   orders.cancel.pending
       step: verify_order / assertion: state
       path: /body/data/order/status
       op:   eq
       expected: "CANCELLED"
       actual:   [redacted:string]
PASS   orders.security.cross_tenant

3 selected | 2 PASS | 1 FAIL | 0 ERROR | 0 XFAIL | 0 XPASS
exit: 1
```

上例不含运行耗时；实现可以显示耗时作为诊断信息。`--show-values` 在允许的本地环境可显示 `CANCELLED` / `PENDING` 等具体值，禁止将不可信字符串直接作为终端控制序列解释。

### 11.3 JSON evidence contract

Versioned format: `spec-report/v1alpha1`. 以下报告展示一次单场景运行的真实结构（数据为示意）。所有时间字段使用 UTC RFC 3339；duration 单位为整数毫秒。Report 不承诺整个文档字节可重现（run ID、时间和耗时会变化），但 Scenario 顺序、状态、断言语义应当稳定。

```json
{
  "apiVersion": "spec-report/v1alpha1",
  "kind": "RunReport",
  "mode": "run",
  "runId": "run-example-001",
  "engineVersion": "0.1.0",
  "profile": "local",
  "startedAt": "2026-12-10T06:00:00Z",
  "durationMs": 44,
  "interrupted": false,
  "requireAllPass": false,
  "summary": {
    "selected": 1,
    "pass": 0,
    "fail": 1,
    "error": 0,
    "invalid": 0,
    "xfail": 0,
    "xpass": 0,
    "notRun": 0
  },
  "scenarios": [
    {
      "specId": "orders.cancel.pending",
      "specDigest": "sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
      "complexity": 20,
      "rawStatus": "FAIL",
      "status": "FAIL",
      "primaryStatus": "FAIL",
      "cleanupStatus": "PASS",
      "durationMs": 44,
      "steps": [
        {"id": "create_order", "phase": "setup", "status": "PASS", "httpStatus": 201,
          "assertions": [{"id": "status", "status": "PASS"}, {"id": "initial_state", "status": "PASS"}]},
        {"id": "cancel_order", "phase": "steps", "status": "PASS", "httpStatus": 200,
          "assertions": [{"id": "status", "status": "PASS"}, {"id": "result_exists", "status": "PASS"}]},
        {"id": "verify_order", "phase": "steps", "status": "FAIL", "httpStatus": 200,
          "assertions": [
            {"id": "status", "status": "PASS"},
            {
              "id": "state",
              "status": "FAIL",
              "code": "ASSERTION_MISMATCH",
              "path": "/body/data/order/status",
              "operator": "eq",
              "expected": {"kind": "string", "value": "CANCELLED", "redacted": false},
              "actual": {"kind": "string", "redacted": true}
            }
          ]},
        {"id": "delete_order", "phase": "cleanup", "status": "PASS", "httpStatus": 204,
          "assertions": [{"id": "status", "status": "PASS"}]}
      ]
    }
  ],
  "diagnostics": [],
  "exitCode": 1
}
```

Required evidence fields and rules:

- Report: apiVersion, kind, mode, runId, engineVersion, startedAt, durationMs, interrupted, requireAllPass, summary, scenarios, diagnostics, exitCode. Normal run requires profile; compare requires referenceProfile and candidateProfile instead. `requireAllPass` is false in compare mode.
- Recommended optional fields: configDigest, knownFailuresDigest, implementationRef (trusted caller supplied), source revision. CI SHOULD record these when available; never hash secret values into public digests. The example omits them for brevity.
- Each Scenario: specId, specDigest, complexity, rawStatus, status, primaryStatus, cleanupStatus, durationMs, steps. For compare, use `reference` / `candidate` nested raw scenario results or explicit `NOT_RUN`, and `differences` array (stepId, path, reference/candidate evidence, code); comparison outcome is top-level scenario status. Do not invent execution evidence for a side not run.
- Each Step: id, phase, status, assertions; httpStatus only if response status was received. Optional durationMs, diagnostic code, missing variable names, or cleanup skip reason. On protocol/transport error, assertions are empty and diagnostic explains why. Unexecuted steps are recorded as NOT_RUN with empty assertions.
- Failed assertions: id, status, code, path, operator, expected/actual typed evidence where applicable. Missing is `{ "kind": "missing" }`; JSON null is `{ "kind": "null" }`. `kind` otherwise `boolean`, `number`, `string`, `array`, `object`. When permitted, unredacted evidence can include `value` and `redacted: false`; redacted evidence omits `value`. An operator without expected value omits `expected` entirely.
- XFAIL/XPASS entries include the relevant approved ledger identity and reason reference (sanitize user-provided text); do not erase raw status. Suite counters are derived from gate status, not raw status.
- Preflight INVALID has no executed scenarios, non-empty diagnostics, and exit 2; selection-empty has no scenarios, `NO_MATCH`, and exit 4. Do not fabricate a scenario-level INVALID count for a project-wide error. `selected` means successfully resolved selection size; use 0 if no selection can be resolved.
- Report MUST be bounded (e.g. max 64 MiB file, per-value shown limit 4 KiB). Omit/truncate diagnostic values with explicit truncation flag before reaching limits; if complete required evidence cannot fit, fail reporting with exit 3 rather than silently omit scenarios or return success. Validate `report.schema.json` in tests. The schema is a deliverable; the implementing Agent must encode the contracts described here, not infer them only from this example.

### 11.4 Diagnostics and exit codes

Stable machine-readable diagnostic codes are required. Initial set:

| Category | Codes (minimum set) |
|---|---|
| Invalid | `PARSE_ERROR`, `SCHEMA_ERROR`, `DUPLICATE_ID`, `INVALID_POINTER`, `INVALID_REFERENCE`, `UNKNOWN_TARGET`, `UNKNOWN_ACTOR`, `INVALID_PROFILE`, `MISSING_ENV`, `INVALID_LEDGER`, `STALE_LEDGER` |
| Contract failure | `ASSERTION_MISMATCH`, `RESPONSE_MODE_MISMATCH`, `INVALID_GRAPHQL_ENVELOPE`, `GRAPHQL_ERRORS_POLICY` |
| Execution error | `CONNECT_ERROR`, `TLS_ERROR`, `TIMEOUT`, `BODY_READ_ERROR`, `RESPONSE_TOO_LARGE`, `CAPTURE_MISSING`, `INVALID_RESOLVED_INPUT`, `RESET_FAILED`, `CLEANUP_FAILED`, `CANCELLED`, `REPORT_ERROR` |
| Compare | `REFERENCE_CONTRACT_FAILED`, `REFERENCE_EXECUTION_ERROR`, `CANDIDATE_CONTRACT_FAILED`, `CANDIDATE_EXECUTION_ERROR`, `BEHAVIOR_DIFFERENCE`, `PROJECTION_MISSING_BOTH` |
| Selection | `NO_MATCH` |

Diagnostic messages are for humans; codes are for automation. Avoid exposing raw reqwest/URL errors containing secrets. Capture sanitized context and error category only.

| Exit code | Meaning |
|---|---|
| 0 | All selected PASS, or approved XFAIL in default development mode; `next` empty backlog is also successful. |
| 1 | Any FAIL or XPASS, or XFAIL with `--require-all-pass`. |
| 2 | Invalid Spec/config/profile/ledger/CLI parameters; preflight rejected. |
| 3 | Runtime ERROR, comparison reference error, incomplete execution, or output/report failure. |
| 4 | Execution/list/show selection did not match any Spec (where applicable). |
| 130 | Interrupted by user (best-effort cleanup and partial report). |

Priority: interrupted → 130; preflight invalid → 2; no match → 4; runtime/report ERROR or unexpected NOT_RUN → 3; failure gate → 1; otherwise 0. `validate` success returns 0 even if the configured spec directory has no files (execution still cannot pass with an empty selection). A syntax error in a CLI flag is exit 2. Never silently catch a failed run and return 0.

### 11.5 JUnit mapping

One testcase per selected Scenario; PASS → no failure element; FAIL/XPASS → `<failure>`; ERROR → `<error>`; XFAIL → `<skipped>` unless require-all-pass, then `<failure>`; NOT_RUN → `<skipped>` while suite process remains nonzero. Project-level preflight failure uses a synthetic infrastructure testcase with `<error>`. Compare produces one testcase per compared Scenario. CI must enforce process exit code, not infer success solely from JUnit skipped counts.

## 12. Security, trust and governance

### 12.1 Trust model

The engine does not make an arbitrary API target safe. The security boundary is a trusted config + approved Spec bundle + isolated runner + test-only credentials + controlled network. Phase 1 is for trusted developers and reviewed candidate Specs, not a multi-tenant sandbox for adversarial remote submissions.

```mermaid
flowchart LR
    S[Protected Spec / Ledger / Config] --> G[Trusted CI Gate]
    A[Candidate application artifact] --> E[Isolated test deployment]
    E --> G
    G --> R[Evidence + exit code]
    R --> M[Merge policy]
```

- Spec is treated as untrusted data by the parser. No arbitrary shell, file read, host interpolation or environment expansion from a Spec.
- Only trusted project config may declare target origin / credential env source. Runtime URL construction MUST remain inside the selected origin. Disable redirects, system proxies, automatic retry, auto cookie store, transparent compression, insecure TLS bypass and URL userinfo. Do not use unbounded `response.bytes()` or equivalent; enforce byte limit while streaming. Test these settings explicitly.
- DNS resolution, IP ranges, routing, and shared backend state are not fully controlled by the engine. CI must apply outbound network allowlists, block metadata endpoints, restrict access to test networks, and avoid live credentials. Separate protected runner from candidate application; application must not have access to runner filesystem, CI tokens, Docker socket or verification artifacts. A container alone is not a complete security boundary.
- Only read files inside project root as declared in §4. Avoid symlink traversal during scan. Canonicalize paths and check containment; use appropriate OS protections for hostile filesystem races where needed. Phase 1 assumes a trusted local project filesystem, not a concurrent adversarial filesystem.
- `--show-values` is an explicit local debugging option, not safe for production or shared logs. No dump of full Observation, request body, request headers or captured variables even in this mode.

### 12.2 Secret-safe evidence

Default output keeps static `expected` literals from the Spec visible (`redacted: false`, bounded to 4 KiB with control characters escaped, since Specs cannot contain credentials) while redacting arbitrary `actual` body/header values from target responses (`redacted: true`, retaining type, path, operator and failure code). HTTP status and bodyKind may be shown normally. Do not print full URLs with query values, server-provided error messages, auth env values, or `Debug` representations of requests/profiles.

Sensitive header names include `authorization`, `cookie`, `set-cookie`, `proxy-authorization`, `www-authenticate` and any header containing token/secret/API-key names (case-insensitive). Whole `/headers` is forbidden as assertion, capture or comparison pointer. For individual sensitive headers only `exists` / `not_exists` assertions are allowed; their values cannot be captured or compared. This avoids accidental credential persistence. `--show-values` only permits bounded assertion / comparison values for other paths after masking exact configured credential values; this is not a comprehensive PII or secret detector. Never enable it in CI handling sensitive data.

### 12.3 Independent verification in CI

A candidate change must not control its final acceptance criteria. Recommended pipeline:

1. Resolve an approved Spec/fixture-equivalent setup/config/ledger revision and a pinned trusted spectl binary from protected sources.
2. Build candidate code separately and deploy to an isolated test environment with test identities. Do not give candidate code access to the verification runner's credentials/files.
3. Independently run approved Spec bundle against the candidate deployment. Enforce exit status; publish sanitized evidence.
4. For new or modified Spec or ledger, run a separate review workflow; check changed assertions, captures, steps and rule metadata. Require independent spec owner approval for new/deleted/weakened constraints, and for every newly approved waiver. Phase 1 does not implement arbitrary semantic implication analysis.
5. When a known failure is fixed, strict XPASS initially blocks the baseline gate. An independently approved ledger-only removal (same digest and no added/expanded waiver) may be used in the final gate; rerun all affected and required regression scenarios. If the Spec itself changes, require approval of the replacement digest and behavior, not just removal of the mark.
6. Production release SHOULD run `--require-all-pass` for the release scope, or use an explicitly reviewed separate release policy.

The engine enforces exact digest matching, strict known-failure behavior and execution status. Branch protection, approvals, artifact provenance, and semantic review remain responsibilities of Git/CI governance. A digest alone does not prove that a specification is trustworthy.

## 13. Testing strategy

### 13.1 Required test layers

| Layer | Test approach |
|---|---|
| Parser/schema | Golden valid/invalid YAML/JSON documents and JSON Schema checks. |
| Compiler | Stable digests, unique IDs, correct binding, static reference rules; no network access. |
| Value & assertion | Table-driven tests for RFC 6901 resolution, missing/null, exact numbers, deep equality and all operators. |
| Transport | Local mock HTTP servers for status/body, invalid media, response limits, deadline, redirect, query/path encoding. |
| HTTP adapter | Method, headers, no body vs null body, typed references, text and empty modes. |
| GraphQL adapter | Mock requests and response envelope; valid, partial, request/field errors, malformed body; real minimal GraphQL server optional. |
| Runner | In-memory fake transport and local server to verify state isolation, capture order, phase deadlines, cleanup and aggregate status. |
| Gate/compare | Exact approved failure set, XPASS, stale digest, reference/candidate failure/mismatch, projection equality. |
| CLI/report | Spawn real binary; verify stdout format, stderr, exit codes, result schema, secret redaction. |
| Business POC | Two isolated in-memory API deployments; mixed protocol scenarios, negative behavior, seeded defects. |

Tests must run offline after dependencies have been fetched; bind mock servers to loopback and OS-assigned ephemeral ports. Use short bounded deadlines with adequate tolerance, not flaky wall-clock latency assertions. No dependency on Docker, production environment or API keys.

### 13.2 Mandatory acceptance matrix

The implementation is not complete until these tests are automated. Each acceptance ID may map to multiple test cases.

| ID | Case | Expected result |
|---|---|---|
| A01 | Same normalized YAML and JSON document | Same digest and equivalent plan. |
| A02 | Duplicate key nested in payload; unknown field; extra YAML document; tag/alias/merge; invalid numeric type | INVALID before network. |
| A03 | Duplicate Spec ID, Step ID, assertion ID or capture name | INVALID. |
| A04 | Forward reference, reference to cleanup capture or undefined variable | INVALID. |
| A05 | Missing target or actor in selected profile; missing credential env | INVALID before any selected request. |
| A06 | Invalid pointer escape, durationMs reference, unsupported operator, missing expected value | INVALID. |
| A07 | JSON null vs missing; type mismatch; large adjacent integers; decimal equality; object key order; array order | Exact results per §7. |
| A08 | HTTP status 404/500 with declared expected body/status | PASS; not transport ERROR. |
| A09 | HTTP invalid JSON, wrong content type, or unexpected body in empty mode | FAIL, not XFAIL. |
| A10 | HTTP path reference with spaces/%/Unicode; malicious slash/dot path | Correct encoding or rejected; origin unchanged. |
| A11 | Repeated query keys, explicit JSON null body vs omitted body | Wire request preserves intended semantics. |
| A12 | HTTP redirect to second local server | No follow; second server sees no request. |
| A13 | System proxy configured in env | Direct test target only; proxy sees no request. |
| A14 | Invalid TLS cert or connection refused | ERROR. |
| A15 | Slow response body or oversized chunked response | Bounded execution and ERROR. |
| A16 | GraphQL query/mutation encodes document, variables, operationName and required headers | Exact request shape. |
| A17 | GraphQL HTTP 200 with errors and default none policy | FAIL. |
| A18 | GraphQL 200 partial data/errors and present policy | PASS only if explicit error assertions pass. |
| A19 | GraphQL 400 with valid errors and explicit expected 400 | PASS. |
| A20 | GraphQL invalid envelope, errors empty array or missing both data/errors | FAIL. |
| A21 | GraphQL invalid document deliberately sent | Server receives it; expected valid GraphQL error can PASS. |
| A22 | Cross-step captured JSON value passed to HTTP path and GraphQL variables | Correct type/encoding; each Scenario has independent store. |
| A23 | Missing capture path; resolved path value wrong type | ERROR; cleanup attempted. |
| A24 | Business assertion fails | Later business steps NOT_RUN, eligible cleanup executed. |
| A25 | Setup failure; cleanup requires uncaptured variable | Cleanup step SKIPPED with recorded reason; no false PASS. |
| A26 | Primary PASS followed by failed cleanup | ERROR; primary PASS retained. |
| A27 | Timeout/cancellation during business phase | Separate bounded cleanup attempted; nonzero exit. |
| A28 | Known failure exact mismatch set | XFAIL; exit 0 in dev, 1 require-all-pass. |
| A29 | Approved assertion unexpectedly passes | XPASS; exit 1. |
| A30 | Additional/different mismatch, protocol failure or setup failure | FAIL, never XFAIL. |
| A31 | Transport error or cleanup error in a waived scenario | ERROR; exit 3. |
| A32 | Stale spec digest or invalid ledger reference | INVALID, exit 2. |
| A33 | Compare across isolated profiles, independent captured IDs, same projected values | PASS. |
| A34 | Candidate valid but projected field differs; both projections missing | FAIL, structured difference. |
| A35 | Reference fails or errors | ERROR; candidate not run. |
| A36 | Compare uses same profile/origins, or no explicit projection | INVALID before requests. |
| A37 | No matching Spec | Exit 4, never success. |
| A38 | JSON mode / JUnit mode | Valid single document on stdout; diagnostic logs stderr. |
| A39 | Secret injected in actor header and returned in error/body | Default report/logs do not contain secret. |
| A40 | Input traversal/symlink escape, oversized/deep input | Rejected with bounded resource use. |
| A41 | Report file write fails; Ctrl-C | Nonzero exit; no claimed success. |
| A42 | Protected known-failure removal and rerun | Resolved spec PASS and subsequent regression FAIL. |
| A43 | `next` report contains PASS, FAIL, XFAIL, ERROR, XPASS | Only FAIL/XFAIL backlog; stable complexity/ID ordering. |
| A44 | Loader/plan invoked without valid environment values | `validate` offline succeeds if logical config valid; `run` fails preflight. |
| A45 | Mixed HTTP/GraphQL order lifecycle and tenant isolation | Correct implementation passes; seeded defects are detected. |
| A46 | Profile `reset` hook & `expected` visibility policy | Optional `reset` resets server state between scenarios (`RESET_FAILED` on error); `expected` literal is visible while `actual` remains redacted by default. |

### 13.3 Business POC acceptance

Implement a minimal mock Order API as a test helper or example server. Use independently instantiated state for reference/candidate deployments. It must support the examples in §10 (HTTP create/read/delete; GraphQL cancel/read), two test actors, and deterministic request validation. This is a fixture application, not part of the engine's business logic. GraphQL test helper may use a small real GraphQL implementation or a strictly controlled mock that validates expected request fields; clearly document the distinction.

At least 20 representative Scenario files across HTTP positive/negative, GraphQL query/mutation/error, mixed-step flow, tenant isolation, missing resource, and other applicable behaviors. Introduce controlled defects via test server configuration, not by corrupting the engine:

| Injected defect | Required detection |
|---|---|
| Incorrect HTTP status | Explicit status assertion FAIL. |
| Wrong business field value | Body pointer assertion FAIL. |
| GraphQL returns errors with HTTP 200 | Default error policy FAIL. |
| GraphQL mutation reports success but state remains unchanged | Follow-up query FAIL. |
| Tenant B can read tenant A's order | Negative scenario FAIL. |
| Same valid contract status but differing projected stable response field | compare FAIL. |
| Resource cleanup fails | ERROR; primary evidence retained. |

Run each representative scenario repeatedly (at least 10 executions of the same suite with reset/isolated state); statuses and assertion decisions must be consistent. No arbitrary requirement on sub-second latency: first collect actual execution time and separate service latency from engine overhead. Do not describe synthetic mutation testing as proof of all real business correctness.

## 14. Project integration and Agent workflow

### 14.1 Existing services

A service team supplies an existing local test deployment (e.g. their own Docker Compose/test harness), target endpoint origins and scoped test credentials. The engine only interacts with the declared HTTP/GraphQL endpoints. Teams should start with stable, externally observable business rules and add setup/cleanup through test-safe APIs. Keep existing code integration tests for complex behavior or cases without observable API-level outcomes.

The business rule ID, owner and source link belong to the Spec. The application implementation does not need to import Rust crates or know about spectl.

### 14.2 AGENTS.md generated by `init`

Include a short operating manual such as:

```markdown
# Specification-driven development

- Read the relevant approved Spec before modifying implementation.
- Run `spectl validate` and establish baseline behavior using
  `spectl run --profile local --id <spec-id>`.
- Use `spectl next --report results.json` for the ordered failing backlog.
- Implement the smallest change that satisfies the approved behavior.
- Rerun the target Spec, then all relevant regression scenarios.
- Do not modify approved Specs, config, test identities or known-failure
  entries to make a test pass. Propose changes separately for review.
- Do not convert ERROR to XFAIL; fix execution/environment errors first.
- For XPASS, propose removal of the resolved waiver and run the full gate.
- Provide evidence: spec ID, digest, commands, raw/gate result,
  remaining failures and any environment assumptions.
- Use only local/CI test profiles and never production credentials.
```

### 14.3 Example developer workflow

```bash
# Service team starts its own isolated fixture environment first.
# Export test-only ORDER_HTTP_ORIGIN, ORDER_GRAPHQL_ORIGIN,
# TENANT_A_AUTH and TENANT_B_AUTH through the existing secret mechanism.

spectl validate --profile local
spectl run --profile local --all --format json --output results.json
spectl next --report results.json
spectl show orders.cancel.pending

# Coding Agent implements the behavior in the service repository.

spectl run --profile local --id orders.cancel.pending
spectl run --profile local --all --format json --output results.json
```

For existing tests: do not port the entire test suite to this format. Prefer 10–20 high-value, independently observable rules as the first adoption set, then measure whether standardized Specs improve Agent success rate, reuse, defect detection and review cost. Do not use spec count as the only success metric.

## 15. Implementation milestones and Definition of Done

Each milestone is a separate reviewable change. Add automated tests with each feature; no milestone may rely on future work to make current tests trustworthy.

| Milestone | Deliverables | Gate |
|---|---|---|
| M1 — Protocol and vertical slice | Workspace, strict JSON/YAML loader, basic scenario/config schema, compiler, JSON Pointer, `eq`/`exists`, HTTP GET/POST, minimal CLI `validate/run`, JSON result | Local mock endpoint verified end-to-end; A01–A03, basic A07/A08. |
| M2 — Full HTTP scenarios | All specified HTTP methods/body modes, typed references, setup/cleanup, actors, bounded transport, all assertions | A04–A15, A22–A27, A39/A40 and repeatability tests. |
| M3 — GraphQL | Shared HTTP transport, GraphQL request encoding and response policies, mixed protocol examples | A16–A21, mixed scenario A45, error cases. |
| M4 — Regression and evidence | Known-failure ledger, strict XFAIL/XPASS, full report schema, console/JUnit, remaining CLI commands, init/AGENTS.md, CI examples | A28–A32, A37/A38/A41–A44. |
| M5 — Reference comparison and POC | Explicit projection comparison, two isolated local deployments, seeded defect tests, documentation and example suite | A33–A36, A45, repeatable suite and full acceptance matrix. |

`M1` is deliberately small. Do not begin M5 before M1–M4 are stable. If Phase 1 must be narrowed further due to implementation effort, M1–M4 remain the core delivery and M5 can be split into a separately reviewed extension; do not silently remove it while claiming the full design is implemented.

### 15.1 Deliverables

- Rust source workspace with `spectl-core` and `spectl` binary.
- Four versioned JSON Schema documents, protocol/CLI/security documentation and example projects.
- HTTP and GraphQL adapters sharing a single bounded HTTP transport.
- Strict compiler, typed references, deterministic assertion library, runner lifecycle and regression gate.
- Structured Console / JSON / JUnit evidence, stable error codes and process exit status.
- Reference comparison and ordered failure backlog.
- At least 20 representative executable Specs and acceptance tests covering A01–A45.
- CI workflow for build/lint/test and a documented example of independent verification against a candidate deployment.
- README with quickstart, prerequisites, limitations, and exact reproduction commands; generated AGENTS.md for downstream coding agents.

### 15.2 Completion criteria

- All required acceptance tests pass on stable Rust; `cargo test --workspace --locked` passes without ignored mandatory cases.
- `cargo fmt --all -- --check` and `cargo clippy --workspace --all-targets -- -D warnings` pass.
- Example suite is runnable with a documented local mock deployment, no external network or real credentials.
- HTTP/GraphQL behavior, setup/cleanup, known failures, compare mode, invalid specs and execution errors produce the documented results and exit codes.
- Report schema and Spec schema agree with actual binary behavior; checked by golden examples.
- No accidental new dependencies on LLM services, databases, containers, external runner processes, scripting engines or central services.
- Agent delivery summary lists commands actually run, passing/failing test counts, known limitations, and deviations from this design.

## 16. Design decisions and trade-offs

| Decision | Reason | Cost / limitation |
|---|---|---|
| Rust CLI + library | Portable single binary and strongly typed compiler/runtime | Need careful async cancellation and parser integration. |
| HTTP + GraphQL only | Clear external API boundary; broad initial applicability | Does not verify internal events, database state, or arbitrary code paths directly. |
| GraphQL-specific adapter | HTTP 200 alone is insufficient to validate GraphQL behavior | Limited to single JSON query/mutation responses. |
| Native HTTP transport instead of JSON-RPC | Existing API protocol already crosses language boundaries | External/custom adapters deferred. |
| Restricted YAML/JSON | Machine-readable and reviewable without reinventing a general-purpose language | Complex business tests remain in code; limited YAML subset. |
| Typed capture references | Avoid unsafe interpolation and preserve JSON types | Cannot express arbitrary derived values or literal `$ref` request objects. |
| No auto retry / parallelism | Predictable execution and no accidental mutation replay | Async workflows and high-throughput suites require future work or existing tests. |
| External environment ownership | Reuse existing integration infrastructure | Engine cannot guarantee backend isolation or cleanup after response loss. |
| Approved separate known-failure ledger | Prevent accidental weakening and provide a strict regression ratchet | Requires disciplined review and digest maintenance. |
| Explicit comparison projection | Stable, understandable oracle and independent reference/candidate data | Not a complete differential checker; unselected response fields are not compared. |
| Safe default reports | Avoid leaking API credentials or business data to AI logs/CI artifacts | Debugging actual values needs an explicit local option. |
| No spec registry service | Git/local files are sufficient for Phase 1 | Cross-project indexing and organization-wide governance are deferred. |

Phase 2 extension points, only after Phase 1 evidence: project-wide rule/test mapping (including native tests), broader adapters, independently reviewed richer assertions, business coverage, MCP/Agent integration, spec discovery from approved sources, and eventually controlled replay/differential discovery. Do not commit to any specific future plugin protocol or central database now.

## 17. References

1. Shopify Engineering, [Rewriting Shopify's Storefront Renderer in Rust](https://shopify.engineering/rust) — inspiration for the spec-driven backlog, regression ratchet and behavioral verification.
2. Shopify, [liquid-spec](https://github.com/Shopify/liquid-spec) — reference for independent YAML behavior specs, difficulty-guided implementation and cross-language adapters. This project does not reuse its domain-specific adapter methods.
3. [JSON Schema Draft 2020-12](https://json-schema.org/draft/2020-12) — schema version.
4. [GraphQL Specification, September 2025](https://spec.graphql.org/September2025/) — GraphQL response and error semantics.
5. [GraphQL over HTTP, Working Draft](https://graphql.github.io/graphql-over-http/draft/) — HTTP request/response interoperability; a working draft, not a finalized transport standard.
6. [reqwest documentation](https://docs.rs/reqwest/latest/reqwest/) — HTTP client configuration; [serde-saphyr documentation](https://docs.rs/serde-saphyr/latest/serde_saphyr/) — candidate YAML parser and duplicate key policy. Dependency versions and actual feature compatibility require implementation-time verification.
7. [RFC 6901 — JSON Pointer](https://www.rfc-editor.org/rfc/rfc6901) — structured field resolution.

---

**Handoff note:** This is a technical design document, not an implemented engine. No Rust code has been compiled, and no live service or performance benchmark has been executed. API examples, profile names, thresholds, working name, and acceptance targets are proposed defaults for implementation. Validate the exact parser behavior, HTTP client safety settings, and real service integration before claiming production readiness.
