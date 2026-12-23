//! The mail layer stays free of the UI: these modules use neither GPUI nor
//! any module outside the list, so mail parsing, notmuch, crypto, calendar
//! and composing never depend on views or the app's config.

use std::path::{Path, PathBuf};

/// The mail layer, by top-level module.
const MAIL_LAYER: &[&str] = &[
    "addresses",
    "attachments",
    "autosave",
    "calendar",
    "compose",
    "crypto",
    "editor",
    "filters",
    "find",
    "html2text",
    "mail",
    "notmuch_db",
    "paths",
    "query_history",
    "recipients",
    "subject",
    "tag_complete",
];

/// The module's source files, test files left out.
fn sources(src: &Path, module: &str) -> Vec<PathBuf> {
    let mut files = vec![src.join(format!("{module}.rs"))];
    let mut dirs = vec![src.join(module)];
    while let Some(dir) = dirs.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for path in entries.flatten().map(|e| e.path()) {
            if path.is_dir() {
                dirs.push(path);
            } else if path.extension().is_some_and(|e| e == "rs")
                && path.file_name().is_some_and(|n| n != "tests.rs")
            {
                files.push(path);
            }
        }
    }
    files.retain(|f| f.exists());
    files
}

/// The `crate::` modules `code` names, as in `crate::mail::x` or
/// `crate::{mail, notmuch_db}`.
fn crate_modules(code: &str) -> Vec<String> {
    let ident = |s: &str| -> String {
        s.trim_start()
            .chars()
            .take_while(|c| c.is_alphanumeric() || *c == '_')
            .collect()
    };
    let mut out = Vec::new();
    for (i, _) in code.match_indices("crate::") {
        let rest = &code[i + "crate::".len()..];
        match rest.strip_prefix('{') {
            // `crate::{a, b::c, d::{e, f}}`: the first name of each item.
            Some(group) => {
                let mut depth = 0;
                let mut item_start = true;
                for (j, c) in group.char_indices() {
                    match c {
                        '{' => depth += 1,
                        '}' if depth == 0 => break,
                        '}' => depth -= 1,
                        ',' if depth == 0 => item_start = true,
                        _ if item_start && !c.is_whitespace() => {
                            out.push(ident(&group[j..]));
                            item_start = false;
                        }
                        _ => {}
                    }
                }
            }
            None => out.push(ident(rest)),
        }
    }
    out.retain(|m| !m.is_empty());
    out
}

#[::core::prelude::v1::test]
fn the_mail_layer_uses_no_ui() {
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut problems = Vec::new();
    for module in MAIL_LAYER {
        let files = sources(&src, module);
        assert!(!files.is_empty(), "no sources for `{module}`");
        for file in files {
            let code = std::fs::read_to_string(&file).unwrap();
            // Inline test modules may use anything.
            let code = code.split("#[cfg(test)]").next().unwrap_or("");
            let name = file.strip_prefix(&src).unwrap().display();
            if code.contains("gpui_kit") || code.contains("gpui::") {
                problems.push(format!("{name} uses GPUI"));
            }
            for used in crate_modules(code) {
                if used != *module && !MAIL_LAYER.contains(&used.as_str()) {
                    problems.push(format!("{name} uses crate::{used}"));
                }
            }
        }
    }
    assert!(problems.is_empty(), "{}", problems.join("\n"));
}
