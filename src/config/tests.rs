use super::colors::oklch_to_hsla_in_gamut;
use super::edit::{apply_reorder_searches, apply_set_display_u32, apply_upsert_search};
use super::load::parse_config_str;
use super::*;

#[::core::prelude::v1::test]
fn parses_client_decorations() {
    assert!(!AppConfig::default().client_decorations);

    let parse = |value: &str| {
        parse_config_str(
            &format!("[display]\nclient-decorations = {value}"),
            PathBuf::from("decorations.toml"),
        )
    };
    let on = parse("true");
    assert!(on.errors.is_empty(), "errors: {:?}", on.errors);
    assert!(on.client_decorations);

    let bad = parse("\"yes\"");
    assert_eq!(bad.errors.len(), 1, "errors: {:?}", bad.errors);
    assert!(!bad.client_decorations);
}

#[::core::prelude::v1::test]
fn parses_preview_pane_settings() {
    let def = AppConfig::default();
    assert!(!def.preview_pane);
    assert_eq!(def.preview_list_width_px, DEFAULT_PREVIEW_LIST_WIDTH_PX);
    assert_eq!(def.preview_row_lines, 3);
    assert_eq!(def.preview_row_spacing, RowSpacing::Normal);

    let cfg = parse_config_str(
        r#"
            [display]
            preview-pane = true
            preview-list-width = 520
            preview-row-lines = 2
            preview-row-spacing = "compact"
            preview-read-delay = -1
            "#,
        PathBuf::from("preview.toml"),
    );
    assert!(cfg.errors.is_empty(), "errors: {:?}", cfg.errors);
    assert!(cfg.preview_pane);
    assert_eq!(cfg.preview_list_width_px, 520);
    assert_eq!(cfg.preview_row_lines, 2);
    assert_eq!(cfg.preview_row_spacing, RowSpacing::Compact);
    assert_eq!(cfg.preview_read_delay, -1.0);

    let bad = parse_config_str(
        r#"
            [display]
            preview-pane = "yes"
            preview-list-width = 100
            preview-row-lines = 4
            preview-row-spacing = "airy"
            preview-read-delay = 0.5
            "#,
        PathBuf::from("preview.toml"),
    );
    assert_eq!(bad.errors.len(), 4, "errors: {:?}", bad.errors);
    assert_eq!(bad.preview_row_spacing, RowSpacing::Normal);
    assert_eq!(bad.preview_read_delay, 0.5);
    assert_eq!(bad.preview_list_width_px, DEFAULT_PREVIEW_LIST_WIDTH_PX);
}

#[::core::prelude::v1::test]
fn parses_full_valid_config() {
    let toml = r##"
            [[searches]]
            name = "Inbox"
            query = "tag:inbox"
            icon = "inbox"

            [[searches]]
            query = "tag:todo"
            icon = "bug_report"
            group = "Work"

            [display]
            theme = "dark"
            zoom = 1.2
            html-zoom = 1.15
            font-family = "DejaVu Sans"
            text-font-family = "DejaVu Sans Mono"
            body = "text"
            allow-remote-images = true
            line-spacing = "compact"
            row-separators = false
            sidebar-width = 240
            sidebar-collapsed = true
            hidden-tags = ["inbox", "unread"]

            [tag-colors]
            attachment = 140
            urgent = "#ef4444"
            soft = "#cfc"

            [keys.list]
            archive = "e"
            down = ["j", "ArrowDown"]
            flag = []
        "##;
    let cfg = parse_config_str(toml, PathBuf::from("test.toml"));
    assert!(cfg.errors.is_empty(), "unexpected errors: {:?}", cfg.errors);
    assert_eq!(cfg.searches.len(), 2);
    assert_eq!(cfg.searches[0].name, "Inbox");
    assert_eq!(cfg.searches[0].icon.as_deref(), Some("inbox"));
    assert_eq!(cfg.searches[1].name, "tag:todo");
    assert_eq!(cfg.searches[1].icon.as_deref(), Some("bug"));
    assert_eq!(cfg.searches[1].group.as_deref(), Some("Work"));
    assert_eq!(cfg.theme, ThemePref::Dark);
    assert_eq!(cfg.zoom, Some(1.2));
    assert!((cfg.html_zoom - 1.15).abs() < 1e-5);
    assert_eq!(cfg.font_family.as_deref(), Some("DejaVu Sans"));
    assert_eq!(cfg.text_font_family.as_deref(), Some("DejaVu Sans Mono"));
    assert_eq!(cfg.body, BodyPref::Text);
    assert!(cfg.allow_remote_images);
    assert_eq!(cfg.row_height_px, 26);
    assert!(!cfg.row_separators);
    assert_eq!(cfg.sidebar_width_px, 240);
    assert!(cfg.sidebar_collapsed);
    assert!(cfg.is_tag_hidden("inbox"));
    assert!(cfg.is_tag_hidden("unread"));
    assert!(!cfg.is_tag_hidden("flagged"));
    assert_eq!(
        cfg.tag_colors.get("attachment"),
        Some(&TagColor::Hue(140.0))
    );
    assert_eq!(
        cfg.tag_colors.get("urgent"),
        Some(&TagColor::Exact {
            bg_rgb: 0xef4444,
            dark_text: false
        })
    );
    assert_eq!(
        cfg.tag_colors.get("soft"),
        Some(&TagColor::Exact {
            bg_rgb: 0xccffcc,
            dark_text: true
        })
    );
    assert_eq!(cfg.keys["list"]["archive"], vec!["e"]);
    assert_eq!(cfg.keys["list"]["down"], vec!["j", "ArrowDown"]);
    assert!(cfg.keys["list"]["flag"].is_empty());
}

