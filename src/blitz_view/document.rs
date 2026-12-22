//! Building the Blitz document from mail HTML: parsing, user-agent styles and remote images.

use blitz_dom::{DocumentConfig, FontContext, UserAgentStylesheet};
use blitz_html::HtmlDocument;
use blitz_traits::shell::{ColorScheme, Viewport};
use find_highlight::apply_dom_find_highlights;
use net::{EmailNavigationProvider, EmailNetProvider, NetResourceCache};
use std::sync::{Arc, Mutex, atomic::AtomicU64};

use super::*;

pub(super) fn email_ua_stylesheets() -> Vec<UserAgentStylesheet> {
    static EMAIL_HTML5_UA: std::sync::LazyLock<UserAgentStylesheet> =
        std::sync::LazyLock::new(|| {
            // Standard HTML5 §15.3.9 / §15.3.10 presentational float and centering
            // rules missing from blitz-dom 0.3.0-beta.7's default UA sheet (newsletter
            // wrappers are `<table width="640" align="center">`). Keeping them in the
            // UA origin lets responsive author CSS (`float: none !important`) win.
            UserAgentStylesheet::parse(
                r#"
                /* Mail that names no font: sans-serif, as mail clients show
                   it (Blitz's default, like a browser's, is serif). */
                html { font-family: sans-serif; }
                table[align="left" i]  { float: left; }
                table[align="right" i] { float: right; }
                table[align="center" i] { margin-left: auto; margin-right: auto; }
                /* Images no wider than their box, as mail clients show
                   them: an Outlook card puts a 220px photo in a 175px cell. */
                img { max-width: 100%; }
                img[align="left" i]    { float: left; }
                img[align="right" i]   { float: right; }
                /* Find in thread, as in notmuch-tauri. inline-block: Blitz
                   paints an inline element's background only, without the
                   rounded corners and the ring. */
                mark.gpui-find {
                    display: inline-block !important;
                    background-color: #ffe066 !important;
                    color: #000000 !important;
                    border-radius: 2px;
                    box-shadow: 0 0 0 1px #e0b800 !important;
                }
                mark.gpui-find-cur {
                    background-color: #ff9632 !important;
                    color: #000000 !important;
                    box-shadow: 0 0 0 2px #e06c00 !important;
                }
                "#,
            )
        });
    vec![UserAgentStylesheet::default_sheet(), EMAIL_HTML5_UA.clone()]
}

/// Prevent `blitz-html`'s XHTML sniffer from parsing `text/html` emails with
/// `xml5ever`.
///
/// Many email templates (Alertmanager, Mailgun, Exchange, SendGrid) include a
/// legacy `<!DOCTYPE html PUBLIC "-//W3C//DTD XHTML 1.0 ...">` or
/// `<html xmlns="http://www.w3.org/1999/xhtml">` preamble while still using
/// HTML void elements like `<br>`, `<meta>`, `<img>`, and `<hr>` without `/>`.
/// Real browsers always parse `text/html` as HTML5; `xml5ever` treats `<br>` as
/// an unclosed container and swallows every following line inside it.
pub(super) fn force_html5_parsing(html: &str) -> std::borrow::Cow<'_, str> {
    let trimmed = html.trim_start_matches('\u{feff}').trim_start();
    let starts_xml = trimmed.starts_with("<?xml");
    let starts_xhtml_doctype = trimmed
        .get(..9)
        .is_some_and(|p| p.eq_ignore_ascii_case("<!doctype"))
        && trimmed
            .lines()
            .next()
            .is_some_and(|line| line.to_ascii_lowercase().contains("xhtml"));
    let starts_xhtml_root = trimmed
        .get(..5)
        .is_some_and(|p| p.eq_ignore_ascii_case("<html"))
        && trimmed.find('>').is_some_and(|end| {
            let tag = &trimmed[..end];
            tag.contains("xmlns=\"http://www.w3.org/1999/xhtml\"")
                || tag.contains("xmlns='http://www.w3.org/1999/xhtml'")
        });

    if !starts_xml && !starts_xhtml_doctype && !starts_xhtml_root {
        return std::borrow::Cow::Borrowed(html);
    }

    let mut rest = trimmed;
    if rest.starts_with("<?xml")
        && let Some(end) = rest.find("?>")
    {
        rest = rest[end + 2..].trim_start();
    }
    if rest
        .get(..9)
        .is_some_and(|p| p.eq_ignore_ascii_case("<!doctype"))
        && let Some(end) = rest.find('>')
    {
        rest = rest[end + 1..].trim_start();
    }

    // Putting `<!DOCTYPE html>\n` on its own first line bypasses all three of
    // `blitz-html`'s XHTML checks and forces `html5ever` standards-mode parsing
    // while preserving every attribute on `<html>`, `<head>`, and `<body>`.
    let mut out = String::with_capacity("<!DOCTYPE html>\n".len() + rest.len());
    out.push_str("<!DOCTYPE html>\n");
    out.push_str(rest);
    std::borrow::Cow::Owned(out)
}

