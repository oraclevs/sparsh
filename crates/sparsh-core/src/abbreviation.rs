//! Fish-style editor abbreviations. Commands persist a small, literal SPA file.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Abbreviation {
    pub name: String,
    pub expansion: String,
    pub anywhere: bool,
    pub command: Option<String>,
}

const HEADER: &str =
    "// Managed by `abbr`. Edit entries here using SPA syntax.\nvar abbreviations: List<Record> = ";

pub fn path(config_root: &Path) -> PathBuf {
    config_root.join("abbreviations.spar")
}

fn decode(source: &str) -> Result<Vec<Abbreviation>, String> {
    let json = spar::emit_to_json(source).map_err(|errors| errors.join("; "))?;
    let root: serde_json::Value = serde_json::from_str(&json).map_err(|error| error.to_string())?;
    let entries = root
        .get("abbreviations")
        .and_then(|value| value.as_array())
        .ok_or("abbreviations must be a list")?;
    entries
        .iter()
        .map(|entry| {
            let name = entry
                .get("name")
                .and_then(|value| value.as_str())
                .ok_or("abbreviation name must be a string")?;
            let expansion = entry
                .get("expansion")
                .and_then(|value| value.as_str())
                .ok_or("abbreviation expansion must be a string")?;
            let anywhere = entry
                .get("anywhere")
                .and_then(|value| value.as_bool())
                .unwrap_or(false);
            let item = Abbreviation {
                name: name.into(),
                expansion: expansion.into(),
                anywhere,
                command: entry
                    .get("command")
                    .and_then(|value| value.as_str())
                    .map(str::to_owned),
            };
            validate(&item)?;
            Ok(item)
        })
        .collect()
}

pub fn load(config_root: &Path) -> Result<Vec<Abbreviation>, String> {
    let path = path(config_root);
    match fs::read_to_string(&path) {
        Ok(source) => decode(&source).map_err(|error| format!("{}: {error}", path.display())),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(error) => Err(format!("{}: {error}", path.display())),
    }
}

pub fn validate(item: &Abbreviation) -> Result<(), String> {
    if item.name.is_empty() || item.name.chars().any(char::is_whitespace) {
        return Err("abbreviation name must be one nonempty word".into());
    }
    if item
        .command
        .as_ref()
        .is_some_and(|command| command.is_empty() || command.chars().any(char::is_whitespace))
    {
        return Err("abbreviation command must be one nonempty word".into());
    }
    if item.expansion.is_empty() || item.expansion.contains(['\r', '\n']) {
        return Err("abbreviation expansion must be one nonempty line".into());
    }
    Ok(())
}

fn encode(items: &[Abbreviation]) -> String {
    let mut source = String::from(HEADER);
    source.push('[');
    for (index, item) in items.iter().enumerate() {
        if index > 0 {
            source.push_str(", ");
        }
        source.push_str("{ name: ");
        source.push_str(&serde_json::to_string(&item.name).expect("string JSON"));
        source.push_str("; expansion: ");
        source.push_str(&serde_json::to_string(&item.expansion).expect("string JSON"));
        source.push_str("; anywhere: ");
        source.push_str(if item.anywhere { "true" } else { "false" });
        if let Some(command) = &item.command {
            source.push_str("; command: ");
            source.push_str(&serde_json::to_string(command).expect("string JSON"));
        }
        source.push_str("; }");
    }
    source.push_str("];\nvar sparOutput: Record = { abbreviations: abbreviations; };\n");
    source
}

fn save(config_root: &Path, items: &[Abbreviation]) -> Result<(), String> {
    let path = path(config_root);
    if let Ok(existing) = fs::read_to_string(&path) {
        if !existing.starts_with(HEADER) {
            return Err(format!(
                "{} is custom SPA; edit it directly to avoid losing expressions",
                path.display()
            ));
        }
    }
    let source = encode(items);
    decode(&source)?;
    let parent = path.parent().expect("abbreviation path has parent");
    fs::create_dir_all(parent).map_err(|error| error.to_string())?;
    let temp = tempfile_path(&path);
    let result = (|| -> std::io::Result<()> {
        use std::io::Write;
        let mut options = fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options.open(&temp)?;
        file.write_all(source.as_bytes())?;
        file.sync_all()?;
        fs::rename(&temp, &path)
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temp);
    }
    result.map_err(|error| error.to_string())
}

fn tempfile_path(path: &Path) -> PathBuf {
    path.with_extension(format!("spar.tmp.{}", std::process::id()))
}