#[::core::prelude::v1::test]
fn collects_errors_while_keeping_valid_entries() {
    let toml = r##"
            [display]
            theme = "neon"
            zoom = 99
            line-spacing = 38
            unknown-opt = true

            [tag-colors]
            bad_hex = "#12345"
            good_hue = 200
        "##;
    let cfg = parse_config_str(toml, PathBuf::from("bad.toml"));
    assert_eq!(cfg.row_height_px, 38);
    assert_eq!(cfg.tag_colors.get("good_hue"), Some(&TagColor::Hue(200.0)));
    assert_eq!(cfg.errors.len(), 4, "errors: {:?}", cfg.errors);
}

#[::core::prelude::v1::test]
fn parses_hex_colors_and_contrast() {
    assert_eq!(parse_hex_rgb("#c8e6c9"), Some(0xc8e6c9));
    assert_eq!(parse_hex_rgb("#fff"), Some(0xffffff));
    assert_eq!(parse_hex_rgb("#000"), Some(0x000000));
    assert_eq!(parse_hex_rgb("c8e6c9"), None);
    assert!(needs_dark_text(0xc8e6c9));
    assert!(!needs_dark_text(0x1e3a8a));
}

#[::core::prelude::v1::test]
fn hashes_tag_hue_deterministically_and_respects_overrides() {
    // Stable FNV-1a 32-bit modulo 360 values across sessions.
    let h_inbox = tag_hue("inbox");
    let h_teams = tag_hue("teams");
    assert!((0.0..360.0).contains(&h_inbox));
    assert!((0.0..360.0).contains(&h_teams));
    assert_eq!(h_inbox, tag_hue("inbox"));
    assert_ne!(h_inbox, h_teams);
    // One of twelve evenly spaced steps.
    for tag in ["inbox", "teams", "archive", "alerts", "orders", "test", ""] {
        let h = tag_hue(tag);
        assert_eq!(h % 30.0, 0.0, "{tag}: {h}");
    }

    // Overrides replace the hashed default; other tags keep their hashed color.
    let cfg = parse_config_str(
        r##"
            [tag-colors]
            teams = "#c8e6c9"
            "##,
        PathBuf::from("test.toml"),
    );
    let default_cfg = AppConfig::default();
    assert_eq!(
        cfg.tag_pill_colors("inbox", false),
        default_cfg.tag_pill_colors("inbox", false)
    );
    assert_ne!(
        cfg.tag_pill_colors("teams", false),
        default_cfg.tag_pill_colors("teams", false)
    );
}

