use super::host_sar_processing_tests::host_activity_dashboards;
use serde_json::Value;
use std::collections::{BTreeSet, HashMap};
use std::fs;
use std::path::Path;

fn template_dataset(file_name: &str) -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("assets/elasticsearch/index_templates")
        .join(file_name);
    let content = fs::read_to_string(&path).unwrap_or_else(|err| panic!("read {}: {}", path.display(), err));
    let template: Value =
        serde_json::from_str(&content).unwrap_or_else(|err| panic!("parse {}: {}", path.display(), err));

    template["template"]["mappings"]["properties"]["data_stream"]["properties"]["dataset"]["value"]
        .as_str()
        .unwrap_or_else(|| panic!("{} missing data_stream.dataset.value", path.display()))
        .to_string()
}

fn template_dataset_mapping(file_name: &str) -> Value {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("assets/elasticsearch/index_templates")
        .join(file_name);
    let content = fs::read_to_string(&path).unwrap_or_else(|err| panic!("read {}: {}", path.display(), err));
    let template: Value =
        serde_json::from_str(&content).unwrap_or_else(|err| panic!("parse {}: {}", path.display(), err));

    template["template"]["mappings"]["properties"]["data_stream"]["properties"]["dataset"].clone()
}

pub(crate) fn index_template(file_name: &str) -> Value {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("assets/elasticsearch/index_templates")
        .join(file_name);
    let content = fs::read_to_string(&path).unwrap_or_else(|err| panic!("read {}: {}", path.display(), err));
    serde_json::from_str(&content).unwrap_or_else(|err| panic!("parse {}: {}", path.display(), err))
}

pub(crate) fn component_template(file_name: &str) -> Value {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("assets/elasticsearch/component_templates")
        .join(file_name);
    let content = fs::read_to_string(&path).unwrap_or_else(|err| panic!("read {}: {}", path.display(), err));
    serde_json::from_str(&content).unwrap_or_else(|err| panic!("parse {}: {}", path.display(), err))
}

fn diagnostic_properties(template: &Value) -> &Value {
    &template["template"]["mappings"]["properties"]["diagnostic"]["properties"]
}

fn collect_rs_files(root: &Path, files: &mut Vec<std::path::PathBuf>) {
    for entry in fs::read_dir(root).unwrap_or_else(|err| panic!("read dir {}: {}", root.display(), err)) {
        let entry = entry.expect("read directory entry");
        let path = entry.path();
        if path.is_dir() {
            collect_rs_files(&path, files);
        } else if path.extension().and_then(|ext| ext.to_str()) == Some("rs") {
            files.push(path);
        }
    }
}

fn emitted_output_streams() -> BTreeSet<String> {
    let mut files = Vec::new();
    for root in ["crates/esdiag-core/src/processor", "crates/esdiag-core/src/exporter"] {
        collect_rs_files(&Path::new(env!("CARGO_MANIFEST_DIR")).join(root), &mut files);
    }

    let stream_re =
        regex::Regex::new(r#""((?:metrics|settings|logs|health)-[A-Za-z0-9_.]+-esdiag)""#).expect("stream regex");
    let mut streams = BTreeSet::new();
    for path in files {
        let content = fs::read_to_string(&path).unwrap_or_else(|err| panic!("read {}: {}", path.display(), err));
        for capture in stream_re.captures_iter(&content) {
            let stream = capture[1].to_string();
            // Metadata builders use this as a placeholder before processors set
            // their real destination stream; it is never emitted as output.
            if stream != "metrics-default-esdiag" {
                streams.insert(stream);
            }
        }
    }
    streams
}

fn index_template_patterns() -> BTreeSet<String> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("assets/elasticsearch/index_templates");
    let mut patterns = BTreeSet::new();
    for entry in fs::read_dir(&root).unwrap_or_else(|err| panic!("read dir {}: {}", root.display(), err)) {
        let path = entry.expect("read directory entry").path();
        if path.extension().and_then(|ext| ext.to_str()) != Some("json") {
            continue;
        }
        let content = fs::read_to_string(&path).unwrap_or_else(|err| panic!("read {}: {}", path.display(), err));
        let template: Value =
            serde_json::from_str(&content).unwrap_or_else(|err| panic!("parse {}: {}", path.display(), err));
        let Some(index_patterns) = template["index_patterns"].as_array() else {
            panic!("{} missing index_patterns", path.display());
        };
        for pattern in index_patterns {
            patterns.insert(
                pattern
                    .as_str()
                    .unwrap_or_else(|| panic!("{} has non-string index pattern", path.display()))
                    .to_string(),
            );
        }
    }
    patterns
}

