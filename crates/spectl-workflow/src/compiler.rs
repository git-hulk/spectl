use crate::error::{WorkflowDiagnostic, WorkflowDiagnosticCode};
use crate::init::{default_workflows, is_missing, parent_dir};
use crate::model::{
    CompiledStage, CompiledWorkflow, CompiledWorkflows, ExecutionMode, RoleSpec, RuntimeKind,
    StageKind, StageRoleBinding, WorkflowDefaults,
};
use crate::schema::{WorkflowSchemaKind, validate_workflow_schema};
use spectl_core::compiler::sha256_prefixed;
use spectl_core::loader::{MAX_DOCUMENT_BYTES, read_bounded_file};
use spectl_core::model::{ConfigScriptConfig, ProfileHookConfig, ScriptShell, StringOrEnv};
use spectl_core::parser::{MAX_NESTING_DEPTH, parse_json_strict, parse_yaml_strict};
use spectl_core::value::{SpecNumber, SpecValue};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Component, Path};

struct CompileCtx<'a> {
    display_file: &'a str,
    path_prefix: String,
}

struct WorkflowCompileEnv<'a> {
    display_file: &'a str,
    defaults: &'a WorkflowDefaults,
    top_roles: &'a BTreeMap<String, RoleSpec>,
}

struct RoleResolveInput<'a> {
    base: Option<&'a RoleSpec>,
    default_runtime: RuntimeKind,
    role_name: &'a str,
}

#[derive(Default)]
struct RawRoleFields {
    runtime: Option<RuntimeKind>,
    model: Option<String>,
    command: Option<ConfigScriptConfig>,
    description: Option<String>,
    skills: Option<Vec<String>>,
    instructions: Option<String>,
    writable_paths: Option<Vec<String>>,
    timeout: Option<u64>,
}

/// Load, schema-check, and statically compile a `workflows.yaml` file completely offline.
pub fn compile_workflows(path: &Path) -> Result<CompiledWorkflows, Vec<WorkflowDiagnostic>> {
    let display_file = path.to_string_lossy();
    let bytes = read_bounded_file(path, &display_file, MAX_DOCUMENT_BYTES).map_err(|d| {
        vec![
            WorkflowDiagnostic::new(WorkflowDiagnosticCode::ParseError, d.message)
                .with_file(display_file.as_ref()),
        ]
    })?;

    compile_bytes(path, &bytes)
}

/// Like [`compile_workflows`], but a project without a `workflows.yaml` gets the defaults
/// that `spectl workflow init` would create, without writing any files.
pub fn load_workflows(
    path: &Path,
    config: Option<&Path>,
) -> Result<CompiledWorkflows, Vec<WorkflowDiagnostic>> {
    let Some(defaults) = default_workflows(path, config) else {
        return compile_workflows(path);
    };
    let mut compiled = compile_bytes(path, defaults.yaml.as_bytes())?;
    let roles = compiled
        .workflows
        .values_mut()
        .flat_map(|w| &mut w.stages)
        .flat_map(|s| &mut s.roles);
    for role in roles {
        for (skill, content) in &defaults.skills {
            if role.spec.skills.contains(skill) && is_missing(&parent_dir(path).join(skill)) {
                role.spec.skills.retain(|s| s != skill);
                role.spec.instructions = Some((*content).to_owned());
            }
        }
    }
    Ok(compiled)
}

fn compile_bytes(path: &Path, bytes: &[u8]) -> Result<CompiledWorkflows, Vec<WorkflowDiagnostic>> {
    let display_file = path.to_string_lossy();
    let is_json = path
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|ext| ext == "json");
    let parsed = if is_json {
        parse_json_strict(bytes, MAX_DOCUMENT_BYTES, MAX_NESTING_DEPTH)
    } else {
        parse_yaml_strict(bytes, MAX_DOCUMENT_BYTES, MAX_NESTING_DEPTH)
    };
    let val = parsed.map_err(|pe| {
        vec![
            WorkflowDiagnostic::new(WorkflowDiagnosticCode::ParseError, pe.message)
                .with_file(display_file.as_ref())
                .with_location(pe.line, pe.column),
        ]
    })?;

    compile_workflows_document(&val, &display_file, bytes)
}

