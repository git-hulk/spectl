use crate::compiler::validate_relative_glob;
use crate::error::{WorkflowDiagnostic, WorkflowDiagnosticCode};
use crate::glob::patterns_can_overlap;
use crate::model::{CompiledWorkflow, StageKind};
use crate::schema::{WorkflowSchemaKind, validate_workflow_schema};
use serde::{Deserialize, Serialize};
use spectl_core::value::{SpecNumber, SpecValue};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FlowDesign {
    pub summary: String,
    pub contracts: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub assumptions: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ShardPlan {
    pub id: String,
    #[serde(default)]
    pub requires: Vec<String>,
    pub role: String,
    #[serde(default)]
    pub review_roles: Vec<String>,
    pub title: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub commit_subject: Option<String>,
    pub owned_paths: Vec<String>,
    #[serde(default)]
    pub spec_ids: Vec<String>,
    #[serde(default)]
    pub spec_tags: Vec<String>,
    pub design_notes: String,
    pub acceptance_criteria: Vec<String>,
    #[serde(default)]
    pub allow_protected: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_rounds: Option<usize>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompiledFlowPlan {
    pub goal: String,
    pub design: FlowDesign,
    pub waves: Vec<Vec<ShardPlan>>,
}

pub struct PlanValidationContext<'a> {
    pub workflow: &'a CompiledWorkflow,
    pub known_spec_ids: Option<&'a BTreeSet<String>>,
    pub allow_protected_plan: bool,
    pub display_source: &'a str,
}

/// Statically validate a `FlowPlan` document, partition shards into topological waves,
/// and enforce disjoint `ownedPaths` across concurrent shards in every wave.
pub fn compile_flow_plan(
    val: &SpecValue,
    ctx: &PlanValidationContext<'_>,
) -> Result<CompiledFlowPlan, Vec<WorkflowDiagnostic>> {
    validate_workflow_schema(WorkflowSchemaKind::FlowPlan, val, ctx.display_source)?;
    let obj = val.as_object().expect("validated FlowPlan object");
    let mut diags = Vec::new();

    let goal = obj["goal"].as_str().expect("validated string").to_string();
    let design_obj = obj["design"].as_object().expect("validated design");
    let design = FlowDesign {
        summary: design_obj["summary"]
            .as_str()
            .expect("validated string")
            .to_string(),
        contracts: parse_string_vec(design_obj.get("contracts")),
        assumptions: parse_string_vec(design_obj.get("assumptions")),
    };

    let implement_roles = collect_stage_role_names(ctx.workflow, StageKind::Implement);
    let review_roles = collect_stage_role_names(ctx.workflow, StageKind::Review);

    let shards_arr = obj["shards"].as_array().expect("validated shards array");
    let mut shards_by_id: BTreeMap<String, ShardPlan> = BTreeMap::new();
    let mut shard_order = Vec::with_capacity(shards_arr.len());

    for (idx, item) in shards_arr.iter().enumerate() {
        let s_obj = item.as_object().expect("validated shardPlan");
        let path_prefix = format!("/shards/{idx}");
        let id = s_obj["id"].as_str().expect("validated id").to_string();

        if shards_by_id.contains_key(&id) {
            diags.push(
                WorkflowDiagnostic::new(
                    WorkflowDiagnosticCode::SchemaError,
                    format!("duplicate shard id '{id}' in FlowPlan"),
                )
                .with_file(ctx.display_source)
                .with_path(format!("{path_prefix}/id")),
            );
            continue;
        }

        let role = s_obj["role"].as_str().expect("validated role").to_string();
        if !implement_roles.contains(&role) {
            diags.push(
                WorkflowDiagnostic::new(
                    WorkflowDiagnosticCode::UnknownRole,
                    format!(
                        "shard '{id}' assigns role '{role}', which is not declared in workflow '{}' implement stage",
                        ctx.workflow.name
                    ),
                )
                .with_file(ctx.display_source)
                .with_path(format!("{path_prefix}/role")),
            );
        }

        let shard_review_roles = parse_string_vec(s_obj.get("reviewRoles"));
        for (r_idx, r_name) in shard_review_roles.iter().enumerate() {
            if !review_roles.contains(r_name) {
                diags.push(
                    WorkflowDiagnostic::new(
                        WorkflowDiagnosticCode::UnknownRole,
                        format!(
                            "shard '{id}' references reviewRole '{r_name}', which is not declared in workflow '{}' review stage",
                            ctx.workflow.name
                        ),
                    )
                    .with_file(ctx.display_source)
                    .with_path(format!("{path_prefix}/reviewRoles/{r_idx}")),
                );
            }
        }

        let owned_paths = parse_string_vec(s_obj.get("ownedPaths"));
        for (p_idx, pat) in owned_paths.iter().enumerate() {
            if let Err(msg) = validate_relative_glob(pat, "ownedPaths") {
                diags.push(
                    WorkflowDiagnostic::new(WorkflowDiagnosticCode::SchemaError, msg)
                        .with_file(ctx.display_source)
                        .with_path(format!("{path_prefix}/ownedPaths/{p_idx}")),
                );
            }
        }

        let spec_ids = parse_string_vec(s_obj.get("specIds"));
        for (sp_idx, spec_id) in spec_ids.iter().enumerate() {
            match ctx.known_spec_ids {
                Some(known) if !known.contains(spec_id) => {
                    diags.push(
                        WorkflowDiagnostic::new(
                            WorkflowDiagnosticCode::SchemaError,
                            format!("shard '{id}' references unknown Scenario id '{spec_id}'"),
                        )
                        .with_file(ctx.display_source)
                        .with_path(format!("{path_prefix}/specIds/{sp_idx}")),
                    );
                }
                None => {
                    diags.push(
                        WorkflowDiagnostic::new(
                            WorkflowDiagnosticCode::SchemaError,
                            format!(
                                "shard '{id}' declares specIds ('{spec_id}'), but no spectl.config.yaml project is loaded"
                            ),
                        )
                        .with_file(ctx.display_source)
                        .with_path(format!("{path_prefix}/specIds/{sp_idx}")),
                    );
                }
                Some(_) => {}
            }
        }

        let allow_protected = s_obj
            .get("allowProtected")
            .and_then(SpecValue::as_bool)
            .unwrap_or(false);
        if allow_protected && !ctx.allow_protected_plan {
            diags.push(
                WorkflowDiagnostic::new(
                    WorkflowDiagnosticCode::GuardrailViolation,
                    format!(
                        "shard '{id}' requests allowProtected: true, which is forbidden without --allow-protected-plan"
                    ),
                )
                .with_file(ctx.display_source)
                .with_path(format!("{path_prefix}/allowProtected")),
            );
        }

        let mut requires = Vec::new();
        let mut seen_reqs = BTreeSet::new();
        for (req_idx, req) in parse_string_vec(s_obj.get("requires"))
            .into_iter()
            .enumerate()
        {
            if !seen_reqs.insert(req.clone()) {
                diags.push(
                    WorkflowDiagnostic::new(
                        WorkflowDiagnosticCode::SchemaError,
                        format!("duplicate dependency '{req}' in shard '{id}' requires"),
                    )
                    .with_file(ctx.display_source)
                    .with_path(format!("{path_prefix}/requires/{req_idx}")),
                );
                continue;
            }
            requires.push(req);
        }

        let shard = ShardPlan {
            id: id.clone(),
            requires,
            role,
            review_roles: shard_review_roles,
            title: s_obj["title"]
                .as_str()
                .expect("validated string")
                .to_string(),
            commit_subject: s_obj
                .get("commitSubject")
                .and_then(SpecValue::as_str)
                .map(str::to_string),
            owned_paths,
            spec_ids,
            spec_tags: parse_string_vec(s_obj.get("specTags")),
            design_notes: s_obj["designNotes"]
                .as_str()
                .expect("validated string")
                .to_string(),
            acceptance_criteria: parse_string_vec(s_obj.get("acceptanceCriteria")),
            allow_protected,
            max_rounds: s_obj
                .get("maxRounds")
                .and_then(SpecValue::as_number)
                .and_then(SpecNumber::to_u64_exact)
                .map(|n| n as usize),
        };

        shard_order.push(id.clone());
        shards_by_id.insert(id, shard);
    }

    let waves =
        partition_shards_into_waves(&shard_order, &shards_by_id, ctx.display_source, &mut diags);
    check_wave_path_disjointness(&waves, ctx.display_source, &mut diags);

    if !diags.is_empty() {
        return Err(diags);
    }

    Ok(CompiledFlowPlan {
        goal,
        design,
        waves,
    })
}

fn collect_stage_role_names(wf: &CompiledWorkflow, kind: StageKind) -> BTreeSet<String> {
    wf.stages
        .iter()
        .filter(|st| st.kind == kind)
        .flat_map(|st| st.roles.iter().map(|r| r.name.clone()))
        .collect()
}

fn parse_string_vec(opt_val: Option<&SpecValue>) -> Vec<String> {
    opt_val
        .and_then(SpecValue::as_array)
        .map(|arr| {
            arr.iter()
                .map(|v| v.as_str().expect("validated string").to_string())
                .collect()
        })
        .unwrap_or_default()
}

fn partition_shards_into_waves(
    shard_order: &[String],
    shards_by_id: &BTreeMap<String, ShardPlan>,
    display_source: &str,
    diags: &mut Vec<WorkflowDiagnostic>,
) -> Vec<Vec<ShardPlan>> {
    let mut in_degree: BTreeMap<String, usize> = BTreeMap::new();
    let mut dependents: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut order_index: BTreeMap<String, usize> = BTreeMap::new();
    let mut has_invalid_req = false;

    for (idx, id) in shard_order.iter().enumerate() {
        order_index.insert(id.clone(), idx);
        in_degree.insert(id.clone(), 0);
    }

    for id in shard_order {
        let shard = &shards_by_id[id];
        for req in &shard.requires {
            if req == id {
                diags.push(
                    WorkflowDiagnostic::new(
                        WorkflowDiagnosticCode::StageCycle,
                        format!("shard '{id}' cannot require itself"),
                    )
                    .with_file(display_source),
                );
                has_invalid_req = true;
                continue;
            }
            if !shards_by_id.contains_key(req) {
                diags.push(
                    WorkflowDiagnostic::new(
                        WorkflowDiagnosticCode::SchemaError,
                        format!("shard '{id}' requires undefined shard '{req}'"),
                    )
                    .with_file(display_source),
                );
                has_invalid_req = true;
                continue;
            }
            *in_degree.get_mut(id).expect("registered shard") += 1;
            dependents.entry(req.clone()).or_default().push(id.clone());
        }
    }

    if has_invalid_req {
        return Vec::new();
    }

    let mut waves = Vec::new();
    let mut placed = 0usize;
    let mut current_ready: Vec<String> = shard_order
        .iter()
        .filter(|id| in_degree[*id] == 0)
        .cloned()
        .collect();

    while !current_ready.is_empty() {
        current_ready.sort_by_key(|id| order_index[id]);
        let mut next_ready = Vec::new();
        let mut wave_shards = Vec::with_capacity(current_ready.len());

        for id in &current_ready {
            placed += 1;
            wave_shards.push(shards_by_id[id].clone());
            if let Some(children) = dependents.get(id) {
                for child in children {
                    let deg = in_degree.get_mut(child).expect("registered child");
                    *deg -= 1;
                    if *deg == 0 {
                        next_ready.push(child.clone());
                    }
                }
            }
        }

        waves.push(wave_shards);
        current_ready = next_ready;
    }

    if placed != shard_order.len() {
        let cycle_ids: Vec<String> = shard_order
            .iter()
            .filter(|id| in_degree[*id] > 0)
            .cloned()
            .collect();
        diags.push(
            WorkflowDiagnostic::new(
                WorkflowDiagnosticCode::StageCycle,
                format!(
                    "shard dependency cycle detected in FlowPlan among shards: {}",
                    cycle_ids.join(", ")
                ),
            )
            .with_file(display_source),
        );
    }

    waves
}

fn check_wave_path_disjointness(
    waves: &[Vec<ShardPlan>],
    display_source: &str,
    diags: &mut Vec<WorkflowDiagnostic>,
) {
    for (wave_idx, wave) in waves.iter().enumerate() {
        for i in 0..wave.len() {
            for j in (i + 1)..wave.len() {
                if let Some((pat_a, pat_b)) =
                    find_overlapping_pair(&wave[i].owned_paths, &wave[j].owned_paths)
                {
                    diags.push(
                        WorkflowDiagnostic::new(
                            WorkflowDiagnosticCode::PlanOverlap,
                            format!(
                                "concurrent shards '{}' and '{}' in wave {} have overlapping ownedPaths ('{pat_a}' vs '{pat_b}'); declare 'requires' ordering or narrow ownedPaths",
                                wave[i].id,
                                wave[j].id,
                                wave_idx + 1
                            ),
                        )
                        .with_file(display_source),
                    );
                }
            }
        }
    }
}

fn find_overlapping_pair<'a>(
    paths_a: &'a [String],
    paths_b: &'a [String],
) -> Option<(&'a str, &'a str)> {
    for a in paths_a {
        for b in paths_b {
            if patterns_can_overlap(a, b) {
                return Some((a, b));
            }
        }
    }
    None
}
