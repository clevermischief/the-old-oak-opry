//! Gates on the source itself.

use std::fs;
use std::path::{Path, PathBuf};

const MAX_LINES: usize = 500;

fn rust_files(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            rust_files(&path, out);
        } else if path.extension().is_some_and(|e| e == "rs") {
            out.push(path);
        }
    }
}

/// Every Rust file, as its path inside the repository and its text.
fn sources() -> Vec<(PathBuf, String)> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut files = Vec::new();
    rust_files(&root.join("src"), &mut files);
    rust_files(&root.join("tests"), &mut files);
    assert!(files.len() > 20, "the source was not found");
    files.into_iter().map(|path| (path.strip_prefix(root).unwrap().to_path_buf(), fs::read_to_string(&path).unwrap())).collect()
}

#[test]
fn no_file_is_longer_than_the_limit() {
    for (path, text) in sources() {
        let lines = text.lines().count();
        assert!(lines <= MAX_LINES, "{} has {lines} lines; split it by responsibility (limit {MAX_LINES})", path.display());
    }
}

#[test]
fn the_bridge_has_no_unsafe_code_and_no_way_to_keep_sound() {
    let bridge: Vec<_> = sources().into_iter().filter(|(path, _)| path.starts_with("src")).collect();
    assert!(bridge.len() > 15, "the bridge's own source was not found");
    for (path, text) in bridge {
        assert!(!text.contains("unsafe "), "{} uses unsafe code", path.display());
        // The state file is durable; optional purchased-file transfers also write one temporary, edition-scoped Chrome policy.
        let writes_files = text.contains("fs::write") || text.contains("File::create") || text.contains("OpenOptions");
        let policy_only = path.ends_with(Path::new("purchases").join("acquire.rs"))
            && text.matches("fs::write").count() == 1
            && text.contains("fs::write(&temp, serde_json::to_vec(&config)?)")
            && !text.contains("File::create")
            && !text.contains("OpenOptions");
        assert!(!writes_files || path.ends_with("store.rs") || policy_only, "{} writes outside the state file or temporary browser policy", path.display());
    }
}

/// Opry's page files that are text, as name and text.
fn pages() -> Vec<(String, String)> {
    let web = Path::new(env!("CARGO_MANIFEST_DIR")).join("web");
    let mut files = Vec::new();
    for entry in fs::read_dir(web).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().is_some_and(|e| e != "png") {
            files.push((path.file_name().unwrap().to_string_lossy().into_owned(), fs::read_to_string(&path).unwrap()));
        }
    }
    assert!(files.len() > 10, "the pages were not found");
    files
}

/// Every colour written as `#` and 3, 4, 6 or 8 hex digits.
fn hex_colours(text: &str) -> Vec<&str> {
    let mut found = Vec::new();
    for (at, _) in text.match_indices('#') {
        let rest = &text[at + 1..];
        let digits = rest.chars().take_while(char::is_ascii_hexdigit).count();
        let ends = rest[digits..].chars().next().is_none_or(|next| !next.is_ascii_alphanumeric() && next != '-' && next != '_');
        if [3, 4, 6, 8].contains(&digits) && ends {
            found.push(&text[at..=at + digits]);
        }
    }
    found
}

/// A colour written as a function, such as `rgb(`.
fn colour_function(text: &str) -> Option<&'static str> {
    let functions = ["rgb(", "rgba(", "hsl(", "hsla(", "hwb(", "lab(", "lch(", "oklab(", "oklch(", "color("];
    functions
        .into_iter()
        .find(|name| text.match_indices(name).any(|(at, _)| !text[..at].ends_with(|before: char| before.is_ascii_alphanumeric() || before == '-')))
}

/// A colour written by name in a stylesheet's values, such as `white`.
fn colour_name(sheet: &str) -> Option<&str> {
    let names = [
        "white", "black", "red", "green", "blue", "yellow", "orange", "purple", "pink", "gray", "grey", "brown", "gold", "silver", "navy", "teal", "maroon",
        "olive", "lime", "aqua", "fuchsia", "cyan", "magenta", "crimson", "indigo", "violet", "coral", "salmon", "khaki", "beige", "ivory", "tan",
    ];
    let without_comments: Vec<&str> = sheet.split("/*").map(|part| part.split_once("*/").map_or(part, |(_, after)| after)).collect();
    let values = without_comments.iter().flat_map(|part| part.split([';', '{', '}'])).filter_map(|chunk| chunk.split_once(':').map(|(_, value)| value));
    values.flat_map(|value| value.split(|c: char| !c.is_ascii_alphabetic() && c != '-')).find(|word| names.contains(word))
}

#[test]
fn colours_live_only_in_the_token_file() {
    // The icon and the manifest cannot read the tokens; the next test holds them to the same colours.
    let elsewhere = ["tokens.css", "icon.svg", "manifest.webmanifest"];
    for (name, text) in pages().into_iter().filter(|(name, _)| !elsewhere.contains(&name.as_str())) {
        let hex = hex_colours(&text);
        assert!(hex.is_empty(), "web/{name} holds the colour {}; give it a role in tokens.css", hex[0]);
        let function = colour_function(&text);
        assert!(function.is_none(), "web/{name} writes a colour with {}; give it a role in tokens.css", function.unwrap_or_default());
        let named = if name.ends_with(".css") { colour_name(&text) } else { None };
        assert!(named.is_none(), "web/{name} names the colour {}; give it a role in tokens.css", named.unwrap_or_default());
    }
}

#[test]
fn the_icon_and_the_manifest_carry_the_token_colours() {
    let files = pages();
    let text = |wanted: &str| files.iter().find(|(name, _)| name == wanted).map(|(_, text)| text.as_str()).unwrap();
    // Two blocks, light then dark: every role in the first has its dark value in the second.
    let (light, dark) = text("tokens.css").split_once(":root[data-theme=\"dark\"]").unwrap();
    assert!(hex_colours(light).len() >= 12 && colour_function(light).is_some(), "the light block was not found");
    for role in light.lines().filter(|line| !hex_colours(line).is_empty() && !line.contains("--brand-")).filter_map(|line| line.trim().split_once(':')) {
        assert!(dark.contains(&format!("{}:", role.0)), "{} has no dark value in tokens.css", role.0);
    }
    for name in ["icon.svg", "manifest.webmanifest"] {
        let colours = hex_colours(text(name));
        assert!(colours.len() >= 2, "web/{name} has lost its colours");
        for colour in colours {
            assert!(light.contains(colour), "web/{name} uses {colour}, which is not in tokens.css; run scripts/make_icons.py");
        }
    }
}