pub(crate) fn compile_workflows_document(
    val: &SpecValue,
    display_file: &str,
    raw_bytes: &[u8],
) -> Result<CompiledWorkflows, Vec<WorkflowDiagnostic>> {
    validate_workflow_schema(WorkflowSchemaKind::Workflows, val, display_file)?;
    let obj = val.as_object().expect("validated object");
    let mut diags = Vec::new();

    let defaults = compile_defaults(obj.get("defaults"), display_file, &mut diags);

    let mut roles = BTreeMap::new();
    if let Some(roles_obj) = obj.get("roles").and_then(SpecValue::as_object) {
        for (role_name, role_val) in roles_obj {
            let ctx = CompileCtx {
                display_file,
                path_prefix: format!("/roles/{role_name}"),
            };
            let raw = parse_raw_role_fields(role_val, &ctx, &mut diags);
            let spec = finalize_role_spec(
                raw,
                RoleResolveInput {
                    base: None,
                    default_runtime: defaults.runtime,
                    role_name,
                },
                &ctx,
                &mut diags,
            );
            roles.insert(role_name.clone(), spec);
        }
    }

    let wf_env = WorkflowCompileEnv {
        display_file,
        defaults: &defaults,
        top_roles: &roles,
    };
    let mut workflows = BTreeMap::new();
    let workflows_obj = obj["workflows"]
        .as_object()
        .expect("validated workflows map");
    for (wf_name, wf_val) in workflows_obj {
        let compiled_wf = compile_single_workflow(wf_name, wf_val, &wf_env, &mut diags);
        workflows.insert(wf_name.clone(), compiled_wf);
    }

    let explicit_default = obj
        .get("defaultWorkflow")
        .and_then(SpecValue::as_str)
        .map(str::to_string);
    let default_workflow = match explicit_default {
        Some(dw) => {
            if !workflows.contains_key(&dw) {
                diags.push(
                    WorkflowDiagnostic::new(
                        WorkflowDiagnosticCode::UnknownWorkflow,
                        format!("defaultWorkflow '{dw}' is not defined under 'workflows'"),
                    )
                    .with_file(display_file)
                    .with_path("/defaultWorkflow"),
                );
            }
            Some(dw)
        }
        None if workflows.len() == 1 => workflows.keys().next().cloned(),
        None => None,
    };

    if !diags.is_empty() {
        return Err(diags);
    }

    Ok(CompiledWorkflows {
        default_workflow,
        defaults,
        roles,
        workflows,
        digest: sha256_prefixed(raw_bytes),
    })
}

