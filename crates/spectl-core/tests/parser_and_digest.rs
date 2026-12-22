use spectl_core::assertion::{Observation, evaluate_assertion};
use spectl_core::compiler::compile_scenario;
use spectl_core::error::DiagnosticCode;
use spectl_core::jsonpath::JsonPath;
use spectl_core::loader::MAX_DOCUMENT_BYTES;
use spectl_core::model::{
    AssertionOp, CompiledAssertion, HeaderSelection, ObservationSelector, ResponseMode,
    ValueTemplate,
};
use spectl_core::parser::{MAX_NESTING_DEPTH, parse_json_strict, parse_yaml_strict};
use spectl_core::schema::{
    BASELINE_SCHEMA_RAW, CONFIG_SCHEMA_RAW, REPORT_SCHEMA_RAW, SCENARIO_SCHEMA_RAW,
};
use spectl_core::value::{SpecNumber, SpecValue};
use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

#[test]
fn embedded_schemas_stay_in_sync_with_workspace_schemas() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap();
    for (rel, embedded) in [
        ("schemas/v1alpha1/config.schema.json", CONFIG_SCHEMA_RAW),
        ("schemas/v1alpha1/scenario.schema.json", SCENARIO_SCHEMA_RAW),
        ("schemas/v1alpha1/baseline.schema.json", BASELINE_SCHEMA_RAW),
        ("schemas/v1alpha1/report.schema.json", REPORT_SCHEMA_RAW),
    ] {
        let on_disk = fs::read_to_string(root.join(rel)).unwrap();
        assert_eq!(on_disk, embedded, "schema drift detected in {rel}");
    }
}

/// A01: Same normalized YAML (with status shorthand & dot JSONPath) and JSON (with explicit status object & bracket JSONPath)
/// produce the exact same specDigest and equivalent plan.
#[test]
fn a01_yaml_and_json_produce_identical_digest_and_plan() {
    let yaml_doc = r#"
apiVersion: spectl/v1alpha1
kind: Scenario
metadata:
  id: orders.get.basic
  title: Read an existing order
  owner: order-team
rule: Reading an existing order returns HTTP 200 and its status.
steps:
  - id: fetch_order
    request:
      service: order-api
      method: GET
      path: [orders, order-001]
    expect:
      status: 200
      body:
        - {id: state, path: $.status, op: eq, value: PENDING}
"#;

    let json_doc = r#"{
  "kind": "Scenario",
  "apiVersion": "spectl/v1alpha1",
  "rule": "Reading an existing order returns HTTP 200 and its status.",
  "metadata": {
    "owner": "order-team",
    "id": "orders.get.basic",
    "title": "Read an existing order",
    "complexity": 100,
    "tags": []
  },
  "setup": [],
  "teardown": [],
  "steps": [
    {
      "id": "fetch_order",
      "request": {
        "type": "HTTP",
        "service": "order-api",
        "method": "GET",
        "path": ["orders", "order-001"],
        "response": "json"
      },
      "expect": {
        "status": {"id": "status", "op": "eq", "value": 200},
        "body": [
          {"id": "state", "path": "$['status']", "op": "eq", "value": "PENDING"}
        ]
      }
    }
  ]
}"#;

    let v_yaml = parse_yaml_strict(yaml_doc.as_bytes(), MAX_DOCUMENT_BYTES, MAX_NESTING_DEPTH)
        .expect("valid YAML");
    let v_json = parse_json_strict(json_doc.as_bytes(), MAX_DOCUMENT_BYTES, MAX_NESTING_DEPTH)
        .expect("valid JSON");

    let s_yaml = compile_scenario(&v_yaml, "a.yaml").expect("YAML scenario compiles");
    let s_json = compile_scenario(&v_json, "a.json").expect("JSON scenario compiles");

    assert!(s_yaml.digest.starts_with("sha256:"));
    assert_eq!(s_yaml.digest.len(), 7 + 64);
    assert_eq!(s_yaml.digest, s_json.digest);
    assert_eq!(s_yaml.steps, s_json.steps);
}

