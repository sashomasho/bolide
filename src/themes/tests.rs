use super::menu::label;
use super::*;
use std::sync::Arc;

fn user(src: &str) -> (Vec<Arc<Palette>>, Vec<String>) {
    let val: toml::Value = toml::from_str(src).unwrap();
    let mut errors = Vec::new();
    let themes = parse_user_themes(
        val.get("themes").unwrap(),
        std::path::Path::new("."),
        &mut errors,
    );
    (themes, errors)
}

#[::core::prelude::v1::test]
fn user_theme_derives_what_it_leaves_out() {
    let (themes, errors) = user(
        r##"
            [themes.Gruvbox]
            bg = "#282828"
            fg = "#ebdbb2"
            accent = "#d79921"
            red = "#fb4934"
            "##,
    );
    assert!(errors.is_empty(), "{errors:?}");
    let p = &themes[0];
    assert_eq!(p.name, "gruvbox");
    assert!(p.dark, "a dark bg makes a dark theme");
    assert_eq!(
        (p.bg, p.fg, p.accent, p.red),
        (0x282828, 0xebdbb2, 0xd79921, 0xfb4934)
    );
    assert_eq!(p.border, mix(0xebdbb2, 15, 0x282828));
    assert_eq!(p.sel_bg, mix(0xd79921, 20, 0x282828));
    assert_eq!(p.link, 0xd79921, "links take the accent");
    assert_eq!(p.green, 0x9ece6a, "dark status colours by default");

    let (themes, _) = user("[themes.paper]\nbg = \"#fafafa\"\nfg = \"#333\"\naccent = \"#0a6\"\n");
    assert!(!themes[0].dark);
    assert_eq!(themes[0].fg, 0x333333);
}

#[::core::prelude::v1::test]
fn user_theme_on_a_base_keeps_the_shades_that_still_fit() {
    let mocha = find("catppuccin-mocha").unwrap();
    let (themes, errors) = user("[themes.mine]\nbase = \"catppuccin\"\n");
    assert!(errors.is_empty(), "{errors:?}");
    assert_eq!(
        *themes[0],
        Palette {
            name: "mine".into(),
            ..mocha.clone()
        }
    );

    // A new accent: the surfaces stay Mocha's, the selection follows the accent.
    let (themes, _) = user("[themes.mine]\nbase = \"catppuccin-mocha\"\naccent = \"#a6e3a1\"\n");
    let p = &themes[0];
    assert_eq!(
        (p.border, p.bar_bg, p.muted),
        (mocha.border, mocha.bar_bg, mocha.muted)
    );
    assert_eq!(p.sel_bg, mix(0xa6e3a1, 20, mocha.bg));
    assert_eq!((p.link, p.red), (mocha.link, mocha.red));

    // A new background: the surfaces are mixed again; it's still dark.
    let (themes, _) = user("[themes.mine]\nbase = \"catppuccin-mocha\"\nbg = \"#000000\"\n");
    assert!(themes[0].dark);
    assert_eq!(themes[0].border, mix(mocha.fg, 15, 0x000000));
}

#[::core::prelude::v1::test]
fn user_theme_problems_are_reported() {
    let (themes, errors) = user(
        r##"
            [themes.dark]
            bg = "#000000"
            [themes.tokyonight]
            base = "catppuccin"
            [themes.half]
            bg = "#101010"
            [themes.odd]
            base = "solarized"
            [themes.typo]
            base = "catppuccin"
            accent = "blue"
            backgroud = "#000000"
            "##,
    );
    assert_eq!(
        themes.iter().map(|p| p.name.as_ref()).collect::<Vec<_>>(),
        ["typo"]
    );
    let all = errors.join("\n");
    for needle in [
        "\"dark\" is a built-in theme",
        "\"tokyonight\" is a built-in theme",
        "[themes.half]` needs bg, fg and accent",
        "[themes.odd]` base must be one of",
        "accent must be a colour",
        "unknown key `backgroud`",
    ] {
        assert!(all.contains(needle), "missing {needle:?} in:\n{all}");
    }
    // The bad accent fell back to the base's.
    assert_eq!(themes[0].accent, find("catppuccin").unwrap().accent);
}

