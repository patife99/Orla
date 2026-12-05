use std::collections::{BTreeMap, BTreeSet};

/// Keep the resolved dependency trees used by the shader compiler. A launcher
/// version bump elsewhere in the same workspace must not age every shader.
/// If multiple versions share a name, keep all of them conservatively.
pub fn relevant_packages(lock: &str) -> Option<String> {
    let doc: toml::Table = toml::from_str(lock).ok()?;
    let packages = doc.get("package")?.as_array()?;
    let mut by_name = BTreeMap::<&str, Vec<&toml::Value>>::new();
    for package in packages {
        by_name.entry(package.get("name")?.as_str()?).or_default().push(package);
    }
    let mut work = vec!["orla-shader"];
    let mut seen = BTreeSet::new();
    while let Some(name) = work.pop() {
        if !seen.insert(name) { continue; }
        for package in by_name.get(name)? {
            if let Some(deps) = package.get("dependencies") {
                for dep in deps.as_array()? {
                    work.push(dep.as_str()?.split_whitespace().next()?);
                }
            }
        }
    }
    let mut selection = Vec::new();
    for name in seen {
        for package in &by_name[name] {
            selection.push((*package).clone());
        }
    }
    let mut selected = toml::Table::new();
    selected.insert("package".into(), toml::Value::Array(selection));
    toml::to_string(&selected).ok()
}