/// A02: Duplicate key nested in payload; unknown field; extra YAML document; tag/alias/merge; invalid numeric type -> INVALID before network.
#[test]
fn a02_strict_parser_rejects_duplicate_keys_and_forbidden_yaml_features() {
    let dup_json = br#"{"a": 1, "nested": {"x": 1, "x": 2}}"#;
    assert!(parse_json_strict(dup_json, MAX_DOCUMENT_BYTES, MAX_NESTING_DEPTH).is_err());

    let dup_yaml = b"a: 1\nnested:\n  x: 1\n  x: 2\n";
    assert!(parse_yaml_strict(dup_yaml, MAX_DOCUMENT_BYTES, MAX_NESTING_DEPTH).is_err());

    let multi_doc = b"a: 1\n---\nb: 2\n";
    assert!(parse_yaml_strict(multi_doc, MAX_DOCUMENT_BYTES, MAX_NESTING_DEPTH).is_err());

    let anchor_yaml = b"a: &anc 1\nb: *anc\n";
    assert!(parse_yaml_strict(anchor_yaml, MAX_DOCUMENT_BYTES, MAX_NESTING_DEPTH).is_err());

    let tag_yaml = b"a: !custom foo\n";
    assert!(parse_yaml_strict(tag_yaml, MAX_DOCUMENT_BYTES, MAX_NESTING_DEPTH).is_err());

    let merge_yaml = b"a:\n  <<: {x: 1}\n";
    assert!(parse_yaml_strict(merge_yaml, MAX_DOCUMENT_BYTES, MAX_NESTING_DEPTH).is_err());

    for bad in [
        "n: .nan\n".to_string(),
        "n: .inf\n".to_string(),
        "n: -.inf\n".to_string(),
        "n: 0x10\n".to_string(),
        "n: 1e309\n".to_string(),
        format!("n: {}\n", "9".repeat(129)),
    ] {
        assert!(
            parse_yaml_strict(bad.as_bytes(), MAX_DOCUMENT_BYTES, MAX_NESTING_DEPTH).is_err(),
            "should reject: {bad}"
        );
    }

    let unknown_field = r#"
apiVersion: spectl/v1alpha1
kind: Scenario
unknownTopLevel: true
metadata:
  id: orders.bad
  title: Bad
  owner: team
rule: Rule
steps:
  - id: s1
    request: {service: api, method: GET, path: [x]}
    expect: {status: 200}
"#;
    let parsed = parse_yaml_strict(
        unknown_field.as_bytes(),
        MAX_DOCUMENT_BYTES,
        MAX_NESTING_DEPTH,
    )
    .unwrap();
    let errs = compile_scenario(&parsed, "bad.yaml").unwrap_err();
    assert!(errs.iter().any(|d| d.code == DiagnosticCode::SchemaError));
}