fn wildcard_matches(pattern: &str, stream: &str) -> bool {
    let Some((first, rest)) = pattern.split_once('*') else {
        return pattern == stream;
    };
    if !stream.starts_with(first) {
        return false;
    }

    let mut remaining = &stream[first.len()..];
    let mut parts = rest.split('*').peekable();
    while let Some(part) = parts.next() {
        if part.is_empty() {
            continue;
        }
        let Some(index) = remaining.find(part) else {
            return false;
        };
        remaining = &remaining[index + part.len()..];
        if parts.peek().is_none() && !pattern.ends_with('*') {
            return remaining.is_empty();
        }
    }
    pattern.ends_with('*') || remaining.is_empty()
}

fn stream_template_drift(streams: &BTreeSet<String>, patterns: &BTreeSet<String>) -> Vec<String> {
    let mut drift = Vec::new();
    for stream in streams {
        if !patterns.iter().any(|pattern| wildcard_matches(pattern, stream)) {
            drift.push(format!("stream {stream} has no matching index template"));
        }
    }
    for pattern in patterns {
        if !streams.iter().any(|stream| wildcard_matches(pattern, stream)) {
            drift.push(format!("index template pattern {pattern} matches no emitted stream"));
        }
    }
    drift
}

#[test]
fn node_derived_metrics_templates_use_matching_dataset_constants() {
    let templates = [
        ("metrics-node.transport.actions.json", "node.transport.actions"),
        ("metrics-node.http.clients.json", "node.http.clients"),
        (
            "metrics-node.discovery.cluster_applier.json",
            "node.discovery.cluster_applier",
        ),
        (
            "metrics-node.discovery.cluster_adaptive.json",
            "node.discovery.cluster_adaptive",
        ),
    ];

    for (file_name, expected_dataset) in templates {
        assert_eq!(template_dataset(file_name), expected_dataset);
    }
}

#[test]
fn logstash_templates_allow_concrete_logstash_datasets() {
    for file_name in ["settings-logstash.json", "metrics-logstash.json"] {
        let dataset = template_dataset_mapping(file_name);
        assert_eq!(dataset["type"].as_str(), Some("constant_keyword"));
        assert!(
            dataset.get("value").is_none(),
            "{file_name} must not pin all logstash sub-streams to data_stream.dataset=logstash"
        );
    }
}

#[test]
fn metadata_templates_accept_both_writer_generations() {
    let templates = [
        diagnostic_properties(&component_template("esdiag@metadata.json")).clone(),
        diagnostic_properties(&component_template("esdiag@ls-metadata.json")).clone(),
        diagnostic_properties(&component_template("esdiag@ece-metadata.json")).clone(),
        diagnostic_properties(&component_template("esdiag@eck-metadata.json")).clone(),
        diagnostic_properties(&index_template("metrics-diagnostic.json")).clone(),
    ];
    for properties in templates {
        for (current, legacy) in [("application", "product"), ("platform", "orchestration")] {
            for (from, to) in [(current, legacy), (legacy, current)] {
                assert_eq!(properties[from]["type"], "keyword", "{from} must accept writes");
                assert_eq!(properties[from]["copy_to"], format!("diagnostic.{to}"));
            }
        }
    }
}

