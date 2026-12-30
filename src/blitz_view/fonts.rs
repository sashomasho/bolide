//! The fonts Blitz lays mail out with.

use blitz_dom::FontContext;
use parley::fontique::{FamilyId, GenericFamily};

/// The generic families text falls back to (those Blitz maps CSS onto).
const TEXT_FAMILIES: [GenericFamily; 6] = [
    GenericFamily::Serif,
    GenericFamily::SansSerif,
    GenericFamily::Monospace,
    GenericFamily::Cursive,
    GenericFamily::Fantasy,
    GenericFamily::SystemUi,
];

/// The system's fonts, with the emoji font second in each text family.
///
/// Parley looks for an emoji in the text's families before the `emoji`
/// one, and fontconfig's `sans-serif` list can reach a black-and-white
/// font covering emoji (Unifont Upper) long before the color one. Browsers
/// ask for a color font first; this has the same effect for any font the
/// text's first one lacks.
pub(super) fn font_context() -> FontContext {
    let mut ctx = FontContext::new();
    let Some(emoji) = ctx.collection.generic_families(GenericFamily::Emoji).next() else {
        return ctx;
    };
    for generic in TEXT_FAMILIES {
        let families: Vec<FamilyId> = ctx.collection.generic_families(generic).collect();
        if let Some(families) = emoji_second(families, emoji) {
            ctx.collection
                .set_generic_families(generic, families.into_iter());
        }
    }
    ctx
}

/// The family the system uses for `monospace`.
pub fn system_monospace() -> Option<String> {
    let mut fonts = FontContext::new().collection;
    let family = fonts.generic_families(GenericFamily::Monospace).next()?;
    fonts.family_name(family).map(str::to_string)
}

/// `families` with `emoji` moved (or added) right after the first, or
/// `None` when it is already first or the list is empty.
pub(super) fn emoji_second(mut families: Vec<FamilyId>, emoji: FamilyId) -> Option<Vec<FamilyId>> {
    if families.first().is_none_or(|&f| f == emoji) {
        return None;
    }
    families.retain(|&f| f != emoji);
    families.insert(1, emoji);
    Some(families)
}
