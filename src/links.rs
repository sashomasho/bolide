//! Opening links in mail: `mailto:` in a compose tab, web links in the browser.

use gpui_kit::{App, Global};
use std::rc::Rc;

/// Opens a `mailto:` link in the app; `false` if its window is gone.
type OpenMailto = dyn Fn(&str, &mut App) -> bool;

struct MailtoHandler(Rc<OpenMailto>);

impl Global for MailtoHandler {}

/// Have `mailto:` links opened by `handler` from now on. Without one, as when
/// showing a single file, the system opens them.
pub fn handle_mailto(cx: &mut App, handler: impl Fn(&str, &mut App) -> bool + 'static) {
    cx.set_global(MailtoHandler(Rc::new(handler)));
}

/// Open a link clicked in a message, if it is a web or mail link.
pub fn open(url: &str, cx: &mut App) {
    let is = |scheme: &str| {
        url.get(..scheme.len())
            .is_some_and(|start| start.eq_ignore_ascii_case(scheme))
    };
    if is("http://") || is("https://") {
        cx.open_url(url);
    } else if is("mailto:") {
        let handler = cx.try_global::<MailtoHandler>().map(|h| Rc::clone(&h.0));
        let url = url.to_string();
        // The click is still being handled, by a view in the handler's window.
        cx.defer(move |cx| {
            if !handler.is_some_and(|open| open(&url, cx)) {
                cx.open_url(&url);
            }
        });
    }
}