/// Every provenance name a shipped saved object references, paired with the
/// object's path under the saved-objects directory so a failure names the file
/// to fix.
fn saved_object_provenance_usage() -> Vec<(String, String)> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("assets/kibana/esdiag/objects");
    let mut files = Vec::new();
    collect_json_files(&root, &mut files);

    let field_re = regex::Regex::new(r"diagnostic\.(product|application|orchestration|platform)").expect("field regex");
    let mut usage = Vec::new();
    for path in files {
        let content = fs::read_to_string(&path).unwrap_or_else(|err| panic!("read {}: {}", path.display(), err));
        let label = path
            .strip_prefix(&root)
            .unwrap_or(&path)
            .to_string_lossy()
            .replace('\\', "/");
        for capture in field_re.captures_iter(&content) {
            usage.push((label.clone(), capture[1].to_string()));
        }
    }
    usage
}

fn collect_json_files(root: &Path, files: &mut Vec<std::path::PathBuf>) {
    for entry in fs::read_dir(root).unwrap_or_else(|err| panic!("read dir {}: {}", root.display(), err)) {
        let path = entry.expect("read directory entry").path();
        if path.is_dir() {
            collect_json_files(&path, files);
        } else if path.extension().and_then(|ext| ext.to_str()) == Some("json") {
            files.push(path);
        }
    }
}

/// The index pattern each shipped data view resolves against.
fn saved_data_view_patterns() -> Vec<(String, String)> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("assets/kibana/esdiag/objects/index-pattern");
    let mut patterns = Vec::new();
    for entry in fs::read_dir(&root).unwrap_or_else(|err| panic!("read dir {}: {}", root.display(), err)) {
        let path = entry.expect("read directory entry").path();
        if path.extension().and_then(|ext| ext.to_str()) != Some("json") {
            continue;
        }
        let content = fs::read_to_string(&path).unwrap_or_else(|err| panic!("read {}: {}", path.display(), err));
        let object: Value =
            serde_json::from_str(&content).unwrap_or_else(|err| panic!("parse {}: {}", path.display(), err));
        let title = object["attributes"]["title"]
            .as_str()
            .unwrap_or_else(|| panic!("{} missing attributes.title", path.display()))
            .to_string();
        patterns.push((
            path.file_name().expect("file name").to_string_lossy().to_string(),
            title,
        ));
    }
    patterns
}

/// The dashboard layer used to be unverifiable, so ADR-0015 left it to review
/// discipline. The saved objects now live in the repository, so the convention is
/// checkable: a title that does not pin `-esdiag` also matches indices ESDiag does
/// not own.
#[test]
fn shipped_data_views_follow_the_stream_naming_contract() {
    let convention = regex::Regex::new(r"^(metrics|settings|logs|health)-[A-Za-z0-9_]+(?:\.[A-Za-z0-9_]+)*-esdiag\*?$")
        .expect("data view convention regex");

    let offenders: Vec<String> = saved_data_view_patterns()
        .into_iter()
        .filter(|(_, title)| !convention.is_match(title))
        .map(|(file, title)| format!("{file} queries {title}"))
        .collect();

    assert!(
        offenders.is_empty(),
        "data view titles must name a `{{class}}-{{subtype}}-esdiag` stream:\n{}",
        offenders.join("\n")
    );
}

/// Keep legacy fields searchable while shipped saved objects still use them.
#[test]
fn shipped_saved_objects_only_query_provenance_names_the_templates_define() {
    let properties = diagnostic_properties(&component_template("esdiag@metadata.json")).clone();
    let usage = saved_object_provenance_usage();

    for (object, field) in &usage {
        assert!(
            properties.get(field).is_some(),
            "{object} queries diagnostic.{field}, which no template defines"
        );
    }

    let legacy_names = ["product", "orchestration"];
    let still_legacy: BTreeSet<&str> = usage
        .iter()
        .filter(|(_, field)| legacy_names.contains(&field.as_str()))
        .map(|(_, field)| field.as_str())
        .collect();
    for legacy in legacy_names {
        let field_installed = properties.get(legacy).is_some();
        assert!(
            !still_legacy.contains(legacy) || field_installed,
            "saved objects still query diagnostic.{legacy}, so its field must stay installed"
        );
    }
}

