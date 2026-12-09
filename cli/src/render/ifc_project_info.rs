//! Native attributes of the IFC spatial spine and their fit report.

use super::{Spf, guid, property_sets::step_string};
use serde_json::{Value, json};

pub(super) fn object<'a>(value: &'a Value, path: &str, fit: &mut Vec<Value>) -> &'a Value {
    if let Some(value) = value.get(path) {
        if value.is_object() {
            return value;
        }
        rejected(fit, path, "expected an object");
    }
    &Value::Null
}

fn rejected(fit: &mut Vec<Value>, path: &str, reason: &str) {
    fit.push(json!({"path": path, "status": "not-written", "reason": reason}));
}

fn literal(value: &Value, path: &str, label: bool, fit: &mut Vec<Value>) -> Option<String> {
    let Some(text) = value.as_str() else {
        rejected(fit, path, "expected a string");
        return None;
    };
    if label && (text.trim().is_empty() || text.len() > 255) {
        rejected(
            fit,
            path,
            "expected a non-blank label of at most 255 UTF-8 bytes",
        );
        return None;
    }
    if text
        .chars()
        .any(|ch| ch.is_control() && (label || !matches!(ch, '\t' | '\r' | '\n')))
    {
        rejected(
            fit,
            path,
            "string contains an unsupported control character",
        );
        return None;
    }
    fit.push(json!({"path": path, "status": "written"}));
    Some(step_string(text))
}

pub(super) fn field(
    object: &Value,
    key: &str,
    prefix: &str,
    fit: &mut Vec<Value>,
) -> Option<String> {
    literal(
        object.get(key)?,
        &format!("{prefix}.{key}"),
        key != "description",
        fit,
    )
}

pub(super) fn address(spf: &mut Spf, block: &Value, prefix: &str, fit: &mut Vec<Value>) -> String {
    let Some(address) = block.get("address") else {
        return "$".into();
    };
    let prefix = format!("{prefix}.address");
    if !address.is_object() {
        rejected(fit, &prefix, "expected an object");
        return "$".into();
    }
    let mut args = [
        "internalLocation",
        "addressLines",
        "postalBox",
        "town",
        "region",
        "postalCode",
        "country",
    ]
    .map(|key| {
        if key != "addressLines" {
            return field(address, key, &prefix, fit);
        }
        let value = address.get(key)?;
        let path = format!("{prefix}.{key}");
        let Some(lines) = value.as_array().filter(|lines| !lines.is_empty()) else {
            rejected(fit, &path, "expected a non-empty array of address lines");
            return None;
        };
        let lines: Vec<_> = lines
            .iter()
            .enumerate()
            .filter_map(|(i, value)| literal(value, &format!("{path}[{i}]"), true, fit))
            .collect();
        (!lines.is_empty()).then(|| format!("({})", lines.join(",")))
    });
    if args.iter().all(Option::is_none) {
        return "$".into();
    }
    let args = args
        .each_mut()
        .map(|arg| arg.take().unwrap_or_else(|| "$".into()));
    let id = spf.emit(&format!("IFCPOSTALADDRESS($,$,$,{})", args.join(",")));
    format!("#{id}")
}

pub(super) fn actors(spf: &mut Spf, parties: &Value, project: i64, fit: &mut Vec<Value>) {
    let Some(actors) = parties.get("actors") else {
        return;
    };
    let Some(actors) = actors.as_array() else {
        rejected(fit, "parties.actors", "expected an array");
        return;
    };
    for (index, actor) in actors.iter().enumerate() {
        let path = format!("parties.actors[{index}]");
        let (role, user_defined) = match actor["role"].as_str() {
            Some("client") => ("CLIENT", "$"),
            Some("architect") => ("ARCHITECT", "$"),
            Some("engineer") => ("ENGINEER", "$"),
            Some("contractor") => ("CONTRACTOR", "$"),
            Some("fabricator") => ("USERDEFINED", "'fabricator'"),
            Some("detailer") => ("USERDEFINED", "'detailer'"),
            _ => {
                rejected(fit, &format!("{path}.role"), "unsupported actor role");
                if actor.get("name").is_some() {
                    rejected(fit, &format!("{path}.name"), "actor role did not fit");
                }
                continue;
            }
        };
        let Some(name) = literal(&actor["name"], &format!("{path}.name"), true, fit) else {
            rejected(fit, &format!("{path}.role"), "actor name did not fit");
            continue;
        };
        fit.push(json!({"path": format!("{path}.role"), "status": "written"}));
        let organization = spf.emit(&format!("IFCORGANIZATION($,{name},$,$,$)"));
        let role = spf.emit(&format!("IFCACTORROLE(.{role}.,{user_defined},$)"));
        let g = guid(spf.id);
        let actor = spf.emit(&format!("IFCACTOR('{g}',$,{name},$,$,#{organization})"));
        let g = guid(spf.id);
        spf.emit(&format!(
            "IFCRELASSIGNSTOACTOR('{g}',$,$,$,(#{project}),$,#{actor},#{role})"
        ));
    }
}
