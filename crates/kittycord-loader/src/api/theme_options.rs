use super::{settings_model, styles};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};
use styles::themes_dir_path;

const PACK: &str = "themeIconPack";
static ICONS: RwLock<BTreeMap<String, Arc<[u8]>>> = RwLock::new(BTreeMap::new());

struct Parameter {
    name: String,
    label: String,
    kind: String,
    default: String,
    range: Option<(f64, f64)>,
    choices: Vec<String>,
}

impl Parameter {
    fn accepts(&self, value: &str) -> bool {
        match self.kind.as_str() {
            "color" => value.len() == 7 && value.starts_with('#') && value[1..].bytes().all(|b| b.is_ascii_hexdigit()),
            "switch" => matches!(value, "0" | "1"),
            "number" => self
                .range
                .is_some_and(|(min, max)| value.parse::<f64>().is_ok_and(|n| (min..=max).contains(&n))),
            "select" => self.choices.iter().any(|v| v == value),
            _ => false,
        }
    }

    fn current(&self, file: &str) -> String {
        settings_model::value("themeParameters")
            .and_then(|v| {
                v.get(file)?
                    .get(&self.name)?
                    .as_str()
                    .filter(|v| self.accepts(v))
                    .map(str::to_owned)
            })
            .unwrap_or_else(|| self.default.clone())
    }
}

fn parameters(css: &str) -> Vec<Parameter> {
    let mut params = Vec::new();
    let Some((header, _)) = css.trim_start().strip_prefix("/*").and_then(|v| v.split_once("*/")) else {
        return params;
    };
    let valid = |s: &str| {
        !s.is_empty() && s.len() <= 64 && s.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
    };
    for line in header.lines() {
        let mut words = line.trim_start().trim_start_matches('*').split_whitespace();
        let (Some("@param"), Some(name), Some(kind), Some(raw)) =
            (words.next(), words.next(), words.next(), words.next())
        else {
            continue;
        };
        if !valid(name) || params.iter().any(|p: &Parameter| p.name == name) {
            continue;
        }
        let mut range = None;
        let mut choices = Vec::new();
        let default = match kind {
            "switch" => match raw {
                "on" | "1" | "true" => "1",
                "off" | "0" | "false" => "0",
                _ => continue,
            },
            "number" => {
                let Some((min, max)) = words.next().and_then(|v| v.split_once("..")) else {
                    continue;
                };
                let (Ok(low), Ok(high)) = (min.parse::<f64>(), max.parse::<f64>()) else {
                    continue;
                };
                if !low.is_finite() || !high.is_finite() || low > high {
                    continue;
                }
                range = Some((low, high));
                raw
            }
            "select" => {
                if !raw.split('|').all(valid) || raw.split('|').count() > 16 {
                    continue;
                }
                choices = raw.split('|').map(str::to_owned).collect();
                raw.split('|').next().unwrap_or_default()
            }
            "color" => raw,
            _ => continue,
        };
        let mut label = words.collect::<Vec<_>>().join(" ");
        if label.is_empty() {
            label = name.into();
        }
        let p = Parameter {
            name: name.into(),
            label,
            kind: kind.into(),
            default: default.into(),
            range,
            choices,
        };
        if p.accepts(default) {
            params.push(p);
        }
        if params.len() == 16 {
            break;
        }
    }
    params
}