#[test]
fn emitted_output_streams_and_index_templates_stay_in_sync() {
    let streams = emitted_output_streams();
    let patterns = index_template_patterns();
    let convention = regex::Regex::new(r"^(metrics|settings|logs|health)-[A-Za-z0-9_]+(?:\.[A-Za-z0-9_]+)*-esdiag$")
        .expect("stream convention regex");

    for stream in &streams {
        assert!(
            convention.is_match(stream),
            "{stream} does not follow the ESDiag stream naming contract"
        );
    }

    let drift = stream_template_drift(&streams, &patterns);
    assert!(
        drift.is_empty(),
        "processor/template data-stream drift:\n{}",
        drift.join("\n")
    );
}

#[test]
fn kibana_metrics_template_maps_dashboard_metadata_and_keeps_payload_dynamic() {
    let template = index_template("metrics-kibana.json");
    let mappings = &template["template"]["mappings"];
    let properties = &mappings["properties"];
    let diagnostic = component_template("esdiag@metadata.json");

    assert_eq!(mappings["dynamic"], true);
    assert_eq!(properties["@timestamp"]["type"], "date");
    assert_eq!(
        properties["data_stream"]["properties"]["dataset"]["type"],
        "constant_keyword"
    );
    assert_eq!(properties["data_stream"]["properties"]["type"]["value"], "metrics");
    assert_eq!(properties["node"]["properties"]["id"]["type"], "keyword");
    assert_eq!(properties["node"]["properties"]["name"]["type"], "keyword");
    assert_eq!(
        properties["node"]["properties"]["version"]["properties"]["number"]["type"],
        "version"
    );
    assert_eq!(diagnostic_properties(&diagnostic)["version"]["type"], "keyword");

    let explicitly_mapped: BTreeSet<&str> = properties
        .as_object()
        .expect("Kibana template properties")
        .keys()
        .map(String::as_str)
        .collect();
    assert_eq!(explicitly_mapped, BTreeSet::from(["@timestamp", "data_stream", "node"]));
    assert!(
        template["composed_of"]
            .as_array()
            .expect("composed_of")
            .iter()
            .any(|component| component == "esdiag@mappings"),
        "version-dependent Kibana payloads must use the shared dynamic mappings"
    );
}

/// Kibana dashboard fields stay chartable: explicit properties must override the
/// shared `skip_histograms` dynamic template, and every Kibana template that
/// outranks `metrics-kibana.json` must keep its streams' metadata mappings.
#[test]
fn kibana_dashboard_templates_keep_dashboard_fields_aggregatable() {
    let base = index_template("metrics-kibana.json");
    let percentiles = &base["template"]["mappings"]["properties"]["node"]["properties"]["process"]["properties"]["event_loop_delay_histogram"]
        ["properties"]["percentiles"]["properties"];
    for percentile in ["50", "95", "99"] {
        assert_eq!(percentiles[percentile]["type"], "double", "event loop p{percentile}");
    }

    for (file_name, streams) in [
        (
            "metrics-kibana.task_manager.json",
            &[
                "metrics-kibana.task_manager-esdiag",
                "metrics-kibana.task_manager.task_type-esdiag",
            ][..],
        ),
        ("metrics-kibana.status.json", &["metrics-kibana.status-esdiag"][..]),
    ] {
        let template = index_template(file_name);
        assert!(
            template["priority"].as_u64() > base["priority"].as_u64(),
            "{file_name} priority"
        );
        assert_eq!(template["composed_of"], base["composed_of"], "{file_name} components");
        let pattern = template["index_patterns"][0].as_str().expect("index pattern");
        for stream in streams {
            assert!(wildcard_matches(pattern, stream), "{file_name} must match {stream}");
        }
        let properties = &template["template"]["mappings"]["properties"];
        for field in ["@timestamp", "data_stream"] {
            assert_eq!(
                properties[field], base["template"]["mappings"]["properties"][field],
                "{file_name} {field}"
            );
        }
        assert_eq!(
            properties["node"]["properties"]["name"]["type"], "keyword",
            "{file_name} node.name"
        );
    }
}