fn compile_defaults(
    defaults_opt: Option<&SpecValue>,
    display_file: &str,
    diags: &mut Vec<WorkflowDiagnostic>,
) -> WorkflowDefaults {
    let mut defaults = WorkflowDefaults::default();
    let Some(def_obj) = defaults_opt.and_then(SpecValue::as_object) else {
        return defaults;
    };

    if let Some(rt_str) = def_obj.get("runtime").and_then(SpecValue::as_str)
        && let Some(rt) = RuntimeKind::parse(rt_str)
    {
        defaults.runtime = rt;
    }
    if let Some(v) = def_obj
        .get("maxParallel")
        .and_then(SpecValue::as_number)
        .and_then(SpecNumber::to_u64_exact)
    {
        defaults.max_parallel = v as usize;
    }
    if let Some(v) = def_obj
        .get("maxRounds")
        .and_then(SpecValue::as_number)
        .and_then(SpecNumber::to_u64_exact)
    {
        defaults.max_rounds = v as usize;
    }
    if let Some(v) = def_obj
        .get("portsPerShard")
        .and_then(SpecValue::as_number)
        .and_then(SpecNumber::to_u64_exact)
    {
        defaults.ports_per_shard = v as usize;
    }
    if let Some(env_obj) = def_obj.get("shardEnv").and_then(SpecValue::as_object) {
        for (k, v) in env_obj {
            let val_str = v.as_str().expect("validated string");
            if val_str.contains('\0') {
                diags.push(
                    WorkflowDiagnostic::new(
                        WorkflowDiagnosticCode::SchemaError,
                        format!("shardEnv variable '{k}' must not contain NUL bytes"),
                    )
                    .with_file(display_file)
                    .with_path(format!("/defaults/shardEnv/{k}")),
                );
                continue;
            }
            defaults.shard_env.insert(k.clone(), val_str.to_string());
        }
    }
    if let Some(paths_arr) = def_obj.get("protectedPaths").and_then(SpecValue::as_array) {
        for (idx, item) in paths_arr.iter().enumerate() {
            let raw = item.as_str().expect("validated string");
            if let Err(msg) = validate_relative_glob(raw, "protectedPaths") {
                diags.push(
                    WorkflowDiagnostic::new(WorkflowDiagnosticCode::SchemaError, msg)
                        .with_file(display_file)
                        .with_path(format!("/defaults/protectedPaths/{idx}")),
                );
            } else {
                defaults.protected_paths.push(raw.to_string());
            }
        }
    }

    defaults
}

fn parse_raw_role_fields(
    role_val: &SpecValue,
    ctx: &CompileCtx<'_>,
    diags: &mut Vec<WorkflowDiagnostic>,
) -> RawRoleFields {
    let role_obj = role_val.as_object().expect("validated roleSpec");
    let mut out = RawRoleFields::default();

    if let Some(rt_str) = role_obj.get("runtime").and_then(SpecValue::as_str) {
        out.runtime = RuntimeKind::parse(rt_str);
    }
    out.model = role_obj
        .get("model")
        .and_then(SpecValue::as_str)
        .map(str::to_owned);
    if let Some(cmd_val) = role_obj.get("command") {
        let cmd_ctx = CompileCtx {
            display_file: ctx.display_file,
            path_prefix: format!("{}/command", ctx.path_prefix),
        };
        out.command = Some(compile_script_block(cmd_val, &cmd_ctx, diags));
    }
    out.description = role_obj
        .get("description")
        .and_then(SpecValue::as_str)
        .map(str::to_string);
    if let Some(skills_arr) = role_obj.get("skills").and_then(SpecValue::as_array) {
        out.skills = Some(
            skills_arr
                .iter()
                .map(|v| v.as_str().expect("validated string").to_string())
                .collect(),
        );
    }
    out.instructions = role_obj
        .get("instructions")
        .and_then(SpecValue::as_str)
        .map(str::to_string);
    if let Some(wp_arr) = role_obj.get("writablePaths").and_then(SpecValue::as_array) {
        let mut paths = Vec::new();
        for (idx, item) in wp_arr.iter().enumerate() {
            let raw = item.as_str().expect("validated string");
            if let Err(msg) = validate_relative_glob(raw, "writablePaths") {
                diags.push(
                    WorkflowDiagnostic::new(WorkflowDiagnosticCode::SchemaError, msg)
                        .with_file(ctx.display_file)
                        .with_path(format!("{}/writablePaths/{idx}", ctx.path_prefix)),
                );
            } else {
                paths.push(raw.to_string());
            }
        }
        out.writable_paths = Some(paths);
    }
    out.timeout = role_obj
        .get("timeout")
        .and_then(SpecValue::as_number)
        .and_then(SpecNumber::to_u64_exact);

    out
}