pub(crate) fn apply(file: &str, css: String) -> String {
    use cssparser::{Parser, ParserInput, Token};

    let params: BTreeMap<_, _> = parameters(&css)
        .into_iter()
        .map(|p| (format!("--param-{}", p.name), p.current(file)))
        .collect();
    if params.is_empty() {
        return css;
    }
    fn scan(
        input: &mut Parser<'_, '_>,
        params: &BTreeMap<String, String>,
        depth: u8,
        out: &mut Vec<(usize, usize, String)>,
    ) {
        if depth >= 64 {
            return;
        }
        loop {
            let start = input.position().byte_index();
            let variable = match input.next_including_whitespace_and_comments() {
                Ok(Token::Function(name)) => name.eq_ignore_ascii_case("var"),
                Ok(Token::CurlyBracketBlock | Token::ParenthesisBlock | Token::SquareBracketBlock) => false,
                Ok(_) => continue,
                Err(_) => break,
            };
            let value = input.parse_nested_block::<_, _, ()>(|nested| {
                if variable
                    && let Ok(name) = nested.try_parse(|p| p.expect_ident_cloned())
                    && let Some(value) = params.get(name.as_ref())
                    && (nested.is_exhausted() || nested.try_parse(|p| p.expect_comma()).is_ok())
                {
                    while nested.next().is_ok() {}
                    return Ok(Some(value.clone()));
                }
                scan(nested, params, depth + 1, out);
                Ok(None)
            });
            if let Ok(Some(value)) = value {
                out.push((start, input.position().byte_index(), value));
            }
        }
    }
    let mut input = ParserInput::new(&css);
    let mut edits = Vec::new();
    scan(&mut Parser::new(&mut input), &params, 0, &mut edits);
    let mut result = String::with_capacity(css.len());
    let mut start = 0;
    for (from, end, value) in edits {
        result.push_str(&css[start..from]);
        result.push_str(&value);
        start = end;
    }
    result.push_str(&css[start..]);
    result
}

fn packs() -> BTreeMap<String, (PathBuf, Value)> {
    let mut result = BTreeMap::new();
    let root = themes_dir_path().join("icons");
    let Ok(entries) = std::fs::read_dir(&root) else {
        return result;
    };
    for dir in entries.flatten() {
        if !dir.file_type().is_ok_and(|t| t.is_dir()) {
            continue;
        }
        let path = dir.path().join("manifest.json");
        if !path.symlink_metadata().is_ok_and(|m| m.is_file() && m.len() <= 131072) {
            continue;
        }
        let Some(manifest) = std::fs::read(path)
            .ok()
            .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
        else {
            continue;
        };
        if manifest["icons"].is_object()
            && let Ok(folder) = dir.file_name().into_string()
        {
            result.insert(folder, (dir.path(), manifest));
        }
    }
    result
}

fn icon_key(path: &str) -> String {
    let path = path.strip_suffix(".svg").unwrap_or(path);
    if path.starts_with("mana/") {
        return path.to_owned();
    }
    let name = path.strip_prefix("icons/").unwrap_or(path);
    let name = name.strip_prefix("ic_mana_").unwrap_or(name);
    let name = name
        .strip_suffix("Icon")
        .or_else(|| name.strip_suffix("_icon"))
        .or_else(|| name.strip_suffix("-icon"))
        .unwrap_or(name);
    name.replace(['_', '-'], "").to_ascii_lowercase()
}

fn read_icons(root: &Path, manifest: &Value) -> Option<BTreeMap<String, Arc<[u8]>>> {
    let root = root.canonicalize().ok()?;
    let mut result = BTreeMap::new();
    let mut budget = 16 * 1024 * 1024;
    for (key, file) in manifest["icons"].as_object()?.iter().take(2048) {
        let Some(file) = file.as_str() else { continue };
        if file.contains(':')
            || Path::new(file)
                .components()
                .any(|p| !matches!(p, std::path::Component::Normal(_) | std::path::Component::CurDir))
        {
            continue;
        }
        let Ok(path) = root.join(file).canonicalize() else {
            continue;
        };
        if !path.starts_with(&root)
            || path.extension().and_then(|s| s.to_str()) != Some("svg")
            || !path.metadata().is_ok_and(|m| m.is_file() && m.len() <= 131072)
        {
            continue;
        }
        let Ok(data) = std::fs::read(path) else { continue };
        if data.len() > 131072 || data.len() > budget || !std::str::from_utf8(&data).is_ok_and(|v| v.contains("<svg")) {
            continue;
        }
        budget -= data.len();
        result.insert(icon_key(key), Arc::from(data));
    }
    Some(result)
}

pub(crate) fn reload_icons() {
    let icons = settings_model::value(PACK)
        .and_then(|v| packs().remove(v.as_str()?))
        .and_then(|(root, manifest)| read_icons(&root, &manifest))
        .unwrap_or_default();
    *ICONS.write().unwrap_or_else(|e| e.into_inner()) = icons;
}

