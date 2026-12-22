use super::*;
use crate::config::AppConfig;
use help::HelpEntry;

#[::core::prelude::v1::test]
fn default_specs_all_parse() {
    for spec in configurable_specs() {
        for key in spec.defaults {
            for token in key.split_whitespace() {
                assert!(
                    Keystroke::parse(token).is_ok(),
                    "failed to parse default key `{key}` (token `{token}`) for `[keys.{}] {}`",
                    spec.scope,
                    spec.name
                );
            }
        }
    }
}

#[::core::prelude::v1::test]
fn normalizes_taurid_and_gpui_key_syntax() {
    assert_eq!(normalize_key_sequence("C-d").unwrap(), "ctrl-d");
    assert_eq!(normalize_key_sequence("M-1").unwrap(), "alt-1");
    assert_eq!(normalize_key_sequence("S-Tab").unwrap(), "shift-tab");
    assert_eq!(normalize_key_sequence("G").unwrap(), "shift-g");
    assert_eq!(normalize_key_sequence("g T").unwrap(), "g shift-t");
    assert_eq!(normalize_key_sequence("ArrowDown").unwrap(), "down");
    assert_eq!(normalize_key_sequence("Esc").unwrap(), "escape");
    assert_eq!(normalize_key_sequence("PageDown").unwrap(), "pagedown");
    assert_eq!(normalize_key_sequence("*").unwrap(), "*");
    assert_eq!(normalize_key_sequence("$").unwrap(), "$");
    assert_eq!(
        normalize_key_sequence("ctrl-shift-=").unwrap(),
        "ctrl-shift-="
    );
}

#[::core::prelude::v1::test]
fn saved_search_keys_skip_invalid_shared_and_taken_keys() {
    use crate::config::SavedSearch;
    let search = |name: &str, key: &str| SavedSearch {
        name: name.to_string(),
        query: format!("tag:{name}"),
        icon: None,
        group: None,
        key: Some(key.to_string()),
    };
    let mut config = AppConfig::default();
    config.searches = vec![
        search("inbox", "g i"),
        search("todo", "g i"),
        search("top", "g"),
        search("spam", "g g"),
        search("work", "g w"),
        search("sent", "G s"),
    ];
    let taken = vec![("g g".to_string(), "[keys.list] top".to_string())];
    let (keys, errors) = saved_search_keys(&config, &taken);
    let bound: Vec<(&str, &str)> = keys
        .iter()
        .map(|k| (k.key.as_str(), k.name.as_str()))
        .collect();
    assert_eq!(
        bound,
        vec![("g i", "inbox"), ("g w", "work"), ("shift-g s", "sent")]
    );
    assert_eq!(errors.len(), 3, "{errors:?}");
    assert!(errors[0].contains("\"todo\"") && errors[0].contains("\"inbox\""));
    assert!(errors[1].contains("\"top\""));
    assert!(errors[2].contains("\"spam\"") && errors[2].contains("[keys.list] top"));
}

#[::core::prelude::v1::test]
fn help_filter_needs_every_word_somewhere_in_the_row() {
    let e = HelpEntry {
        keys: "S",
        description: "Mark spam / not spam (+spam -inbox)",
    };
    let m = |f: &str| help_entry_matches(f, "Thread List", e.keys, e.description);
    assert!(m(""));
    assert!(m("SPAM"));
    assert!(m("spam list"), "section title counts");
    assert!(m("s"), "keys count");
    assert!(!m("spam compose"));
}

#[::core::prelude::v1::test]
fn descendant_context_predicates_match_nested_input() {
    let mut tag_prompt = KeyContext::default();
    tag_prompt.add("TagPrompt");
    let mut query_bar = KeyContext::default();
    query_bar.add("QueryBar");
    let mut input = KeyContext::default();
    input.add("Input");

    let tag_pred = KeyBindingContextPredicate::parse("TagPrompt > Input").unwrap();
    assert!(tag_pred.eval(&[tag_prompt.clone(), input.clone()]));
    assert!(!tag_pred.eval(&[query_bar.clone(), input.clone()]));
    assert!(!tag_pred.eval(&[input.clone()]));

    let query_pred = KeyBindingContextPredicate::parse("QueryBar > Input").unwrap();
    assert!(query_pred.eval(&[query_bar, input.clone()]));
    assert!(!query_pred.eval(&[tag_prompt, input]));
}
