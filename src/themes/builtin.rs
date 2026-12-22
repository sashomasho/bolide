//! The built-in palettes: Catppuccin and Tokyo Night flavors.

use std::borrow::Cow;

use super::*;

/// The schemes, then short names for some.
pub static PALETTES: &[Palette] = &[
    tokyonight("tokyonight-night", true, &NIGHT),
    tokyonight("tokyonight-storm", true, &STORM),
    tokyonight("tokyonight-day", false, &DAY),
    catppuccin("catppuccin-mocha", true, &MOCHA),
    catppuccin("catppuccin-macchiato", true, &MACCHIATO),
    catppuccin("catppuccin-frappe", true, &FRAPPE),
    catppuccin("catppuccin-latte", false, &LATTE),
];

/// Catppuccin (https://catppuccin.com/palette), from its named colours.
struct Catppuccin {
    base: u32,
    mantle: u32,
    crust: u32,
    surface0: u32,
    surface1: u32,
    surface2: u32,
    overlay2: u32,
    text: u32,
    blue: u32,
    /// The accent Catppuccin's own app ports use by default.
    mauve: u32,
    sapphire: u32,
    peach: u32,
    red: u32,
    green: u32,
}

const fn catppuccin(name: &'static str, dark: bool, c: &Catppuccin) -> Palette {
    Palette {
        name: Cow::Borrowed(name),
        dark,
        bg: c.base,
        fg: c.text,
        muted: c.overlay2,
        border: if dark { c.surface0 } else { c.crust },
        sel_bg: mix(c.mauve, if dark { 20 } else { 16 }, c.base),
        accent: c.mauve,
        on_accent: if dark { c.crust } else { 0xffffff },
        bar_bg: c.mantle,
        overlay_bg: if dark { c.surface0 } else { c.base },
        overlay_border: if dark { c.surface2 } else { c.surface1 },
        link: c.blue,
        red: c.red,
        orange: c.peach,
        green: c.green,
        cyan: c.sapphire,
    }
}

const MOCHA: Catppuccin = Catppuccin {
    base: 0x1e1e2e,
    mantle: 0x181825,
    crust: 0x11111b,
    surface0: 0x313244,
    surface1: 0x45475a,
    surface2: 0x585b70,
    overlay2: 0x9399b2,
    text: 0xcdd6f4,
    blue: 0x89b4fa,
    mauve: 0xcba6f7,
    sapphire: 0x74c7ec,
    peach: 0xfab387,
    red: 0xf38ba8,
    green: 0xa6e3a1,
};

const MACCHIATO: Catppuccin = Catppuccin {
    base: 0x24273a,
    mantle: 0x1e2030,
    crust: 0x181926,
    surface0: 0x363a4f,
    surface1: 0x494d64,
    surface2: 0x5b6078,
    overlay2: 0x939ab7,
    text: 0xcad3f5,
    blue: 0x8aadf4,
    mauve: 0xc6a0f6,
    sapphire: 0x7dc4e4,
    peach: 0xf5a97f,
    red: 0xed8796,
    green: 0xa6da95,
};

const FRAPPE: Catppuccin = Catppuccin {
    base: 0x303446,
    mantle: 0x292c3c,
    crust: 0x232634,
    surface0: 0x414559,
    surface1: 0x51576d,
    surface2: 0x626880,
    overlay2: 0x949cbb,
    text: 0xc6d0f5,
    blue: 0x8caaee,
    mauve: 0xca9ee6,
    sapphire: 0x85c1dc,
    peach: 0xef9f76,
    red: 0xe78284,
    green: 0xa6d189,
};

const LATTE: Catppuccin = Catppuccin {
    base: 0xeff1f5,
    mantle: 0xe6e9ef,
    crust: 0xdce0e8,
    surface0: 0xccd0da,
    surface1: 0xbcc0cc,
    surface2: 0xacb0be,
    overlay2: 0x7c7f93,
    text: 0x4c4f69,
    blue: 0x1e66f5,
    mauve: 0x8839ef,
    sapphire: 0x209fb5,
    peach: 0xfe640b,
    red: 0xd20f39,
    green: 0x40a02b,
};

/// Tokyo Night (folke/tokyonight.nvim), from its named colours.
struct TokyoNight {
    bg: u32,
    bg_dark: u32,
    border: u32,
    visual: u32,
    popup: u32,
    popup_border: u32,
    fg: u32,
    dark5: u32,
    blue: u32,
    cyan: u32,
    orange: u32,
    red: u32,
    green: u32,
}

const fn tokyonight(name: &'static str, dark: bool, c: &TokyoNight) -> Palette {
    Palette {
        name: Cow::Borrowed(name),
        dark,
        bg: c.bg,
        fg: c.fg,
        muted: c.dark5,
        border: c.border,
        sel_bg: c.visual,
        accent: c.blue,
        on_accent: if dark { c.bg_dark } else { 0xffffff },
        bar_bg: c.bg_dark,
        overlay_bg: c.popup,
        overlay_border: c.popup_border,
        link: c.blue,
        red: c.red,
        orange: c.orange,
        green: c.green,
        cyan: c.cyan,
    }
}

const NIGHT: TokyoNight = TokyoNight {
    bg: 0x1a1b26,
    bg_dark: 0x16161e,
    border: 0x292e42,
    visual: 0x283457,
    popup: 0x24283b,
    popup_border: 0x3b4261,
    fg: 0xc0caf5,
    dark5: 0x737aa2,
    blue: 0x7aa2f7,
    cyan: 0x7dcfff,
    orange: 0xff9e64,
    red: 0xf7768e,
    green: 0x9ece6a,
};

const STORM: TokyoNight = TokyoNight {
    bg: 0x24283b,
    bg_dark: 0x1f2335,
    border: 0x2f344d,
    visual: 0x2e3c64,
    popup: 0x2f3549,
    popup_border: 0x414868,
    ..NIGHT
};

const DAY: TokyoNight = TokyoNight {
    bg: 0xe1e2e7,
    bg_dark: 0xd0d5e3,
    border: 0xc4c8da,
    visual: 0xb7c1e3,
    popup: 0xeceef3,
    popup_border: 0xa8aecb,
    fg: 0x3760bf,
    dark5: 0x68709a,
    blue: 0x2e7de9,
    cyan: 0x007197,
    orange: 0xb15c00,
    red: 0xf52a65,
    green: 0x587539,
};
