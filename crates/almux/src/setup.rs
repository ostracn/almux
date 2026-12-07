//! "almux setup": read and edit config.toml, keeping comments and unknown keys.
use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};
use toml_edit::{value, ArrayOfTables, DocumentMut, Item, Table};

pub const KEYS: [&str; 8] = [
    "mode",
    "cooldown_minutes",
    "port",
    "keepalive.enabled",
    "keepalive.max_idle_minutes",
    "keepalive.max_lanes",
    "compaction.enabled",
    "login.<name>",
];

pub fn load(path: &Path) -> Result<DocumentMut, String> {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err(format!("cannot read {}: {e}", path.display())),
    };
    text.parse().map_err(|e| format!("{}: {e}", path.display()))
}

pub fn save(path: &Path, doc: &DocumentMut) -> Result<(), String> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    std::fs::write(path, doc.to_string())
        .map_err(|e| format!("cannot write {}: {e}", path.display()))
}

fn logins(doc: &DocumentMut) -> Vec<(String, String)> {
    let Some(tables) = doc.get("login").and_then(Item::as_array_of_tables) else {
        return vec![];
    };
    tables
        .iter()
        .map(|t| {
            let text = |k| t.get(k).and_then(Item::as_str).unwrap_or("").to_string();
            (text("name"), text("dir"))
        })
        .collect()
}

fn scalar(item: Option<&Item>) -> Option<String> {
    let v = item?.as_value()?;
    Some(match v.as_str() {
        Some(s) => s.to_string(),
        None => v.to_string().trim().to_string(),
    })
}

pub fn get(doc: &DocumentMut, key: &str) -> Result<String, String> {
    if let Some(name) = key.strip_prefix("login.") {
        return logins(doc)
            .into_iter()
            .find(|(n, _)| n == name)
            .map(|(_, dir)| dir)
            .ok_or(format!("no login named '{name}'"));
    }
    let (table, field) = key.split_once('.').unwrap_or(("", key));
    let item = if table.is_empty() {
        doc.get(field)
    } else {
        doc.get(table).and_then(|t| t.get(field))
    };
    let default = match key {
        "mode" => "fallback",
        "cooldown_minutes" => "30",
        "port" => "7878",
        "keepalive.enabled" => "false",
        "keepalive.max_idle_minutes" => "240",
        "keepalive.max_lanes" => "4",
        "compaction.enabled" => "false",
        _ => return Err(unknown(key)),
    };
    Ok(scalar(item).unwrap_or_else(|| default.to_string()))
}

fn unknown(key: &str) -> String {
    format!("unknown setting '{key}'; settings: {}", KEYS.join(", "))
}

pub fn set(doc: &mut DocumentMut, key: &str, text: &str) -> Result<(), String> {
    let bad = |what: &str| format!("{key}: {what}, got '{text}'");
    let number = |min: f64| match text.parse::<f64>() {
        Ok(n) if n.is_finite() && n >= min => Ok(n),
        _ => Err(bad(&format!("expected a number of at least {min}"))),
    };
    let new = match key {
        "mode" if text == "fallback" || text == "headroom" => value(text),
        "mode" => return Err(bad("expected fallback or headroom")),
        "cooldown_minutes" => value(number(0.)?),
        "keepalive.max_idle_minutes" => value(number(f64::MIN_POSITIVE)?),
        "port" => value(
            text.parse::<u16>()
                .ok()
                .filter(|p| *p > 0)
                .ok_or(bad("expected a port from 1 to 65535"))? as i64,
        ),
        "keepalive.max_lanes" => value(
            text.parse::<i64>()
                .ok()
                .filter(|n| *n >= 1)
                .ok_or(bad("expected a whole number of at least 1"))?,
        ),
        "keepalive.enabled" | "compaction.enabled" => value(match text {
            "true" => true,
            "false" => false,
            _ => return Err(bad("expected true or false")),
        }),
        _ => {
            let name = key.strip_prefix("login.").ok_or(unknown(key))?;
            return set_login(doc, name, text);
        }
    };
    let old = match key.split_once('.') {
        Some((table, field)) => match doc.get(table) {
            Some(t) if !t.is_table_like() => return Err(format!("{table} is not a table")),
            Some(t) => t.get(field),
            None => None,
        },
        None => doc.get(key),
    };
    let new = match (new, old) {
        (mut new, Some(old)) => {
            // keep the user's trailing comment
            if let (Some(n), Some(o)) = (new.as_value_mut(), old.as_value()) {
                *n.decor_mut() = o.decor().clone();
            }
            new
        }
        (new, None) => new,
    };
    match key.split_once('.') {
        Some((table, field)) => {
            if !doc.contains_key(table) {
                doc[table] = Item::Table(Table::new());
            }
            doc[table][field] = new;
        }
        None => doc[key] = new,
    }
    pool::config::parse(&doc.to_string()).map_err(|e| e.to_string())?;
    Ok(())
}

fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