/// A07 + RFC 9535 JSONPath: JSON null vs missing; type mismatch; 128-digit decimals; wildcards, negative indices, slices, filters, recursive descent, and header selections.
#[test]
fn a07_exact_value_jsonpath_and_header_assertion_semantics() {
    let body_json = br#"{
        "nullField": null,
        "numInt": 200,
        "numDec": 1.0,
        "bigInt": 9007199254740993,
        "huge128": 12345678901234567890123456789012345678901234567890,
        "arr": [10, 20, 30, 40],
        "obj": {"a": 1, "b": 2},
        "kebab-key": "kebab-ok",
        "items": [
            {"sku": "A1", "price": 9.5, "active": true},
            {"sku": "B2", "price": 25.0, "active": false},
            {"sku": "C3", "price": 40.0, "active": true}
        ]
    }"#;
    let body = parse_json_strict(body_json, MAX_DOCUMENT_BYTES, MAX_NESTING_DEPTH).unwrap();
    let mut headers = BTreeMap::new();
    headers.insert(
        "location".to_string(),
        vec![Some("https://www.aftership.com/track".to_string())],
    );
    headers.insert(
        "x-multi".to_string(),
        vec![Some("first".to_string()), Some("second".to_string())],
    );
    let obs = Observation {
        status: 200,
        headers,
        body_kind: ResponseMode::Json,
        body,
        duration: 5,
    };

    let eq = |value: SpecValue| AssertionOp::Eq(ValueTemplate::Literal(value));
    let check_body = |jp: &str, op: AssertionOp| -> bool {
        let a = CompiledAssertion {
            id: "test".to_string(),
            selector: ObservationSelector::Body {
                path: JsonPath::compile(jp).unwrap(),
            },
            op,
        };
        evaluate_assertion(&obs, &a, &BTreeMap::new())
            .unwrap()
            .passed
    };

    let check_hdr = |name: &str, selection: HeaderSelection, op: AssertionOp| -> bool {
        let a = CompiledAssertion {
            id: "hdr".to_string(),
            selector: ObservationSelector::Header {
                name: name.to_string(),
                selection,
            },
            op,
        };
        evaluate_assertion(&obs, &a, &BTreeMap::new())
            .unwrap()
            .passed
    };

    // Header assertions (first, indexed, all, missing)
    assert!(check_hdr(
        "location",
        HeaderSelection::First,
        eq(SpecValue::String(
            "https://www.aftership.com/track".to_string()
        ))
    ));
    assert!(check_hdr(
        "x-multi",
        HeaderSelection::Index(1),
        eq(SpecValue::String("second".to_string()))
    ));
    assert!(check_hdr(
        "x-multi",
        HeaderSelection::All,
        AssertionOp::Length(2, SpecNumber::from_u64(2))
    ));
    assert!(check_hdr(
        "x-missing",
        HeaderSelection::First,
        AssertionOp::NotExists
    ));

    // Null vs missing & exact numbers
    assert!(!check_body("$.missingField", eq(SpecValue::Null)));
    assert!(!check_body(
        "$.missingField",
        AssertionOp::Neq(ValueTemplate::Literal(SpecValue::Number(
            SpecNumber::from_u64(5)
        )))
    ));
    assert!(check_body("$.nullField", AssertionOp::Exists));
    assert!(check_body("$.nullField", eq(SpecValue::Null)));
    assert!(!check_body("$.nullField", AssertionOp::NotExists));
    assert!(check_body("$.missingField", AssertionOp::NotExists));

    assert!(!check_body(
        "$.numInt",
        eq(SpecValue::String("200".to_string()))
    ));
    assert!(check_body(
        "$.numDec",
        eq(SpecValue::Number(SpecNumber::parse_strict("1").unwrap()))
    ));
    assert!(!check_body(
        "$.bigInt",
        eq(SpecValue::Number(
            SpecNumber::parse_strict("9007199254740992").unwrap()
        ))
    ));
    assert!(check_body(
        "$.bigInt",
        eq(SpecValue::Number(
            SpecNumber::parse_strict("9007199254740993").unwrap()
        ))
    ));
    assert!(check_body(
        "$.huge128",
        AssertionOp::Gt(
            SpecNumber::parse_strict("12345678901234567890123456789012345678901234567889").unwrap()
        )
    ));

    // Bracketed key, negative index, slice, wildcard, filter, recursive descent
    assert!(check_body(
        "$['kebab-key']",
        eq(SpecValue::String("kebab-ok".to_string()))
    ));
    assert!(check_body(
        "$.arr[-1]",
        eq(SpecValue::Number(SpecNumber::from_u64(40)))
    ));
    let slice_exp = parse_json_strict(b"[20, 30]", 1024, 10).unwrap();
    assert!(check_body("$.arr[1:3]", eq(slice_exp)));

    let active_skus = parse_json_strict(br#"["A1", "C3"]"#, 1024, 10).unwrap();
    assert!(check_body(
        "$.items[?@.active == true].sku",
        eq(active_skus)
    ));
    assert!(check_body(
        "$.items[?@.price >= 25 && @.active == true].sku",
        AssertionOp::Contains(ValueTemplate::Literal(SpecValue::String("C3".to_string())))
    ));
    assert!(check_body(
        "$..sku",
        AssertionOp::Length(3, SpecNumber::from_u64(3))
    ));

    let rev_arr = parse_json_strict(b"[40, 30, 20, 10]", 1024, 10).unwrap();
    assert!(!check_body("$.arr", eq(rev_arr)));

    let rev_obj = parse_json_strict(br#"{"b": 2, "a": 1}"#, 1024, 10).unwrap();
    assert!(check_body("$.obj", eq(rev_obj)));
}