#[test]
fn stream_template_drift_check_reports_injected_drift() {
    let streams = BTreeSet::from(["metrics-node-esdiag".to_string(), "metrics-missing-esdiag".to_string()]);
    let patterns = BTreeSet::from([
        "metrics-node-esdiag*".to_string(),
        "settings-orphan-esdiag*".to_string(),
    ]);

    let drift = stream_template_drift(&streams, &patterns);
    assert!(
        drift
            .iter()
            .any(|message| message == "stream metrics-missing-esdiag has no matching index template")
    );
    assert!(
        drift
            .iter()
            .any(|message| message == "index template pattern settings-orphan-esdiag* matches no emitted stream")
    );
}

/// Dotted paths of every explicitly mapped leaf field.
pub(crate) fn mapped_fields(properties: &Value, prefix: &str, fields: &mut HashMap<String, String>) {
    for (name, mapping) in properties.as_object().expect("mapping properties") {
        let path = format!("{prefix}{name}");
        match mapping.get("properties") {
            Some(children) => mapped_fields(children, &format!("{path}."), fields),
            None => {
                let kind = mapping["type"].as_str().unwrap_or("object").to_string();
                fields.insert(path, kind);
            }
        }
    }
}

const RESERVED_DYNAMIC_PATTERNS: [&str; 8] = [
    "*_time",
    "*time_string",
    "*size",
    "*_memory",
    "*histogram",
    "*timestamp",
    "*date_millis",
    "*unsafe*",
];

#[test]
fn host_sar_template_is_host_scoped_and_owns_its_stream() {
    let template = index_template("metrics-host.sar.json");
    let stream = "metrics-host.sar-esdiag";

    assert_eq!(template_dataset("metrics-host.sar.json"), "host.sar");
    assert_eq!(template["priority"], 300);
    assert_eq!(
        template["template"]["settings"]["index.mapping.total_fields.limit"],
        1500
    );
    let components: Vec<&str> = template["composed_of"]
        .as_array()
        .expect("composed_of")
        .iter()
        .filter_map(Value::as_str)
        .collect();
    assert!(components.contains(&"esdiag@host"));
    assert!(!components.contains(&"esdiag@node"), "SAR documents are host-scoped");

    let matching: Vec<String> = index_template_patterns()
        .into_iter()
        .filter(|pattern| wildcard_matches(pattern, stream))
        .collect();
    assert_eq!(
        matching,
        ["metrics-host.sar-esdiag*"],
        "exactly one template owns {stream}"
    );

    let mut fields = HashMap::new();
    mapped_fields(&template["template"]["mappings"]["properties"], "", &mut fields);
    mapped_fields(
        &component_template("esdiag@host.json")["template"]["mappings"]["properties"],
        "",
        &mut fields,
    );
    for field in fields.keys() {
        let leaf = field.rsplit('.').next().unwrap_or(field);
        for pattern in RESERVED_DYNAMIC_PATTERNS {
            assert!(
                !wildcard_matches(pattern, field) && !wildcard_matches(pattern, leaf),
                "{field} matches reserved dynamic template {pattern}"
            );
        }
    }
    for field in [
        "sar.metricset",
        "sar.cpu.id",
        "sar.io.device",
        "sar.io.device_class",
        "sar.network.interface",
    ] {
        assert_eq!(fields.get(field).map(String::as_str), Some("keyword"), "{field}");
    }

    // Lens reports an unmapped field as a panel error rather than an empty
    // chart, and a bundle may lack any SAR section. A dynamically mapped
    // field can also land as the wrong type for its chart.
    mapped_fields(
        &component_template("esdiag@metadata.json")["template"]["mappings"]["properties"],
        "",
        &mut fields,
    );
    let mapped_as = |field: &str| {
        fields
            .get(field)
            .map(String::as_str)
            .unwrap_or_else(|| panic!("dashboard field {field} has no explicit mapping"))
    };
    for (name, dashboard) in host_activity_dashboards() {
        let attributes = &dashboard["attributes"];
        let columns = attributes["panelsJSON"]
            .as_array()
            .expect("panels")
            .iter()
            .filter(|panel| panel["type"] == "lens" || panel["type"] == "vis")
            .flat_map(|panel| {
                panel["embeddableConfig"]["attributes"]["state"]["datasourceStates"]["formBased"]["layers"]
                    .as_object()
                    .expect("layers")
                    .values()
            })
            .flat_map(|layer| layer["columns"].as_object().expect("columns").values());
        for column in columns {
            let Some(field) = column["sourceField"].as_str().filter(|field| *field != "@timestamp") else {
                continue;
            };
            let kind = mapped_as(field);
            if column["operationType"] == "terms" {
                assert_eq!(kind, "keyword", "{name}: {field} breaks down a chart");
            } else if column["operationType"] == "unique_count" {
                assert_eq!(kind, "keyword", "{name}: {field} is counted by distinct value");
            } else {
                assert!(
                    ["long", "float", "double"].contains(&kind),
                    "{name}: {field} is charted as a number but mapped as {kind}"
                );
            }
        }
        for control in attributes["controlGroupInput"]["panelsJSON"]
            .as_object()
            .expect("controls")
            .values()
        {
            let field = control["explicitInput"]["fieldName"].as_str().expect("control field");
            assert_eq!(mapped_as(field), "keyword", "{name}: control {field}");
        }
    }
}