fn finalize_role_spec(
    raw: RawRoleFields,
    input: RoleResolveInput<'_>,
    ctx: &CompileCtx<'_>,
    diags: &mut Vec<WorkflowDiagnostic>,
) -> RoleSpec {
    let runtime = raw
        .runtime
        .or_else(|| input.base.map(|b| b.runtime))
        .unwrap_or(input.default_runtime);
    let model = raw.model.or_else(|| {
        input
            .base
            .filter(|b| b.runtime == runtime)
            .and_then(|b| b.model.clone())
    });
    let command = raw
        .command
        .or_else(|| input.base.and_then(|b| b.command.clone()));
    let description = raw
        .description
        .or_else(|| input.base.and_then(|b| b.description.clone()));
    let skills = raw
        .skills
        .or_else(|| input.base.map(|b| b.skills.clone()))
        .unwrap_or_default();
    let instructions = raw
        .instructions
        .or_else(|| input.base.and_then(|b| b.instructions.clone()));
    let writable_paths = raw
        .writable_paths
        .or_else(|| input.base.map(|b| b.writable_paths.clone()))
        .unwrap_or_default();
    let timeout = raw.timeout.or_else(|| input.base.and_then(|b| b.timeout));

    if runtime == RuntimeKind::Custom && command.is_none() {
        diags.push(
            WorkflowDiagnostic::new(
                WorkflowDiagnosticCode::SchemaError,
                format!(
                    "role '{}' with runtime 'custom' must declare a 'command' block",
                    input.role_name
                ),
            )
            .with_file(ctx.display_file)
            .with_path(ctx.path_prefix.clone()),
        );
    }

    RoleSpec {
        runtime,
        model,
        command,
        description,
        skills,
        instructions,
        writable_paths,
        timeout,
    }
}

fn compile_single_workflow(
    wf_name: &str,
    wf_val: &SpecValue,
    env: &WorkflowCompileEnv<'_>,
    diags: &mut Vec<WorkflowDiagnostic>,
) -> CompiledWorkflow {
    let stages_obj = wf_val.as_object().expect("validated workflow stages");
    // An object named "type" is still a custom stage in older configurations.
    let kind = stages_obj
        .get("type")
        .filter(|v| v.as_str().is_some())
        .map(|v| serde_json::from_value(v.to_serde_json()).expect("validated workflow type"));
    let mut stage_map: BTreeMap<String, CompiledStage> = BTreeMap::new();

    for (stage_name, stage_val) in stages_obj {
        if stage_name == "type" && kind.is_some() {
            continue;
        }
        if let Some(compiled) = compile_stage(wf_name, stage_name, stage_val, env, diags) {
            stage_map.insert(stage_name.clone(), compiled);
        }
    }

    for (kind, merge) in [
        (StageKind::Implement, "roles"),
        (StageKind::Verify, "checks"),
    ] {
        let mut same_kind = stage_map.values().filter(|s| s.kind == kind);
        let first = same_kind.next();
        for extra in same_kind {
            diags.push(
                WorkflowDiagnostic::new(
                    WorkflowDiagnosticCode::SchemaError,
                    format!(
                        "workflow '{wf_name}' declares more than one '{}' stage ('{}' and '{}'); combine their '{merge}' in one stage",
                        kind.as_str(),
                        first.expect("first stage of this kind").name,
                        extra.name
                    ),
                )
                .with_file(env.display_file)
                .with_path(format!("/workflows/{wf_name}/{}", extra.name)),
            );
        }
    }

    let ordered = sort_stages_topologically(wf_name, &stage_map, env.display_file, diags);

    CompiledWorkflow {
        name: wf_name.to_string(),
        kind,
        stages: ordered,
    }
}

