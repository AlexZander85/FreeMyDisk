use std::collections::HashSet;
use std::fs;
use std::path::Path;

fn main() -> Result<(), String> {
    println!("cargo:rerun-if-changed=rules");

    let rules_dir = Path::new("rules");
    if !rules_dir.exists() {
        return Err("Required rules directory missing".into());
    }

    let mut rule_ids = HashSet::new();
    validate_rules_recursive(rules_dir, &mut rule_ids)
}

fn validate_rules_recursive(dir: &Path, seen_ids: &mut HashSet<String>) -> Result<(), String> {
    let entries = fs::read_dir(dir).map_err(|e| format!("Cannot list {}: {e}", dir.display()))?;
    for entry in entries {
        let path = entry
            .map_err(|e| format!("Cannot read entry in {}: {e}", dir.display()))?
            .path();
        if path.is_dir() {
            if path.file_name().and_then(|s| s.to_str()) == Some("project-artifacts") {
                validate_project_artifacts_recursive(&path, seen_ids)?;
                continue;
            }
            validate_rules_recursive(&path, seen_ids)?;
        } else if path.extension().and_then(|s| s.to_str()) == Some("toml") {
            validate_rule_file(&path, seen_ids)?;
        }
    }
    Ok(())
}

fn validate_project_artifacts_recursive(
    dir: &Path,
    seen_ids: &mut HashSet<String>,
) -> Result<(), String> {
    let entries = fs::read_dir(dir).map_err(|e| format!("Cannot list {}: {e}", dir.display()))?;
    for entry in entries {
        let path = entry
            .map_err(|e| format!("Cannot read entry in {}: {e}", dir.display()))?
            .path();
        if path.is_dir() {
            validate_project_artifacts_recursive(&path, seen_ids)?;
        } else if path.extension().and_then(|s| s.to_str()) == Some("toml") {
            validate_project_artifact_file(&path, seen_ids)?;
        }
    }
    Ok(())
}

fn validate_project_artifact_file(
    path: &Path,
    seen_ids: &mut HashSet<String>,
) -> Result<(), String> {
    let toml = read_rule(path)?;

    let project_table = toml
        .get("project")
        .and_then(|v| v.as_table())
        .ok_or_else(|| format!("Missing [project] section in '{}'", path.display()))?;

    let id = project_table
        .get("id")
        .and_then(|v| v.as_str())
        .ok_or_else(|| format!("Missing 'id' in project section '{}'", path.display()))?;

    if !seen_ids.insert(format!("proj_{}", id)) {
        return Err(format!(
            "Duplicate project rule ID detected: '{}' in '{}'",
            id,
            path.display()
        ));
    }

    if project_table.get("name").and_then(|v| v.as_str()).is_none() {
        return Err(format!("Project rule '{}' is missing 'name'", id));
    }
    Ok(())
}

fn validate_rule_file(path: &Path, seen_ids: &mut HashSet<String>) -> Result<(), String> {
    let toml = read_rule(path)?;

    let rule_table = toml
        .get("rule")
        .and_then(|v| v.as_table())
        .ok_or_else(|| format!("Missing [rule] section in '{}'", path.display()))?;

    // 1. Validate ID and check for duplicates
    let id = rule_table
        .get("id")
        .and_then(|v| v.as_str())
        .ok_or_else(|| format!("Missing or non-string 'id' in '{}'", path.display()))?;

    if !seen_ids.insert(id.to_string()) {
        return Err(format!(
            "Duplicate rule ID detected: '{}' in '{}'",
            id,
            path.display()
        ));
    }

    // 2. Validate metadata fields
    for field in &["name", "category", "verified_at", "author", "description"] {
        if rule_table.get(*field).and_then(|v| v.as_str()).is_none() {
            return Err(format!(
                "Rule '{}' in '{}' is missing required metadata field: '{}'",
                id,
                path.display(),
                field
            ));
        }
    }

    let risk = rule_table
        .get("risk")
        .and_then(|v| v.as_str())
        .ok_or_else(|| format!("Rule {id} in {} is missing risk", path.display()))?;
    // The UI labels and the disposal route only know these values.
    const RISKS: [&str; 4] = ["safe", "low", "moderate", "recoverable"];
    if !RISKS.contains(&risk) {
        return Err(format!(
            "Rule '{}' in '{}' has unknown risk '{}' (expected one of {:?})",
            id,
            path.display(),
            risk,
            RISKS
        ));
    }
    let verified_rebuildable = rule_table
        .get("verified_rebuildable")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);

    let default_selected = rule_table
        .get("default_selected")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);

    // 3. Reject default_selected=true unless risk=safe
    if default_selected && risk != "safe" {
        return Err(format!(
            "Rule '{}' specifies default_selected = true but risk is '{}' (must be 'safe')",
            id, risk
        ));
    }

    // 4. Validate disposal section
    if let Some(disposal) = toml.get("disposal").and_then(|v| v.as_table()) {
        let default_action = disposal
            .get("default_action")
            .and_then(|v| v.as_str())
            .unwrap_or("trash");

        if default_action == "permanent" && !verified_rebuildable {
            return Err(format!(
                "Rule '{}' specifies disposal.default_action = 'permanent' without verified_rebuildable = true",
                id
            ));
        }

        // The disposal engine takes the permanent route only for these risks;
        // anything else would always go to the Recycle Bin despite the rule.
        if default_action == "permanent" && risk != "safe" && risk != "recoverable" {
            return Err(format!(
                "Rule '{}' specifies disposal.default_action = 'permanent' but risk is '{}' (must be 'safe' or 'recoverable')",
                id, risk
            ));
        }
    }
    Ok(())
}

fn read_rule(path: &Path) -> Result<toml::Value, String> {
    let content = fs::read_to_string(path)
        .map_err(|e| format!("Failed to read rule file '{}': {e}", path.display()))?;
    toml::from_str(&content)
        .map_err(|e| format!("Syntax error in TOML rule '{}': {e}", path.display()))
}