#[::core::prelude::v1::test]
fn toml_edit_preserves_comments_when_upserting_searches() {
    let initial = r##"# top comment
[display]
theme = "dark" # inline comment

[[searches]]
name = "Inbox"
query = "tag:inbox"
key = "g i"
"##;
    let mut doc: toml_edit::DocumentMut = initial.parse().unwrap();
    let edited = SavedSearch {
        name: "Inbox".to_string(),
        query: "tag:inbox and not tag:muted".to_string(),
        icon: Some("inbox".to_string()),
        group: Some("Primary".to_string()),
        key: Some("g i".to_string()),
    };
    apply_upsert_search(&mut doc, Some("Inbox"), &edited, &[]).unwrap();
    let added = SavedSearch {
        name: "Alerts".to_string(),
        query: "tag:alerts".to_string(),
        icon: Some("bell".to_string()),
        group: Some("Work".to_string()),
        key: Some("g a".to_string()),
    };
    apply_upsert_search(&mut doc, None, &added, &[]).unwrap();

    let rendered = doc.to_string();
    assert!(rendered.contains("# top comment"));
    assert!(rendered.contains("# inline comment"));
    let reparsed = parse_config_str(&rendered, PathBuf::from("edited.toml"));
    assert!(reparsed.errors.is_empty(), "errors: {:?}", reparsed.errors);
    assert_eq!(reparsed.searches.len(), 2);
    assert_eq!(reparsed.searches[0], edited);
    assert_eq!(reparsed.searches[1], added);

    // Reordering preserves comments and table contents.
    apply_reorder_searches(&mut doc, &["Alerts".to_string(), "Inbox".to_string()], &[]).unwrap();
    let reordered_str = doc.to_string();
    assert!(reordered_str.contains("# top comment"));
    let reparsed2 = parse_config_str(&reordered_str, PathBuf::from("reordered.toml"));
    assert_eq!(reparsed2.searches[0].name, "Alerts");
    assert_eq!(reparsed2.searches[1].name, "Inbox");
}

#[::core::prelude::v1::test]
fn toml_edit_reorders_already_parsed_searches_in_place() {
    // Every `[[searches]]` table here is parsed from disk (so all have explicit
    // `toml_edit` document positions). Swapping them must actually change
    // serialized order rather than reverting to original `position()`.
    let initial = r##"[display]
theme = "dark"

[tag-colors]

[[searches]]
name = "Inbox"
query = "tag:inbox"

[[searches]]
name = "Unread"
query = "tag:unread"

[[searches]]
name = "Flagged"
query = "tag:flagged"
"##;
    let mut doc: toml_edit::DocumentMut = initial.parse().unwrap();
    apply_reorder_searches(
        &mut doc,
        &[
            "Unread".to_string(),
            "Flagged".to_string(),
            "Inbox".to_string(),
        ],
        &[],
    )
    .unwrap();
    let out = doc.to_string();
    let reparsed = parse_config_str(&out, PathBuf::from("reordered.toml"));
    let names: Vec<&str> = reparsed.searches.iter().map(|s| s.name.as_str()).collect();
    assert_eq!(names, vec!["Unread", "Flagged", "Inbox"]);

    apply_set_display_u32(&mut doc, "authors-width", 360).unwrap();
    apply_set_display_u32(&mut doc, "date-width", 110).unwrap();
    let with_widths = parse_config_str(&doc.to_string(), PathBuf::from("widths.toml"));
    assert!(
        with_widths.errors.is_empty(),
        "errors: {:?}",
        with_widths.errors
    );
    assert_eq!(with_widths.authors_width_px, 360);
    assert_eq!(with_widths.date_width_px, 110);
}

#[::core::prelude::v1::test]
fn theme_names_round_trip() {
    for name in ["auto", "light", "dark"]
        .into_iter()
        .chain(crate::themes::names())
    {
        assert_eq!(
            ThemePref::from_name(name, &[])
                .as_ref()
                .map(ThemePref::name),
            Some(name)
        );
    }
    assert_eq!(
        ThemePref::from_name("Catppuccin", &[])
            .as_ref()
            .map(ThemePref::name),
        Some("catppuccin-mocha")
    );
    assert_eq!(ThemePref::from_name("solarized", &[]), None);
}

#[::core::prelude::v1::test]
fn display_theme_can_name_a_user_theme() {
    let cfg = parse_config_str(
        "[display]\ntheme = \"Mine\"\n[themes.mine]\nbase = \"tokyonight-day\"\naccent = \"#8839ef\"\n",
        PathBuf::from("t.toml"),
    );
    assert!(cfg.errors.is_empty(), "{:?}", cfg.errors);
    match &cfg.theme {
        ThemePref::Named(p) => assert_eq!(
            (p.name.as_ref(), p.dark, p.accent),
            ("mine", false, 0x8839ef)
        ),
        other => panic!("{other:?}"),
    }
    assert_eq!(cfg.user_themes.len(), 1);

    let bad = parse_config_str(
        "[display]\ntheme = \"nope\"\n[themes.mine]\nbase = \"dark\"\n",
        PathBuf::from("t.toml"),
    );
    assert_eq!(bad.theme, ThemePref::Auto);
}