#[test]
fn ece_templates_and_dashboards_share_explicit_field_mappings() {
    let ece_templates = [
        ("metrics-ece.platform.json", "ece.platform"),
        ("metrics-ece.allocator.hardware.json", "ece.allocator.hardware"),
        ("metrics-ece.allocator.capacity.json", "ece.allocator.capacity"),
        ("metrics-ece.instance.json", "ece.instance"),
        ("metrics-ece.runner.json", "ece.runner"),
    ];
    for (file_name, expected_dataset) in ece_templates {
        assert_eq!(template_dataset(file_name), expected_dataset);
    }

    let mut fields = HashMap::new();
    mapped_fields(
        &component_template("esdiag@ece-metadata.json")["template"]["mappings"]["properties"],
        "",
        &mut fields,
    );
    mapped_fields(
        &component_template("esdiag@ece-mappings.json")["template"]["mappings"]["properties"],
        "",
        &mut fields,
    );
    let mapped_as = |field: &str| {
        fields
            .get(field)
            .map(String::as_str)
            .unwrap_or_else(|| panic!("ECE dashboard field {field} has no explicit mapping"))
    };

    let dashboards = [
        "ECE Hardware Overview.json",
        "ECE Consumption Trend.json",
        "ECE Memory Pressure.json",
        "ECE Over-Under Utilisation.json",
    ];
    for name in dashboards {
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("assets/kibana/esdiag/objects/dashboard")
            .join(name);
        let dashboard: Value = serde_json::from_str(&fs::read_to_string(&path).expect("read ece dashboard"))
            .unwrap_or_else(|e| panic!("parse {name}: {e}"));
        let attributes = &dashboard["attributes"];
        let columns = attributes["panelsJSON"]
            .as_array()
            .expect("panels")
            .iter()
            .filter(|panel| panel["type"] == "lens" || panel["type"] == "vis")
            .flat_map(|panel| {
                panel["embeddableConfig"]["attributes"]["state"]["datasourceStates"]["formBased"]["layers"]
                    .as_object()
                    .expect("layers")
                    .values()
            })
            .flat_map(|layer| layer["columns"].as_object().expect("columns").values());
        for column in columns {
            let Some(field) = column["sourceField"].as_str().filter(|field| *field != "@timestamp") else {
                continue;
            };
            let kind = mapped_as(field);
            if column["operationType"] == "terms"
                || column["operationType"] == "unique_count"
                || column["dataType"] == "string"
            {
                assert_eq!(kind, "keyword", "{name}: {field}");
            } else {
                assert!(
                    ["long", "float", "double"].contains(&kind),
                    "{name}: {field} is charted as number but mapped as {kind}"
                );
            }
        }
        for control in attributes["controlGroupInput"]["panelsJSON"]
            .as_object()
            .expect("controls")
            .values()
        {
            let field = control["explicitInput"]["fieldName"].as_str().expect("control field");
            assert_eq!(mapped_as(field), "keyword", "{name}: control {field}");
        }
    }
}