fn compile_stage(
    wf_name: &str,
    stage_name: &str,
    stage_val: &SpecValue,
    env: &WorkflowCompileEnv<'_>,
    diags: &mut Vec<WorkflowDiagnostic>,
) -> Option<CompiledStage> {
    let ctx = CompileCtx {
        display_file: env.display_file,
        path_prefix: format!("/workflows/{wf_name}/{stage_name}"),
    };
    let st_obj = stage_val.as_object().expect("validated stageSpec");
    let inferred = StageKind::parse(stage_name);
    let explicit = st_obj
        .get("kind")
        .and_then(SpecValue::as_str)
        .and_then(StageKind::parse);

    let kind = match (inferred, explicit) {
        (Some(inf), Some(exp)) if inf != exp => {
            diags.push(
                WorkflowDiagnostic::new(
                    WorkflowDiagnosticCode::SchemaError,
                    format!(
                        "built-in stage '{stage_name}' in workflow '{wf_name}' cannot override 'kind' to '{}'",
                        exp.as_str()
                    ),
                )
                .with_file(ctx.display_file)
                .with_path(format!("{}/kind", ctx.path_prefix)),
            );
            return None;
        }
        (Some(inf), _) => inf,
        (None, Some(exp)) => exp,
        (None, None) => {
            diags.push(
                WorkflowDiagnostic::new(
                    WorkflowDiagnosticCode::SchemaError,
                    format!(
                        "custom stage '{stage_name}' in workflow '{wf_name}' must declare explicit 'kind'"
                    ),
                )
                .with_file(ctx.display_file)
                .with_path(ctx.path_prefix.clone()),
            );
            return None;
        }
    };

    let mode = st_obj
        .get("mode")
        .and_then(SpecValue::as_str)
        .and_then(ExecutionMode::parse)
        .unwrap_or_else(|| kind.default_mode());

    let mut requires = Vec::new();
    let mut seen_reqs = BTreeSet::new();
    if let Some(req_arr) = st_obj.get("requires").and_then(SpecValue::as_array) {
        for (idx, item) in req_arr.iter().enumerate() {
            let req = item.as_str().expect("validated string");
            if !seen_reqs.insert(req.to_string()) {
                diags.push(
                    WorkflowDiagnostic::new(
                        WorkflowDiagnosticCode::SchemaError,
                        format!("duplicate dependency '{req}' in requires of stage '{stage_name}'"),
                    )
                    .with_file(ctx.display_file)
                    .with_path(format!("{}/requires/{idx}", ctx.path_prefix)),
                );
                continue;
            }
            requires.push(req.to_string());
        }
    }

    let has_roles_field = st_obj.contains_key("roles");
    let has_verify_fields = st_obj.contains_key("profile")
        || st_obj.contains_key("allowKnownFailures")
        || st_obj.contains_key("checks");

    let mut roles = Vec::new();
    let mut profile = None;
    let mut allow_known_failures = true;
    let mut checks = Vec::new();

    if kind == StageKind::Verify {
        if has_roles_field {
            diags.push(
                WorkflowDiagnostic::new(
                    WorkflowDiagnosticCode::SchemaError,
                    format!(
                        "verify stage '{stage_name}' in workflow '{wf_name}' cannot declare 'roles'"
                    ),
                )
                .with_file(ctx.display_file)
                .with_path(format!("{}/roles", ctx.path_prefix)),
            );
        }
        profile = st_obj
            .get("profile")
            .and_then(SpecValue::as_str)
            .map(str::to_string);
        if let Some(akf) = st_obj
            .get("allowKnownFailures")
            .and_then(SpecValue::as_bool)
        {
            allow_known_failures = akf;
        }
        if let Some(chk_arr) = st_obj.get("checks").and_then(SpecValue::as_array) {
            let mut seen_ids = BTreeSet::new();
            for (idx, item) in chk_arr.iter().enumerate() {
                let chk_ctx = CompileCtx {
                    display_file: ctx.display_file,
                    path_prefix: format!("{}/checks/{idx}", ctx.path_prefix),
                };
                checks.push(compile_hook_step(item, &chk_ctx, &mut seen_ids, diags));
            }
        }
        if profile.is_none() && checks.is_empty() {
            diags.push(
                WorkflowDiagnostic::new(
                    WorkflowDiagnosticCode::SchemaError,
                    format!(
                        "verify stage '{stage_name}' in workflow '{wf_name}' must declare 'profile' or at least one entry in 'checks'"
                    ),
                )
                .with_file(ctx.display_file)
                .with_path(ctx.path_prefix.clone()),
            );
        }
    } else {
        if has_verify_fields {
            diags.push(
                WorkflowDiagnostic::new(
                    WorkflowDiagnosticCode::SchemaError,
                    format!(
                        "stage '{stage_name}' of kind '{}' in workflow '{wf_name}' cannot declare verify-only fields ('profile', 'allowKnownFailures', or 'checks')",
                        kind.as_str()
                    ),
                )
                .with_file(ctx.display_file)
                .with_path(ctx.path_prefix.clone()),
            );
        }

        let Some(roles_arr) = st_obj.get("roles").and_then(SpecValue::as_array) else {
            diags.push(
                WorkflowDiagnostic::new(
                    WorkflowDiagnosticCode::SchemaError,
                    format!(
                        "stage '{stage_name}' of kind '{}' in workflow '{wf_name}' must declare non-empty 'roles'",
                        kind.as_str()
                    ),
                )
                .with_file(ctx.display_file)
                .with_path(ctx.path_prefix.clone()),
            );
            return None;
        };

        if roles_arr.is_empty() {
            diags.push(
                WorkflowDiagnostic::new(
                    WorkflowDiagnosticCode::SchemaError,
                    format!(
                        "stage '{stage_name}' of kind '{}' in workflow '{wf_name}' must declare at least one role",
                        kind.as_str()
                    ),
                )
                .with_file(ctx.display_file)
                .with_path(format!("{}/roles", ctx.path_prefix)),
            );
        }

        let mut seen_role_names = BTreeSet::new();
        for (idx, entry) in roles_arr.iter().enumerate() {
            let entry_path = format!("{}/roles/{idx}", ctx.path_prefix);
            match entry {
                SpecValue::String(role_name) => {
                    if !seen_role_names.insert(role_name.clone()) {
                        diags.push(
                            WorkflowDiagnostic::new(
                                WorkflowDiagnosticCode::SchemaError,
                                format!(
                                    "duplicate role '{role_name}' in stage '{stage_name}' of workflow '{wf_name}'"
                                ),
                            )
                            .with_file(ctx.display_file)
                            .with_path(entry_path),
                        );
                        continue;
                    }
                    match env.top_roles.get(role_name) {
                        Some(spec) => roles.push(StageRoleBinding {
                            name: role_name.clone(),
                            spec: spec.clone(),
                        }),
                        None => diags.push(
                            WorkflowDiagnostic::new(
                                WorkflowDiagnosticCode::UnknownRole,
                                format!(
                                    "stage '{stage_name}' in workflow '{wf_name}' references undefined role '{role_name}'"
                                ),
                            )
                            .with_file(ctx.display_file)
                            .with_path(entry_path),
                        ),
                    }
                }
                SpecValue::Object(map) => {
                    let (role_name, override_val) =
                        map.iter().next().expect("validated single-key roleEntry");
                    if !seen_role_names.insert(role_name.clone()) {
                        diags.push(
                            WorkflowDiagnostic::new(
                                WorkflowDiagnosticCode::SchemaError,
                                format!(
                                    "duplicate role '{role_name}' in stage '{stage_name}' of workflow '{wf_name}'"
                                ),
                            )
                            .with_file(ctx.display_file)
                            .with_path(entry_path),
                        );
                        continue;
                    }
                    let role_ctx = CompileCtx {
                        display_file: ctx.display_file,
                        path_prefix: format!("{entry_path}/{role_name}"),
                    };
                    let raw = parse_raw_role_fields(override_val, &role_ctx, diags);
                    let spec = finalize_role_spec(
                        raw,
                        RoleResolveInput {
                            base: env.top_roles.get(role_name),
                            default_runtime: env.defaults.runtime,
                            role_name,
                        },
                        &role_ctx,
                        diags,
                    );
                    roles.push(StageRoleBinding {
                        name: role_name.clone(),
                        spec,
                    });
                }
                _ => unreachable!("validated roleEntry"),
            }
        }
    }

    // Resolve the unrestricted default after stage overrides, for both agents and scope checks.
    if kind == StageKind::Implement {
        for role in &mut roles {
            if role.spec.writable_paths.is_empty() {
                role.spec.writable_paths.push("**".to_owned());
            }
        }
    }

    Some(CompiledStage {
        name: stage_name.to_string(),
        kind,
        mode,
        requires,
        roles,
        profile,
        allow_known_failures,
        checks,
    })
}