#[::core::prelude::v1::test]
fn named_themes_are_read_and_unknown_ones_listed() {
    let theme = |name: &str| {
        let cfg = parse_config_str(
            &format!("[display]\ntheme = \"{name}\"\n"),
            PathBuf::from("t.toml"),
        );
        (cfg.theme, cfg.errors)
    };
    match theme("Catppuccin-Latte") {
        (ThemePref::Named(p), errors) => {
            assert_eq!(p.name, "catppuccin-latte");
            assert!(errors.is_empty(), "{errors:?}");
        }
        other => panic!("{other:?}"),
    }
    let (pref, errors) = theme("solarized");
    assert_eq!(pref, ThemePref::Auto);
    assert!(errors[0].contains("tokyonight-storm"), "{}", errors[0]);
}

#[::core::prelude::v1::test]
fn status_tags_without_an_icon_are_reported() {
    let cfg = parse_config_str(
        r##"
            [display]
            status-icons = ["inbox", "flagged", "todo|later", "todo"]
            [tag-icons]
            later = "clock"
            "##,
        PathBuf::from("icons.toml"),
    );
    // inbox and flagged are built in, later is set; todo is reported once.
    assert_eq!(cfg.errors.len(), 1, "errors: {:?}", cfg.errors);
    assert!(
        cfg.errors[0].contains("tag `todo` has no icon"),
        "{}",
        cfg.errors[0]
    );
    assert_eq!(cfg.tag_icon("flagged"), "star");
}

#[::core::prelude::v1::test]
fn slotted_tags_lose_their_pill_and_tag_icons_replace_pills() {
    let cfg = parse_config_str(
        r##"
        [display]
        hidden-tags = []
        status-icons = ["flagged|replied", "inbox"]
        [tag-icons]
        flagged = "star"
            work = "briefcase"
        "##,
        PathBuf::from("icons.toml"),
    );
    assert!(cfg.errors.is_empty(), "errors: {:?}", cfg.errors);
    // A status slot shows them already.
    assert!(
        cfg.is_tag_hidden("flagged") && cfg.is_tag_hidden("replied") && cfg.is_tag_hidden("inbox")
    );
    // No slot: an icon in the pill strip, or the pill.
    assert!(!cfg.is_tag_hidden("work"));
    assert_eq!(cfg.pill_icon("work"), Some("briefcase"));
    assert_eq!(
        cfg.pill_icon("attachment"),
        None,
        "built-in icons don't replace pills"
    );
    assert_eq!(cfg.pill_icon("other"), None);
}

#[::core::prelude::v1::test]
fn parses_tag_icons_status_slots_and_hidden_tags_defaults() {
    // Default config hides standard status/unread tags and provides 4 status slots.
    let def = AppConfig::default();
    assert!(def.is_tag_hidden("inbox"));
    assert!(def.is_tag_hidden("unread"));
    assert!(def.is_tag_hidden("attachment"));
    assert!(!def.is_tag_hidden("work"));
    assert_eq!(def.status_icons.len(), 4);
    assert_eq!(def.tag_icon("inbox"), "inbox");
    assert_eq!(def.tag_icon("attachment"), "paperclip");
    assert_eq!(def.tag_icon("signed"), "shield-check");
    assert_eq!(def.tag_icon("custom-unknown"), "tag");

    let tags = vec![
        "inbox".to_string(),
        "passed".to_string(),
        "signed".to_string(),
        "encrypted".to_string(),
    ];
    let resolved = def.resolve_status_slots(&tags);
    // Slot 0: inbox, Slot 1: replied|passed -> passed, Slot 2: attachment -> None, Slot 3: encrypted|signed -> encrypted
    assert_eq!(
        resolved,
        vec![
            Some(("inbox", "inbox")),
            Some(("passed", "forward")),
            None,
            Some(("encrypted", "lock")),
        ]
    );

    // Explicit `hidden-tags = []`, custom `status-icons`, `icon-colors = "none"`, and Material aliases in `[tag-icons]`.
    let cfg = parse_config_str(
        r##"
            [display]
            hidden-tags = []
            status-icons = ["todo", "replied|passed", "unknown-tag"]
            status-icons-position = "before-tags"
            icon-colors = "none"
            date-position = "end"
            recipients = "full"

            [tag-icons]
            todo = "check_box"
            replied = "reply"
            "##,
        PathBuf::from("icons.toml"),
    );
    // Only the tag with no icon anywhere.
    assert_eq!(cfg.errors.len(), 1, "errors: {:?}", cfg.errors);
    assert!(
        cfg.errors[0].contains("`unknown-tag` has no icon"),
        "{}",
        cfg.errors[0]
    );
    assert!(!cfg.is_tag_hidden("inbox"));
    assert!(!cfg.is_tag_hidden("unread"));
    assert_eq!(cfg.icon_colors, IconColors::None);
    assert_eq!(cfg.status_icons_position, StatusIconsPosition::BeforeTags);
    assert_eq!(cfg.date_position, DatePosition::End);
    assert_eq!(cfg.recipient_form, RecipientForm::Full);
    assert_eq!(cfg.tag_icon("todo"), "square-check");
    let muted = hsla(0.0, 0.0, 0.5, 1.0);
    assert_eq!(cfg.tag_icon_color("todo", muted), muted);

    let custom_tags = vec!["todo".to_string(), "unknown-tag".to_string()];
    assert_eq!(
        cfg.resolve_status_slots(&custom_tags),
        vec![
            Some(("todo", "square-check")),
            None,
            Some(("unknown-tag", "tag")),
        ]
    );
}