#[::core::prelude::v1::test]
fn user_theme_from_a_base16_scheme() {
    let dir = std::env::temp_dir().join(format!("bolide-base16-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let slots: String = (0..16)
        .map(|i| format!("  base0{i:X}: \"#{:06x}\"\n", 0x101010 * i as u32))
        .collect();
    std::fs::write(
        dir.join("grey.yaml"),
        format!("system: base16\nvariant: light\npalette:\n{slots}"),
    )
    .unwrap();
    let parse = |src: &str| {
        let val: toml::Value = toml::from_str(src).unwrap();
        let mut errors = Vec::new();
        let themes = parse_user_themes(val.get("themes").unwrap(), &dir, &mut errors);
        (themes, errors)
    };

    // From the file (relative to the config's folder): the slots by the
    // guide, `variant` for dark.
    let (themes, errors) = parse("[themes.grey]\nbase16 = \"grey.yaml\"\n");
    assert!(errors.is_empty(), "{errors:?}");
    let p = &themes[0];
    assert!(!p.dark, "the file says light");
    assert_eq!(
        (p.bg, p.fg, p.accent, p.sel_bg),
        (0x000000, 0x505050, 0xd0d0d0, 0x202020)
    );

    // Inline slots win over the file's; the accent can name a slot, and
    // the selection stays base02.
    let (themes, errors) = parse(
        "[themes.grey]\nbase16 = \"grey.yaml\"\nbase0D = \"#0000ff\"\naccent = \"base0E\"\nselection = \"base03\"\n",
    );
    assert!(errors.is_empty(), "{errors:?}");
    let p = &themes[0];
    assert_eq!((p.accent, p.link, p.sel_bg), (0xe0e0e0, 0x0000ff, 0x303030));

    // Only inline slots, all 16.
    let inline: String = (0..16)
        .map(|i| format!("base0{i:X} = \"#{:06x}\"\n", 0x111111 * i as u32))
        .collect();
    let (themes, errors) = parse(&format!("[themes.mine]\n{inline}"));
    assert!(errors.is_empty(), "{errors:?}");
    assert_eq!((themes[0].bg, themes[0].accent), (0x000000, 0xdddddd));
    assert!(themes[0].dark, "black base00, no variant: dark");

    // Problems.
    let (themes, errors) = parse(
        "[themes.a]\nbase16 = \"missing.yaml\"\n[themes.b]\nbase00 = \"#000000\"\n\
         [themes.c]\nbase = \"catppuccin\"\nbase16 = \"grey.yaml\"\n\
         [themes.d]\nbase = \"catppuccin\"\naccent = \"base0E\"\n",
    );
    let all = errors.join("\n");
    for needle in [
        "[themes.a]` base16 \"",
        "[themes.b]` base16 scheme misses base01",
        "[themes.c]`: base and a base16 scheme don't go together",
        "[themes.d]` accent must be a colour like \"#1e1e2e\" (derived",
    ] {
        assert!(all.contains(needle), "missing {needle:?} in:\n{all}");
    }
    assert_eq!(
        themes.iter().map(|p| p.name.as_ref()).collect::<Vec<_>>(),
        ["d"]
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[::core::prelude::v1::test]
fn menu_labels_read_as_names() {
    assert_eq!(label("catppuccin-mocha"), "Catppuccin Mocha");
    assert_eq!(label("catppuccin-frappe"), "Catppuccin Frappé");
    assert_eq!(label("tokyonight-storm"), "Tokyo Night Storm");
    assert_eq!(label("tokyonight-night"), "Tokyo Night");
}

#[::core::prelude::v1::test]
fn mixes_like_css_color_mix() {
    assert_eq!(mix(0xffffff, 100, 0x000000), 0xffffff);
    assert_eq!(mix(0xffffff, 0, 0x000000), 0x000000);
    assert_eq!(mix(0xff0000, 50, 0x0000ff), 0x800080);
    assert_eq!(mix(0x89b4fa, 20, 0x1e1e2e), 0x333c57);
}

#[::core::prelude::v1::test]
fn schemes_are_found_by_name_or_short_name() {
    assert_eq!(find("catppuccin-latte").map(|p| p.dark), Some(false));
    assert_eq!(
        find("tokyonight").map(|p| p.name.as_ref()),
        Some("tokyonight-night")
    );
    assert_eq!(
        find("catppuccin-frappé").map(|p| p.name.as_ref()),
        Some("catppuccin-frappe")
    );
    assert!(find("solarized").is_none());
    // Storm only changes the surfaces.
    let storm = find("tokyonight-storm").unwrap();
    assert_eq!((storm.bg, storm.accent), (0x24283b, 0x7aa2f7));
    // Catppuccin's accent is mauve, as in its own ports; links stay blue.
    let mocha = find("catppuccin").unwrap();
    assert_eq!((mocha.accent, mocha.link), (0xcba6f7, 0x89b4fa));
}