pub fn run(args: &[String], config_root: &Path) -> Result<(String, bool), String> {
    let mut items = load(config_root)?;
    let mut changed = false;
    let text = match args {
        [] => items.iter()
            .map(|item| format!("{}\t{}{}{}\n", item.name, item.expansion, if item.anywhere { " [anywhere]" } else { "" }, item.command.as_ref().map_or(String::new(), |command| format!(" [command: {command}]"))))
            .collect(),
        [one] if one == "list" => items.iter()
            .map(|item| format!("{}\t{}{}{}\n", item.name, item.expansion, if item.anywhere { " [anywhere]" } else { "" }, item.command.as_ref().map_or(String::new(), |command| format!(" [command: {command}]"))))
            .collect(),
        [verb, name] if verb == "show" => items.iter().find(|item| item.name == *name)
            .map(|item| format!("{}\n", item.expansion)).ok_or_else(|| format!("unknown abbreviation `{name}`"))?,
        [verb, name] if verb == "remove" => {
            let before = items.len();
            items.retain(|item| item.name != *name);
            if items.len() == before { return Err(format!("unknown abbreviation `{name}`")); }
            changed = true;
            format!("removed {name}\n")
        }
        [verb, old, new] if verb == "rename" => {
            if items.iter().any(|item| item.name == *new) { return Err(format!("abbreviation `{new}` already exists")); }
            let item = items.iter_mut().find(|item| item.name == *old).ok_or_else(|| format!("unknown abbreviation `{old}`"))?;
            item.name = new.clone(); validate(item)?; changed = true;
            format!("renamed {old} to {new}\n")
        }
        [verb, name, expansion] if verb == "add" || verb == "set" => {
            let item = Abbreviation { name: name.clone(), expansion: expansion.clone(), anywhere: false, command: None };
            validate(&item)?;
            if let Some(existing) = items.iter_mut().find(|existing| existing.name == *name) {
                if verb == "add" { return Err(format!("abbreviation `{name}` already exists; use `abbr set`")); }
                *existing = item;
            } else { items.push(item); }
            changed = true;
            format!("{name} = {expansion}\n")
        }
        [verb, flag, name, expansion] if (verb == "add" || verb == "set") && flag == "--anywhere" => {
            let item = Abbreviation { name: name.clone(), expansion: expansion.clone(), anywhere: true, command: None };
            validate(&item)?;
            if let Some(existing) = items.iter_mut().find(|existing| existing.name == *name) {
                if verb == "add" { return Err(format!("abbreviation `{name}` already exists; use `abbr set`")); }
                *existing = item;
            } else { items.push(item); }
            changed = true;
            format!("{name} = {expansion}\n")
        }
        [verb, flag, command, name, expansion] if (verb == "add" || verb == "set") && flag == "--command" => {
            let item = Abbreviation { name: name.clone(), expansion: expansion.clone(), anywhere: true, command: Some(command.clone()) };
            validate(&item)?;
            if let Some(existing) = items.iter_mut().find(|existing| existing.name == *name) {
                if verb == "add" { return Err(format!("abbreviation `{name}` already exists; use `abbr set`")); }
                *existing = item;
            } else { items.push(item); }
            changed = true;
            format!("{name} = {expansion} (after {command})\n")
        }
        _ => return Err("usage: abbr [list | show NAME | add [--anywhere | --command COMMAND] NAME EXPANSION | set [--anywhere | --command COMMAND] NAME EXPANSION | remove NAME | rename OLD NEW]".into()),
    };
    if changed {
        let mut unique = BTreeMap::new();
        for item in &items {
            if unique.insert(&item.name, ()).is_some() {
                return Err(format!("duplicate abbreviation `{}`", item.name));
            }
        }
        save(config_root, &items)?;
    }
    Ok((text, changed))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spa_round_trip_and_commands() {
        let home = tempfile::tempdir().unwrap();
        run(
            &["add".into(), "gco".into(), "git checkout".into()],
            home.path(),
        )
        .unwrap();
        assert_eq!(load(home.path()).unwrap()[0].expansion, "git checkout");
        assert!(run(&["add".into(), "gco".into(), "other".into()], home.path()).is_err());
        run(
            &["set".into(), "gco".into(), "git switch".into()],
            home.path(),
        )
        .unwrap();
        assert_eq!(load(home.path()).unwrap()[0].expansion, "git switch");
        run(&["rename".into(), "gco".into(), "gc".into()], home.path()).unwrap();
        assert_eq!(load(home.path()).unwrap()[0].name, "gc");
        run(&["remove".into(), "gc".into()], home.path()).unwrap();
        assert!(load(home.path()).unwrap().is_empty());
    }

    #[test]
    fn command_specific_rule_round_trips() {
        let home = tempfile::tempdir().unwrap();
        run(
            &[
                "add".into(),
                "--command".into(),
                "git".into(),
                "co".into(),
                "checkout".into(),
            ],
            home.path(),
        )
        .unwrap();
        let loaded = load(home.path()).unwrap();
        assert_eq!(loaded[0].command.as_deref(), Some("git"));
        assert!(loaded[0].anywhere);
    }

    #[test]
    fn custom_expressions_are_preserved() {
        let home = tempfile::tempdir().unwrap();
        let path = path(home.path());
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, "var abbreviations: List<Record> = [];\nvar sparOutput: Record = { abbreviations: abbreviations; };\n").unwrap();
        assert!(run(&["add".into(), "x".into(), "xyz".into()], home.path()).is_err());
    }
}