#[::core::prelude::v1::test]
fn parses_compose_config_and_key_scope() {
    let cfg = parse_config_str(
        r##"
            [compose]
            sendmail = "msmtp --read-envelope-from"
            sent-folder = "Sent"
            drafts-folder = "Drafts"
            signature = "Best,\nAlex"
            signature-on = true
            editor = "kitty -- nvim %f"

            [compose.sent-folders]
            "Me@Gmail.com" = ""
            "me@work.com" = "work/Sent Items"

            [compose.drafts-folders]
            "me@work.com" = "work/Drafts"

            [compose.signatures]
            "me@work.com" = "Alex\nWork"

            [keys.compose]
            send = "C-Enter"
            "##,
        PathBuf::from("compose.toml"),
    );
    assert!(cfg.errors.is_empty(), "errors: {:?}", cfg.errors);
    assert_eq!(
        cfg.compose.sendmail.as_deref(),
        Some("msmtp --read-envelope-from")
    );
    assert_eq!(cfg.compose.sent_folder.as_deref(), Some("Sent"));
    assert_eq!(cfg.compose.drafts_folder.as_deref(), Some("Drafts"));
    assert_eq!(cfg.compose.signature.as_deref(), Some("Best,\nAlex"));
    assert!(cfg.compose.signature_on);
    assert_eq!(cfg.compose.editor.as_deref(), Some("kitty -- nvim %f"));
    assert_eq!(
        cfg.compose
            .sent_folders
            .get("me@gmail.com")
            .map(String::as_str),
        Some("")
    );
    assert_eq!(
        cfg.compose
            .sent_folders
            .get("me@work.com")
            .map(String::as_str),
        Some("work/Sent Items")
    );
    assert_eq!(
        cfg.compose
            .drafts_folders
            .get("me@work.com")
            .map(String::as_str),
        Some("work/Drafts")
    );
    assert_eq!(
        cfg.compose
            .signatures
            .get("me@work.com")
            .map(String::as_str),
        Some("Alex\nWork")
    );
    assert_eq!(
        cfg.keys.get("compose").and_then(|m| m.get("send")).cloned(),
        Some(vec!["C-Enter".to_string()])
    );
}

#[::core::prelude::v1::test]
fn out_of_gamut_pill_colors_lose_chroma_not_hue_or_lightness() {
    use color::{Oklch, OpaqueColor, Srgb};
    let back = |c: Hsla| {
        let c = Rgba::from(c);
        OpaqueColor::<Srgb>::new([c.r, c.g, c.b])
            .convert::<Oklch>()
            .components
    };
    // Red fits at this lightness and chroma: nothing changes.
    assert_eq!(
        oklch_to_hsla_in_gamut(0.33, 0.09, 30.0),
        oklch_to_hsla(0.33, 0.09, 30.0)
    );
    // Yellow doesn't: it keeps its lightness and hue, with less chroma.
    let [l, c, h] = back(oklch_to_hsla_in_gamut(0.33, 0.09, 90.0));
    assert!((l - 0.33).abs() < 0.005, "lightness {l}");
    assert!((h - 90.0).abs() < 1.0, "hue {h}");
    assert!(c > 0.06 && c < 0.09, "chroma {c}");
}