fn sort_stages_topologically(
    wf_name: &str,
    stage_map: &BTreeMap<String, CompiledStage>,
    display_file: &str,
    diags: &mut Vec<WorkflowDiagnostic>,
) -> Vec<CompiledStage> {
    let mut in_degree: BTreeMap<String, usize> = BTreeMap::new();
    let mut dependents: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut has_unknown_req = false;

    for (name, stage) in stage_map {
        in_degree.entry(name.clone()).or_insert(0);
        for req in &stage.requires {
            if req == name {
                diags.push(
                    WorkflowDiagnostic::new(
                        WorkflowDiagnosticCode::StageCycle,
                        format!("stage '{name}' in workflow '{wf_name}' cannot require itself"),
                    )
                    .with_file(display_file)
                    .with_path(format!("/workflows/{wf_name}/{name}/requires")),
                );
                has_unknown_req = true;
                continue;
            }
            if !stage_map.contains_key(req) {
                diags.push(
                    WorkflowDiagnostic::new(
                        WorkflowDiagnosticCode::SchemaError,
                        format!(
                            "stage '{name}' in workflow '{wf_name}' requires undefined stage '{req}'"
                        ),
                    )
                    .with_file(display_file)
                    .with_path(format!("/workflows/{wf_name}/{name}/requires")),
                );
                has_unknown_req = true;
                continue;
            }
            *in_degree.entry(name.clone()).or_insert(0) += 1;
            dependents
                .entry(req.clone())
                .or_default()
                .push(name.clone());
        }
    }

    if has_unknown_req {
        return stage_map.values().cloned().collect();
    }

    let mut ready: BTreeSet<(u8, String)> = in_degree
        .iter()
        .filter(|(_, deg)| **deg == 0)
        .map(|(name, _)| (stage_map[name].kind.order_rank(), name.clone()))
        .collect();

    let mut ordered = Vec::with_capacity(stage_map.len());
    while let Some((_, current)) = ready.pop_first() {
        ordered.push(stage_map[&current].clone());
        if let Some(children) = dependents.get(&current) {
            for child in children {
                let deg = in_degree.get_mut(child).expect("registered stage");
                *deg -= 1;
                if *deg == 0 {
                    ready.insert((stage_map[child].kind.order_rank(), child.clone()));
                }
            }
        }
    }

    if ordered.len() != stage_map.len() {
        let cycle_nodes: Vec<String> = in_degree
            .into_iter()
            .filter(|(_, deg)| *deg > 0)
            .map(|(name, _)| name)
            .collect();
        diags.push(
            WorkflowDiagnostic::new(
                WorkflowDiagnosticCode::StageCycle,
                format!(
                    "stage dependency cycle detected in workflow '{wf_name}' among stages: {}",
                    cycle_nodes.join(", ")
                ),
            )
            .with_file(display_file)
            .with_path(format!("/workflows/{wf_name}")),
        );
    }

    ordered
}