impl BlitzMailView {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn build_document(
        rt: &tokio::runtime::Runtime,
        font_ctx: &FontContext,
        net_cache: NetResourceCache,
        html: &str,
        allow_remote_images: bool,
        net_version: Arc<AtomicU64>,
        pending_nav: Arc<Mutex<Vec<String>>>,
        physical_size: (u32, u32),
        scale: f32,
        zoom: f32,
    ) -> HtmlDocument {
        let _guard = rt.enter();
        let net_provider = Arc::new(EmailNetProvider::new(
            allow_remote_images,
            net_version,
            net_cache,
        ));
        let nav_provider = Arc::new(EmailNavigationProvider {
            pending: pending_nav,
        });
        let html = force_html5_parsing(html);
        let mut doc = HtmlDocument::from_html(
            &html,
            DocumentConfig {
                viewport: Some(Viewport {
                    window_size: physical_size,
                    hidpi_scale: scale,
                    color_scheme: ColorScheme::Light,
                    zoom,
                }),
                base_url: Some(BASE_URL.to_string()),
                ua_stylesheets: email_ua_stylesheets(),
                net_provider: Some(net_provider),
                navigation_provider: Some(nav_provider),
                font_ctx: Some(font_ctx.clone()),
                ..Default::default()
            },
        );
        // Apply any synchronously-replayed cached resources (and inline data:
        // URIs) immediately so the very first layout/paint already has all images.
        doc.handle_messages();
        doc
    }

    pub fn set_allow_remote_images(&mut self, allow: bool, cx: &mut Context<Self>) {
        if self
            .guard(|this| this.set_allow_remote_images_unguarded(allow, cx))
            .is_none()
        {
            cx.notify();
        }
    }

    fn set_allow_remote_images_unguarded(&mut self, allow: bool, cx: &mut Context<Self>) {
        if self.allow_remote_images == allow {
            return;
        }
        self.allow_remote_images = allow;
        let zoom = effective_html_zoom(cx) * self.fit;
        self.zoom = zoom;
        let phys_w = ((self.layout_size.0 as f32) * self.scale_factor)
            .round()
            .max(1.0) as u32;
        let phys_h = match self.sizing {
            BlitzSizing::FillViewport => ((self.layout_size.1 as f32) * self.scale_factor)
                .round()
                .max(1.0) as u32,
            BlitzSizing::AutoHeight => (AUTO_LAYOUT_VIEWPORT_H_CSS * self.scale_factor)
                .round()
                .max(1.0) as u32,
        };
        self.find_mark_nodes.clear();
        self.doc = Self::build_document(
            &self.rt,
            &self.font_ctx,
            self.net_cache.clone(),
            &self.html,
            allow,
            self.net_version.clone(),
            self.pending_nav.clone(),
            (phys_w, phys_h),
            self.scale_factor,
            zoom,
        );
        if !self.find_query.is_empty() {
            let _guard = self.rt.enter();
            self.find_mark_nodes =
                apply_dom_find_highlights(&mut self.doc, &self.find_query, self.find_active_match);
        }
        self.rendered_size = (0, 0);
        self.dirty = true;
        cx.notify();
    }
}