pub(crate) fn icon(path: &[u8]) -> Option<Arc<[u8]>> {
    if !path.ends_with(b".svg") || !(path.starts_with(b"icons/") || path.starts_with(b"mana/")) {
        return None;
    }
    let icons = ICONS.read().ok()?;
    if icons.is_empty() {
        return None;
    }
    icons.get(&icon_key(std::str::from_utf8(path).ok()?)).cloned()
}

fn sheet(file: &str) -> Option<String> {
    if styles::theme_links().iter().any(|v| v == file) {
        styles::cached_online_theme(styles::link_url(file))
    } else {
        styles::read_theme(file).ok()
    }
}

pub(crate) fn options() -> Value {
    let mut groups = Vec::new();
    for theme in styles::list_theme_metas() {
        let Some(css) = sheet(&theme.file) else { continue };
        let mut controls = Vec::new();
        for p in parameters(&css) {
            controls.push(json!({
                "key": p.name, "kind": p.kind, "label": p.label,
                "value": p.current(&theme.file), "range": p.range,
                "choices": p.choices, "default": p.default
            }));
        }
        if !controls.is_empty() {
            groups.push(json!({"file":theme.file,"name":theme.name,"controls":controls}));
        }
    }
    let icons: Vec<_> = packs()
        .into_iter()
        .map(|(folder, (_, m))| json!({"key":folder,"label":m["name"].as_str().unwrap_or(&folder)}))
        .collect();
    json!({"groups":groups,"packs":icons,"active":settings_model::value(PACK)})
}

pub(crate) fn change(input: &Value) -> Option<()> {
    let value = input.get("value")?.as_str()?;
    if value.len() > 128 {
        return None;
    }
    if let Some(file) = input.get("file") {
        let file = file.as_str()?;
        let key = input.get("key")?.as_str()?;
        let p = parameters(&sheet(file)?).into_iter().find(|p| p.name == key)?;
        if !p.accepts(value) {
            return None;
        }
        let mut saved = settings_model::value("themeParameters")
            .filter(Value::is_object)
            .unwrap_or_else(|| json!({}));
        if !saved[file].is_object() {
            saved[file] = json!({});
        }
        saved[file][key] = json!(value);
        settings_model::put("themeParameters", saved);
    } else {
        if !value.is_empty() {
            let (root, m) = packs().remove(value)?;
            if read_icons(&root, &m)?.is_empty() {
                return None;
            }
        }
        settings_model::put(PACK, json!(value));
        reload_icons();
    }
    styles::themes_changed();
    Some(())
}

#[test]
fn theme_settings_accept_only_declared_values() {
    let css = "/**\n * @param size number 2 1..4 Size\n * @param mood select calm|wild Mood\n * @param glow color #ff0000 Glow\n * @param enabled switch on Enabled\n */\n#x {opacity: var(--param-enabled);color:var(--param-glow)}";
    let params = parameters(css);
    assert_eq!(params.len(), 4);
    for (p, invalid) in params.iter().zip(["5", "bad", "red", "true"]) {
        assert!(!p.accepts(invalid));
    }
}

#[test]
fn icon_packs_confine_svg_files_to_their_folder() {
    assert_eq!(
        icon_key("icons/AngleBrackets.svg"),
        icon_key("ic_mana_angle_brackets_icon")
    );
    let root = std::env::temp_dir().join(format!("eq-icons-{}", std::process::id()));
    std::fs::create_dir_all(&root).unwrap();
    let file = root.join("test.svg");
    std::fs::write(&file, "<svg/>").unwrap();
    let data = read_icons(
        &root,
        &json!({"icons":{"Test":"test.svg","Outside":"../test.svg","Remote":"https://example.com/test.svg"}}),
    )
    .unwrap();
    assert_eq!(data.len(), 1);
    assert_eq!(&*data[&icon_key("icons/Test.svg")], b"<svg/>");
    std::fs::remove_file(file).unwrap();
    std::fs::remove_dir(root).unwrap();
}
