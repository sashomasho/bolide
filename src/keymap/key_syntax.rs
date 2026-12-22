//! Key sequence syntax: keys as users write them, in GPUI's or notmuch-tauri's
//! (Emacs) notation, normalized for `KeyBinding::load`.

use super::*;

/// Normalize a user-supplied key sequence (supporting both GPUI syntax like
/// `"ctrl-d"`, `"shift-g"`, `"pagedown"` and `notmuch-tauri`/Emacs shorthands
/// like `"C-d"`, `"G"`, `"M-1"`, `"S-Tab"`, `"ArrowDown"`, `"Esc"`, `"g T"`)
/// into GPUI's `KeyBinding::load` syntax.
pub fn normalize_key_sequence(spec: &str) -> Result<String, String> {
    let tokens: Vec<&str> = spec.split_whitespace().collect();
    if tokens.is_empty() {
        return Err("empty key binding".to_string());
    }
    let out: Vec<String> = tokens.into_iter().map(normalize_single_key).collect();
    Ok(out.join(" "))
}

fn normalize_single_key(raw: &str) -> String {
    let mut rest = raw;
    let mut ctrl = false;
    let mut alt = false;
    let mut shift = false;
    let mut cmd = false;

    loop {
        if let Some(r) = rest
            .strip_prefix("C-")
            .or_else(|| rest.strip_prefix("Ctrl-"))
            .or_else(|| rest.strip_prefix("ctrl-"))
            .or_else(|| rest.strip_prefix("CTRL-"))
        {
            ctrl = true;
            rest = r;
        } else if let Some(r) = rest
            .strip_prefix("M-")
            .or_else(|| rest.strip_prefix("Alt-"))
            .or_else(|| rest.strip_prefix("alt-"))
            .or_else(|| rest.strip_prefix("ALT-"))
        {
            alt = true;
            rest = r;
        } else if let Some(r) = rest
            .strip_prefix("S-")
            .or_else(|| rest.strip_prefix("Shift-"))
            .or_else(|| rest.strip_prefix("shift-"))
            .or_else(|| rest.strip_prefix("SHIFT-"))
        {
            shift = true;
            rest = r;
        } else if let Some(r) = rest
            .strip_prefix("Cmd-")
            .or_else(|| rest.strip_prefix("cmd-"))
            .or_else(|| rest.strip_prefix("Super-"))
            .or_else(|| rest.strip_prefix("super-"))
        {
            cmd = true;
            rest = r;
        } else {
            break;
        }
    }

    let key = if rest.len() == 1 && rest.as_bytes()[0].is_ascii_uppercase() {
        shift = true;
        rest.to_ascii_lowercase()
    } else {
        match rest.to_ascii_lowercase().as_str() {
            "arrowdown" => "down".to_string(),
            "arrowup" => "up".to_string(),
            "arrowleft" => "left".to_string(),
            "arrowright" => "right".to_string(),
            "esc" => "escape".to_string(),
            "pgdn" => "pagedown".to_string(),
            "pgup" => "pageup".to_string(),
            "return" => "enter".to_string(),
            "del" => "delete".to_string(),
            // Preserve exact punctuation (`*`, `?`, `$`, `/`, `-`, `=`, `+`, `_`)
            // and lowercase named keys (`Enter`, `Space`, `Tab`, `Home`, `End`, `F1`..).
            other if rest.len() > 1 => other.to_string(),
            _ => rest.to_string(),
        }
    };

    let mut parts = Vec::with_capacity(5);
    if ctrl {
        parts.push("ctrl");
    }
    if alt {
        parts.push("alt");
    }
    if shift {
        parts.push("shift");
    }
    if cmd {
        parts.push("cmd");
    }
    parts.push(&key);
    parts.join("-")
}