fn set_login(doc: &mut DocumentMut, name: &str, dir: &str) -> Result<(), String> {
    if !valid_name(name) {
        return Err(format!(
            "login name '{name}' must be letters, digits, - or _"
        ));
    }
    if dir.trim().is_empty() {
        return Err("login directory must not be empty".into());
    }
    if !doc.contains_key("login") {
        doc["login"] = Item::ArrayOfTables(ArrayOfTables::new());
    }
    let tables = doc["login"]
        .as_array_of_tables_mut()
        .ok_or("login is not an array of tables")?;
    let at = tables
        .iter()
        .position(|t| t.get("name").and_then(Item::as_str) == Some(name));
    match at {
        Some(i) => {
            if let Some(t) = tables.get_mut(i) {
                let mut new = value(dir);
                if let (Some(n), Some(o)) =
                    (new.as_value_mut(), t.get("dir").and_then(Item::as_value))
                {
                    *n.decor_mut() = o.decor().clone();
                }
                t["dir"] = new;
            }
        }
        None => {
            let mut t = Table::new();
            t["name"] = value(name);
            t["dir"] = value(dir);
            tables.push(t);
        }
    }
    Ok(())
}

pub fn unset_login(doc: &mut DocumentMut, name: &str) -> Result<(), String> {
    let tables = doc
        .get_mut("login")
        .and_then(Item::as_array_of_tables_mut)
        .ok_or(format!("no login named '{name}'"))?;
    let at = tables
        .iter()
        .position(|t| t.get("name").and_then(Item::as_str) == Some(name))
        .ok_or(format!("no login named '{name}'"))?;
    tables.remove(at);
    Ok(())
}

pub fn show(doc: &DocumentMut) -> String {
    let mut out = String::new();
    for key in &KEYS[..KEYS.len() - 1] {
        out += &format!("{key} = {}\n", get(doc, key).unwrap_or_default());
    }
    let list = logins(doc);
    if list.is_empty() {
        out += "login: none\n";
    }
    for (name, dir) in list {
        out += &format!("login.{name} = {dir}\n");
    }
    out
}

/// Claude config dirs under user_home that hold a login and are not yet configured.
pub fn detect(user_home: &Path, doc: &DocumentMut) -> Vec<(String, PathBuf)> {
    let used: Vec<String> = logins(doc)
        .into_iter()
        .map(|(_, d)| d.replace('\\', "/"))
        .collect();
    let mut found: Vec<(String, PathBuf)> = std::fs::read_dir(user_home)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let file = e.file_name().to_string_lossy().to_string();
            let tail = file.strip_prefix(".claude")?;
            let name = tail.trim_start_matches(['-', '_', '.']);
            let name = if name.is_empty() { "default" } else { name };
            let path = e.path();
            let shown = path.to_string_lossy().replace('\\', "/");
            let taken = used
                .iter()
                .any(|d| d == &shown || d == &format!("~/{file}"));
            (path.join(".credentials.json").is_file() && !taken && valid_name(name))
                .then(|| (name.to_string(), path))
        })
        .collect();
    found.sort();
    found
}

fn ask(input: &mut dyn BufRead, out: &mut dyn Write, prompt: &str) -> Option<String> {
    write!(out, "{prompt}").ok()?;
    out.flush().ok()?;
    let mut line = String::new();
    (input.read_line(&mut line).ok()? > 0).then(|| line.trim().to_string())
}

/// Menu loop: edits one setting at a time, saving after each valid change.
pub fn interactive(
    path: &Path,
    user_home: &Path,
    input: &mut dyn BufRead,
    out: &mut dyn Write,
) -> Result<(), String> {
    let mut doc = load(path)?;
    loop {
        let _ = write!(out, "\n{}", show(&doc));
        for (name, dir) in detect(user_home, &doc) {
            let _ = writeln!(
                out,
                "found {} with credentials; type 'add {name}' to use it",
                dir.display()
            );
        }
        let Some(line) = ask(
            input,
            out,
            "setting to change (key, 'add <name>', 'remove <name>', blank to quit): ",
        ) else {
            return Ok(());
        };
        if line.is_empty() {
            return Ok(());
        }
        let result = if let Some(name) = line.strip_prefix("remove ") {
            unset_login(&mut doc, name.trim())
        } else if let Some(name) = line.strip_prefix("add ") {
            let name = name.trim();
            let known = detect(user_home, &doc).into_iter().find(|(n, _)| n == name);
            let dir = match known {
                Some((_, p)) => Some(p.to_string_lossy().replace('\\', "/")),
                None => ask(input, out, &format!("Claude config dir for '{name}': ")),
            };
            dir.ok_or("no input".to_string())
                .and_then(|d| set(&mut doc, &format!("login.{name}"), &d))
        } else {
            let key = line.as_str();
            if get(&doc, key).is_err() && !key.starts_with("login.") {
                Err(unknown(key))
            } else {
                let current = get(&doc, key).unwrap_or_default();
                match ask(input, out, &format!("{key} [{current}]: ")) {
                    Some(v) if !v.is_empty() => set(&mut doc, key, &v),
                    _ => Ok(()),
                }
            }
        };
        match result.and_then(|_| save(path, &doc)) {
            Ok(()) => {}
            Err(e) => {
                let _ = writeln!(out, "error: {e}");
                doc = load(path)?;
            }
        }
    }
}