fn compile_hook_step(
    val: &SpecValue,
    ctx: &CompileCtx<'_>,
    seen_ids: &mut BTreeSet<String>,
    diags: &mut Vec<WorkflowDiagnostic>,
) -> ProfileHookConfig {
    let obj = val.as_object().expect("validated profileHookStep");
    let id = obj["id"].as_str().expect("validated hook id").to_string();
    if !seen_ids.insert(id.clone()) {
        diags.push(
            WorkflowDiagnostic::new(
                WorkflowDiagnosticCode::SchemaError,
                format!("duplicate verify check id '{id}'"),
            )
            .with_file(ctx.display_file)
            .with_path(format!("{}/id", ctx.path_prefix)),
        );
    }

    let script_ctx = CompileCtx {
        display_file: ctx.display_file,
        path_prefix: format!("{}/script", ctx.path_prefix),
    };
    let script = compile_script_block(&obj["script"], &script_ctx, diags);
    let timeout = obj
        .get("timeout")
        .and_then(SpecValue::as_number)
        .and_then(SpecNumber::to_u64_exact);

    ProfileHookConfig {
        id,
        script,
        timeout,
    }
}

fn compile_script_block(
    val: &SpecValue,
    ctx: &CompileCtx<'_>,
    diags: &mut Vec<WorkflowDiagnostic>,
) -> ConfigScriptConfig {
    let scr_obj = val.as_object().expect("validated configScriptBlock");
    let shell = match scr_obj.get("shell").and_then(SpecValue::as_str) {
        None | Some("bash") => ScriptShell::Bash,
        Some("sh") => ScriptShell::Sh,
        Some("python3") => ScriptShell::Python3,
        _ => unreachable!("validated shell enum"),
    };

    let mut working_dir = None;
    if let Some(wd) = scr_obj.get("workingDir").and_then(SpecValue::as_str) {
        if let Err(msg) = validate_relative_glob(wd, "script workingDir") {
            diags.push(
                WorkflowDiagnostic::new(WorkflowDiagnosticCode::SchemaError, msg)
                    .with_file(ctx.display_file)
                    .with_path(format!("{}/workingDir", ctx.path_prefix)),
            );
        } else {
            working_dir = Some(wd.to_string());
        }
    }

    let mut env = BTreeMap::new();
    if let Some(env_map) = scr_obj.get("env").and_then(SpecValue::as_object) {
        for (env_key, env_val) in env_map {
            let env_path = format!("{}/env/{env_key}", ctx.path_prefix);
            if matches!(env_key.as_str(), "SPECTL_OUTPUT" | "SPECTL_EFFECT_PARAMS") {
                diags.push(
                    WorkflowDiagnostic::new(
                        WorkflowDiagnosticCode::SchemaError,
                        format!("script.env cannot override reserved variable '{env_key}'"),
                    )
                    .with_file(ctx.display_file)
                    .with_path(env_path),
                );
                continue;
            }
            let parsed = parse_string_or_env(env_val);
            if let StringOrEnv::Literal(ref lit) = parsed
                && lit.contains('\0')
            {
                diags.push(
                    WorkflowDiagnostic::new(
                        WorkflowDiagnosticCode::SchemaError,
                        format!("env variable '{env_key}' must not contain NUL bytes"),
                    )
                    .with_file(ctx.display_file)
                    .with_path(env_path),
                );
                continue;
            }
            env.insert(env_key.clone(), parsed);
        }
    }

    let run = scr_obj["run"]
        .as_str()
        .expect("validated script run")
        .to_string();

    ConfigScriptConfig {
        shell,
        working_dir,
        env,
        run,
    }
}

fn parse_string_or_env(val: &SpecValue) -> StringOrEnv {
    match val {
        SpecValue::String(s) => StringOrEnv::Literal(s.clone()),
        SpecValue::Object(map) => {
            StringOrEnv::Env(map["env"].as_str().expect("validated env key").to_string())
        }
        _ => unreachable!("validated stringOrEnv"),
    }
}

pub(crate) fn validate_relative_glob(raw: &str, field_name: &str) -> Result<(), String> {
    let p = Path::new(raw);
    if p.is_absolute()
        || p.components().any(|c| {
            matches!(
                c,
                Component::ParentDir | Component::RootDir | Component::Prefix(_)
            )
        })
    {
        return Err(format!(
            "{field_name} '{raw}' must be a contained relative path without '..'"
        ));
    }
    Ok(())
}
