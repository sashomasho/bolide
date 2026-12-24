//! The mail layer, `src/mail/`, stays free of the UI: its files use neither
//! GPUI nor any module outside `crate::mail`, so mail parsing, notmuch,
//! crypto, calendar and composing never depend on views or the app's config.

use std::path::{Path, PathBuf};

/// The mail layer's source files, test files left out.
fn sources(src: &Path) -> Vec<PathBuf> {
    let mut files = vec![src.join("mail.rs")];
    let mut dirs = vec![src.join("mail")];
    while let Some(dir) = dirs.pop() {
        for path in std::fs::read_dir(&dir).unwrap().flatten().map(|e| e.path()) {
            if path.is_dir() {
                dirs.push(path);
            } else if path.extension().is_some_and(|e| e == "rs")
                && path.file_name().is_some_and(|n| n != "tests.rs")
            {
                files.push(path);
            }
        }
    }
    files
}

/// The `crate::` modules `code` names, as in `crate::mail::x` or
/// `crate::{config, mail::notmuch_db}`.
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
    let files = sources(&src);
    assert!(files.len() > 10, "found only {files:?}");
    let mut problems = Vec::new();
    for file in files {
        let code = std::fs::read_to_string(&file).unwrap();
        // Inline test modules may use anything.
        let code = code.split("#[cfg(test)]").next().unwrap_or("");
        let name = file.strip_prefix(&src).unwrap().display();
        if code.contains("gpui_kit") || code.contains("gpui::") {
            problems.push(format!("{name} uses GPUI"));
        }
        for used in crate_modules(code) {
            if used != "mail" {
                problems.push(format!("{name} uses crate::{used}"));
            }
        }
    }
    assert!(problems.is_empty(), "{}", problems.join("\n"));
}
