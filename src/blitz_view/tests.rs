use blitz_dom::{DocumentConfig, Point as DomPoint, UserAgentStylesheet, local_name};
use blitz_traits::net::{Bytes, NetHandler, NetProvider, Request};

use super::document::{email_ua_stylesheets, force_html5_parsing};
use super::find_highlight::{
    apply_dom_find_highlights, clear_dom_find_highlights, update_active_mark_class,
};
use super::fit::MIN_FIT;
use super::fonts::{emoji_second, font_context};
use super::net::EmailNetProvider;
use super::tiles::rasterize;
use super::*;

#[::core::prelude::v1::test]
fn a_panic_in_guarded_code_is_none_and_keeps_what_was_done() {
    let mut n = 0;
    assert_eq!(
        guarded(&mut n, |n| {
            *n += 1;
            *n
        }),
        Some(1)
    );
    assert_eq!(
        guarded(&mut n, |n| {
            *n += 1;
            if *n > 1 {
                panic!("blitz failed");
            }
            *n
        }),
        None
    );
    assert_eq!(n, 2, "the state is left as the panic found it");
}

#[::core::prelude::v1::test]
fn fit_factor_scales_down_only_what_overflows() {
    assert_eq!(fit_factor(400.0, None), 1.0, "unknown width: as is");
    assert_eq!(fit_factor(400.0, Some(380.0)), 1.0, "fits: as is");
    assert_eq!(fit_factor(300.0, Some(600.0)), 0.5);
    assert!((fit_factor(400.0, Some(500.0)) - 0.8).abs() < 1e-6);
    assert_eq!(
        fit_factor(100.0, Some(1000.0)),
        MIN_FIT,
        "never smaller than MIN_FIT"
    );
}

#[::core::prelude::v1::test]
fn an_overflow_that_follows_the_edge_is_not_scaled_away() {
    // Bitbucket's footer: a logo wider than its right-aligned 100px cell.
    // Blitz keeps the cell at 100px, so the logo pokes past the pane's
    // edge by the same amount however the email is scaled. (Images now
    // shrink to their cell: an inline-block box stands in for the logo.)
    let footer = |logo: u32| {
        format!(
            r#"<!DOCTYPE html><html><body style="margin:0"><table width="100%" style="width:100%"><tr>
<td>Unwatch this pull request to stop receiving email updates.</td>
<td width="100" align="right" style="width:100px;text-align:right"><span style="display:inline-block;width:{logo}px;height:18px"></span></td>
</tr></table></body></html>"#
        )
    };
    let overflow_at = |html: &str, zoom: f32| {
        let mut doc = HtmlDocument::from_html(
            html,
            DocumentConfig {
                viewport: Some(Viewport {
                    window_size: (900, 600),
                    hidpi_scale: 1.0,
                    color_scheme: ColorScheme::Light,
                    zoom,
                }),
                ua_stylesheets: email_ua_stylesheets(),
                ..Default::default()
            },
        );
        doc.resolve_frame(Timestamp::from_duration(Duration::ZERO));
        measure_content_width_css(&doc) - 900.0 / zoom
    };

    // The real one is a sliver: clipped, never a reason to scale.
    let real = overflow_at(&footer(126), 1.0);
    assert!(real > 1.0 && real <= OVERFLOW_SLACK_CSS, "{real}");

    // A wider one overflows as much at any scale: scaling gives up.
    let wide = footer(300);
    let (before, after) = (overflow_at(&wide, 1.0), overflow_at(&wide, 0.8));
    assert!(before > OVERFLOW_SLACK_CSS, "{before}");
    assert!(!scaling_helped(before, after), "{before} -> {after}");
}

#[::core::prelude::v1::test]
fn fixed_width_cells_fit_after_scaling_down() {
    // A newsletter footer: ten 35px icon cells with 5px padding each side
    // can't shrink below 450px, whatever the media queries do. Nested in
    // a 100% table, as there, where Blitz's overflow rect misses it.
    let cells = r#"<td width="35" style="padding:0 5px">&nbsp;</td>"#.repeat(10);
    let html = format!(
        r#"<!DOCTYPE html><html><body style="margin:0"><p>Text that wraps.</p>
<table width="100%" cellpadding="0" cellspacing="0"><tr><td>
<table cellpadding="0" cellspacing="0"><tr>{cells}</tr></table>
</td></tr></table></body></html>"#
    );
    let viewport = |zoom: f32| Viewport {
        window_size: (300, 600),
        hidpi_scale: 1.0,
        color_scheme: ColorScheme::Light,
        zoom,
    };
    let mut doc = HtmlDocument::from_html(
        &html,
        DocumentConfig {
            viewport: Some(viewport(1.0)),
            ua_stylesheets: email_ua_stylesheets(),
            ..Default::default()
        },
    );
    doc.resolve_frame(Timestamp::from_duration(Duration::ZERO));
    let wide = measure_content_width_css(&doc);
    assert!(
        (wide - 450.0).abs() < 1.0,
        "overflows the 300px pane: {wide}"
    );

    let fit = fit_factor(300.0, Some(wide));
    assert!((fit - 300.0 / 450.0).abs() < 0.01, "{fit}");
    doc.set_viewport(viewport(fit));
    doc.resolve_frame(Timestamp::from_duration(Duration::ZERO));
    let after = measure_content_width_css(&doc) - 300.0 / fit;
    assert!(after <= 1.0, "fits once scaled");
    assert!(scaling_helped(wide - 300.0, after));
}

#[::core::prelude::v1::test]
fn spacer_cells_size_heroes_by_the_table_width() {
    // MJML's hero: the empty cell's padding gives the row its height, the
    // other cell shows a `cover` background over the whole width.
    let html = r#"<!DOCTYPE html><html><body style="margin:0">
<div style="margin:0 auto;max-width:600px"><table id="t" cellpadding="0" cellspacing="0" style="width:100%"><tr style="vertical-align:top">
<td id="sp" style="width:0.01%;padding-bottom:70%;mso-padding-bottom-alt:0;"> </td>
<td id="hero" style="padding:0;vertical-align:top"><div style="padding:24px">Logo</div></td>
</tr></table></div></body></html>"#;
    let mut doc = HtmlDocument::from_html(
        html,
        DocumentConfig {
            viewport: Some(Viewport {
                window_size: (900, 600),
                hidpi_scale: 1.0,
                color_scheme: ColorScheme::Light,
                zoom: 1.0,
            }),
            ua_stylesheets: email_ua_stylesheets(),
            ..Default::default()
        },
    );
    // As `ensure_rendered` does.
    let layout = |doc: &mut HtmlDocument| {
        doc.resolve_frame(Timestamp::from_duration(Duration::ZERO));
        for _ in 0..2 {
            if !rescue_blitz_table_layout(doc) {
                break;
            }
            doc.set_incremental_layout(false);
            doc.resolve_frame(Timestamp::from_duration(Duration::ZERO));
            doc.set_incremental_layout(true);
        }
    };
    let size = |doc: &HtmlDocument, sel: &str| {
        let id = doc.query_selector(sel).unwrap().unwrap();
        let l = doc.get_node(id).unwrap().final_layout();
        (l.size.width, l.size.height)
    };

    layout(&mut doc);
    assert_eq!(size(&doc, "#sp").0, 0.0, "the spacer takes no width");
    assert_eq!(
        size(&doc, "#hero"),
        (600.0, 420.0),
        "70% of the table's 600px"
    );
    assert!(!rescue_blitz_table_layout(&mut doc), "settled");

    // Narrower: the height follows the new width.
    doc.set_viewport(Viewport {
        window_size: (400, 600),
        hidpi_scale: 1.0,
        color_scheme: ColorScheme::Light,
        zoom: 1.0,
    });
    layout(&mut doc);
    assert_eq!(size(&doc, "#hero"), (400.0, 280.0));
}

#[::core::prelude::v1::test]
fn cached_replays_ask_for_a_repaint() {
    struct Got(Arc<AtomicU64>);
    impl NetHandler for Got {
        fn bytes(self: Box<Self>, _url: String, _bytes: Bytes) {
            self.0.fetch_add(1, Ordering::Relaxed);
        }
        fn error(self: Box<Self>, _url: String, _error: String) {}
    }
    let url = "https://x.test/hero.png";
    let cache = NetResourceCache::default();
    cache
        .lock()
        .unwrap()
        .insert(url.into(), (url.into(), Bytes::from_static(b"png")));
    let version = Arc::new(AtomicU64::new(0));
    let got = Arc::new(AtomicU64::new(0));
    let _rt = tokio::runtime::Runtime::new().unwrap();
    let _guard = _rt.enter();
    let net = EmailNetProvider::new(true, version.clone(), cache);
    net.fetch(
        0,
        Request::get(url.parse().unwrap()),
        Box::new(Got(got.clone())),
    );
    assert_eq!(got.load(Ordering::Relaxed), 1, "served from the cache");
    assert_eq!(
        version.load(Ordering::Relaxed),
        1,
        "and a repaint asked for"
    );
}

#[::core::prelude::v1::test]
fn only_web_mail_and_phone_links_are_shown() {
    assert_eq!(
        shown_link(Some(" https://x.org/a ")).as_deref(),
        Some("https://x.org/a")
    );
    assert_eq!(
        shown_link(Some("MAILTO:a@b.c")).as_deref(),
        Some("MAILTO:a@b.c")
    );
    assert_eq!(shown_link(Some("tel:+1555")).as_deref(), Some("tel:+1555"));
    assert_eq!(shown_link(Some("#top")), None);
    assert_eq!(shown_link(Some("javascript:void(0)")), None);
    assert_eq!(shown_link(Some("cid:part1")), None);
    assert_eq!(shown_link(None), None);
}

#[::core::prelude::v1::test]
fn rescues_display_block_table_cells_without_unhiding_display_none() {
    // Mirrors Alertmanager / Mailgun transactional templates: outer <td> has
    // `display: block !important`, and its height comes from a nested inner
    // <table> (no explicit height on the wrapper <div>), exercising both
    // table-cell rescue and full-subtree box reconstruction.
    let html = r#"<!DOCTYPE html>
<html>
<body style="margin: 0; padding: 0;">
<table style="width: 100%; margin: 0;">
  <tr>
    <td></td>
    <td id="content-cell" width="600" style="display: block !important; max-width: 600px !important; width: 100% !important; margin: 0 auto;">
      <div>
        <table width="100%">
          <tr><td style="padding: 20px;">1 alert for ProbeDown</td></tr>
          <tr><td style="padding: 20px;">Labels<br/>alertname = ProbeDown<br/>severity = critical</td></tr>
        </table>
      </div>
    </td>
    <td id="hidden-cell" style="display: none;">hidden preheader</td>
    <td></td>
  </tr>
</table>
</body>
</html>"#;

    let mut doc = HtmlDocument::from_html(
        html,
        DocumentConfig {
            viewport: Some(Viewport {
                window_size: (900, 800),
                hidpi_scale: 1.0,
                color_scheme: ColorScheme::Light,
                zoom: 1.0,
            }),
            ua_stylesheets: vec![UserAgentStylesheet::default_sheet()],
            ..Default::default()
        },
    );
    let now = Timestamp::from_duration(Duration::ZERO);
    doc.resolve_frame(now);

    // Before rescue, blitz-dom drops the `display: block !important` <td> completely.
    let before_h = measure_content_height_css(&doc);
    assert!(
        before_h <= 48.0,
        "expected unrescued height to collapse, got {before_h}"
    );

    assert!(rescue_blitz_table_layout(&mut doc));
    doc.set_incremental_layout(false);
    doc.resolve_frame(now);
    doc.set_incremental_layout(true);

    // After rescue + full box-tree rebuild, the nested inner table lays out normally.
    let after_h = measure_content_height_css(&doc);
    assert!(
        after_h >= 120.0,
        "expected rescued nested-table height >= 120px, got {after_h}"
    );

    // Second pass should be a no-op, and the hidden cell must stay `display: none`.
    assert!(!rescue_blitz_table_layout(&mut doc));
    let hidden_id = doc
        .query_selector("#hidden-cell")
        .expect("valid selector")
        .expect("#hidden-cell exists");
    assert_eq!(doc.resolved_style_value(hidden_id, "display"), "none");
}

#[::core::prelude::v1::test]
fn forces_html5_parsing_for_xhtml_doctype_emails_with_void_br_tags() {
    let xhtml_email = r#"<!DOCTYPE html PUBLIC "-//W3C//DTD XHTML 1.0 Transitional//EN" "http://www.w3.org/TR/xhtml1/DTD/xhtml1-transitional.dtd"><html xmlns="http://www.w3.org/1999/xhtml">
<body>
<p id="caution" style="color:red;"><small>---- <br>
<em>Caution: external email</em><br>
----</small></p>
<div id="labels"><strong>Labels</strong><br>
alertname = LiveKitManagerDown<br>
severity = critical<br>
</div>
</body>
</html>"#;

    // Normal HTML5 documents are borrowed without allocating.
    let plain_html5 = "<!DOCTYPE html>\n<html><body>Hello<br>world</body></html>";
    assert!(matches!(
        force_html5_parsing(plain_html5),
        std::borrow::Cow::Borrowed(_)
    ));

    // XHTML doctype / xmlns / <?xml?> preambles are normalized to HTML5.
    let forced = force_html5_parsing(xhtml_email);
    assert!(matches!(forced, std::borrow::Cow::Owned(_)));
    assert!(forced.starts_with("<!DOCTYPE html>\n<html xmlns="));

    let mut doc = HtmlDocument::from_html(
        &forced,
        DocumentConfig {
            viewport: Some(Viewport {
                window_size: (800, 600),
                hidpi_scale: 1.0,
                color_scheme: ColorScheme::Light,
                zoom: 1.0,
            }),
            ua_stylesheets: vec![UserAgentStylesheet::default_sheet()],
            ..Default::default()
        },
    );
    doc.resolve_frame(Timestamp::from_duration(Duration::ZERO));

    for (sel, expected_substr) in [
        ("#caution", "Caution: external email"),
        ("#labels", "alertname = LiveKitManagerDown"),
        ("#labels", "severity = critical"),
    ] {
        let id = doc.query_selector(sel).unwrap().unwrap();
        let text = doc
            .get_node(id)
            .and_then(|n| n.element_data())
            .and_then(|e| e.inline_layout_data.as_deref())
            .map(|il| il.text.as_str())
            .unwrap_or("");
        assert!(
            text.contains(expected_substr),
            "expected `{sel}` inline text to contain `{expected_substr}`, got `{text:?}`"
        );
    }
}

#[::core::prelude::v1::test]
fn expands_fixed_height_table_cells_whose_content_overflows() {
    // Mirrors MailerLite newsletter cards: `<td height="100">` wraps a nested
    // table whose wrapped headline is taller than 100px. Per CSS 2.1 §17.5.3,
    // table-cell `height` is a minimum, so the cell must grow rather than let
    // a following white separator table paint over the bottom line.
    let html = r#"<!DOCTYPE html>
<html>
<body style="margin: 0;">
<table width="267" style="width: 267px;">
  <tr>
    <td id="card-cell" height="100" valign="top">
      <table width="100%">
        <tr><td style="font-size: 14px; line-height: 150%;">CATEGORY</td></tr>
        <tr><td height="10"></td></tr>
        <tr><td style="font-size: 18px; line-height: 150%; font-weight: 700;">
          Антикорупционният фонд откри данни за нагласени търгове за мантинели за 108 млн. евро
        </td></tr>
      </table>
    </td>
  </tr>
</table>
</body>
</html>"#;

    let mut doc = HtmlDocument::from_html(
        html,
        DocumentConfig {
            viewport: Some(Viewport {
                window_size: (800, 600),
                hidpi_scale: 1.0,
                color_scheme: ColorScheme::Light,
                zoom: 1.0,
            }),
            ua_stylesheets: vec![UserAgentStylesheet::default_sheet()],
            ..Default::default()
        },
    );
    let now = Timestamp::from_duration(Duration::ZERO);
    doc.resolve_frame(now);

    let cell_id = doc.query_selector("#card-cell").unwrap().unwrap();
    let before_h = doc.get_node(cell_id).unwrap().final_layout().size.height;
    assert!(
        before_h <= 105.0,
        "expected blitz-dom to clamp cell height to ~100px before rescue, got {before_h}"
    );

    assert!(rescue_blitz_table_layout(&mut doc));
    doc.set_incremental_layout(false);
    doc.resolve_frame(now);
    doc.set_incremental_layout(true);

    let after_h = doc.get_node(cell_id).unwrap().final_layout().size.height;
    assert!(
        after_h > 130.0,
        "expected rescued cell to grow to fit wrapped title (>130px), got {after_h}"
    );
    // Second pass should be a no-op once the cell fits its content.
    assert!(!rescue_blitz_table_layout(&mut doc));
}

#[::core::prelude::v1::test]
fn floats_align_left_and_right_tables_side_by_side() {
    let html = r#"<!DOCTYPE html>
<html>
<body style="margin: 0;">
<table width="640" style="width: 640px;">
  <tr>
    <td align="center" style="padding: 0 40px;">
      <table width="100%">
        <tr>
          <td align="center">
            <table id="left-col" align="left" width="267" style="width: 267px;">
              <tr><td height="150">Image</td></tr>
            </table>
            <table id="right-col" align="right" width="267" style="width: 267px;">
              <tr><td height="150">Title</td></tr>
            </table>
          </td>
        </tr>
      </table>
    </td>
  </tr>
</table>
</body>
</html>"#;

    let mut doc = HtmlDocument::from_html(
        html,
        DocumentConfig {
            viewport: Some(Viewport {
                window_size: (900, 600),
                hidpi_scale: 1.0,
                color_scheme: ColorScheme::Light,
                zoom: 1.0,
            }),
            ua_stylesheets: email_ua_stylesheets(),
            ..Default::default()
        },
    );
    doc.resolve_frame(Timestamp::from_duration(Duration::ZERO));

    let left_id = doc.query_selector("#left-col").unwrap().unwrap();
    let right_id = doc.query_selector("#right-col").unwrap().unwrap();
    let left = doc.get_node(left_id).unwrap().final_layout();
    let right = doc.get_node(right_id).unwrap().final_layout();

    assert!(
        (left.location.y - right.location.y).abs() < 2.0,
        "expected left and right tables on the same row, got left.y={} right.y={}",
        left.location.y,
        right.location.y
    );
    assert!(
        right.location.x >= left.location.x + 250.0,
        "expected right table beside left table, got left.x={} right.x={}",
        left.location.x,
        right.location.x
    );
}

#[::core::prelude::v1::test]
fn paints_at_the_viewports_scale_once() {
    // 50 CSS px at 2x (hidpi) x 1.5 (zoom) is 150 device px, not twice that.
    let html = r#"<!DOCTYPE html><html><body style="margin:0;background:#fff">
<div style="width:50px;height:20px;background:#f00"></div></body></html>"#;
    let mut doc = HtmlDocument::from_html(
        html,
        DocumentConfig {
            viewport: Some(Viewport {
                window_size: (400, 200),
                hidpi_scale: 2.0,
                color_scheme: ColorScheme::Light,
                zoom: 1.5,
            }),
            ua_stylesheets: email_ua_stylesheets(),
            ..Default::default()
        },
    );
    doc.resolve_frame(Timestamp::from_duration(Duration::ZERO));
    let mut scene = anyrender::recording::Scene::new();
    blitz_paint::paint_scene(&mut scene, &mut doc, 1.0, 400, 200, 0, 0);
    let mut renderer = VelloCpuImageRenderer::new(400, 200);
    let img = rasterize(&mut renderer, &scene, 400, 200).unwrap();
    let red = |x: u32, y: u32| img.get_pixel(x, y).0 == [0, 0, 255, 255]; // BGRA
    let width = (0..400).filter(|&x| red(x, 10)).count();
    let height = (0..200).filter(|&y| red(10, y)).count();
    assert_eq!((width, height), (150, 60));
}

#[::core::prelude::v1::test]
fn tiles_cover_the_visible_rows() {
    let g = TileGeometry {
        phys_w: 800,
        total_phys_h: 5000,
        total_scale: 2.0,
    };
    assert_eq!(g.count(), 5);
    assert_eq!(g.tile(4), (4096, 904));
    // Scale 2: logical rows 0..400 are px 0..800, all in tile 0.
    assert_eq!(g.tiles_for((0.0, 400.0), 2.0, 0), 0..1);
    assert_eq!(g.tiles_for((0.0, 400.0), 2.0, 1), 0..2);
    // px 1000..2100 spans tiles 0..=2.
    assert_eq!(g.tiles_for((500.0, 1050.0), 2.0, 0), 0..3);
    // Clamped to the document, and nothing visible gives just the overscan.
    assert_eq!(g.tiles_for((2400.0, 9000.0), 2.0, 2), 2..5);
    assert_eq!(g.tiles_for((1200.0, 1200.0), 2.0, 1), 1..3);
}

#[::core::prelude::v1::test]
fn recorded_tiles_match_direct_painting() {
    let html = r#"<!DOCTYPE html><html><body style="margin:0">
<div style="height:300px;background:linear-gradient(#f00,#00f)"></div>
<p style="font:20px sans-serif;color:#333">Hello <b>tiles</b> &mdash; scrolled text</p>
<table align="center" width="200" style="border:2px solid green"><tr><td>cell</td></tr></table>
<div style="height:600px;background:#eee;border-radius:12px;box-shadow:0 0 8px #000"></div>
</body></html>"#;
    let mut doc = HtmlDocument::from_html(
        html,
        DocumentConfig {
            viewport: Some(Viewport {
                window_size: (400, 800),
                hidpi_scale: 1.5,
                color_scheme: ColorScheme::Light,
                zoom: 1.0,
            }),
            ua_stylesheets: email_ua_stylesheets(),
            ..Default::default()
        },
    );
    doc.resolve_frame(Timestamp::from_duration(Duration::ZERO));
    // As the app paints: the scale is the viewport's, no extra zoom.
    let (w, h, scale) = (400u32, 256u32, 1.0f64);
    doc.set_viewport_scroll(DomPoint { x: 0.0, y: 200.0 });

    let mut renderer = VelloCpuImageRenderer::new(w, h);
    let mut direct = Vec::new();
    renderer.render_to_vec(
        |scene| blitz_paint::paint_scene(scene, &mut doc, scale, w, h, 0, 0),
        &mut direct,
    );

    let mut scene = anyrender::recording::Scene::new();
    blitz_paint::paint_scene(&mut scene, &mut doc, scale, w, h, 0, 0);
    let replayed = rasterize(&mut renderer, &scene, w, h).unwrap().into_raw();

    // `rasterize` composites over white and swaps to BGRA; do the same here.
    let mut differing = 0;
    for (d, r) in direct.chunks_exact(4).zip(replayed.chunks_exact(4)) {
        let inv = 255 - d[3];
        let want = [
            d[2].saturating_add(inv),
            d[1].saturating_add(inv),
            d[0].saturating_add(inv),
            255,
        ];
        if want != [r[0], r[1], r[2], r[3]] {
            differing += 1;
        }
    }
    assert!(direct.iter().any(|&b| b != 0), "nothing painted");
    assert_eq!(differing, 0, "replayed tile differs in {differing} px");
}

fn laid_out(html: &str, width: u32) -> HtmlDocument {
    let mut doc = HtmlDocument::from_html(
        html,
        DocumentConfig {
            viewport: Some(Viewport {
                window_size: (width, 600),
                hidpi_scale: 1.0,
                color_scheme: ColorScheme::Light,
                zoom: 1.0,
            }),
            ua_stylesheets: email_ua_stylesheets(),
            ..Default::default()
        },
    );
    doc.resolve_frame(Timestamp::from_duration(Duration::ZERO));
    for _ in 0..2 {
        if !rescue_blitz_table_layout(&mut doc) {
            break;
        }
        doc.set_incremental_layout(false);
        doc.resolve_frame(Timestamp::from_duration(Duration::ZERO));
        doc.set_incremental_layout(true);
    }
    doc
}

fn layout_of(doc: &HtmlDocument, sel: &str) -> LaidOut {
    let id = doc.query_selector(sel).unwrap().unwrap();
    let l = doc.get_node(id).unwrap().final_layout();
    LaidOut {
        y: l.location.y,
        width: l.size.width,
        height: l.size.height,
    }
}

struct LaidOut {
    y: f32,
    width: f32,
    height: f32,
}

#[::core::prelude::v1::test]
fn fixed_width_first_row_cells_stretch_to_fill_the_table() {
    // Outlook's template: a one-column 305px table whose first cell is a
    // 36px badge; the paragraphs below must wrap at 305px, not 36px.
    let html = r#"<!DOCTYPE html><html><body style="margin:0">
<table id="t" cellspacing="0" cellpadding="0" style="width:305px">
<tr><td id="badge" style="width:36px;height:36px"></td></tr>
<tr><td id="text">Many words that wrap at the width of the table, not the badge</td></tr>
</table>
<table id="two" cellspacing="0" cellpadding="0" width="400">
<tr><td id="a" width="50"></td><td id="b" width="150"></td></tr>
</table>
<table id="pct" cellspacing="0" cellpadding="0" style="width:50%">
<tr><td id="p" style="width:36px"></td></tr>
</table>
</body></html>"#;
    let doc = laid_out(html, 800);
    assert!((layout_of(&doc, "#text").width - 305.0).abs() < 1.0);
    assert!(layout_of(&doc, "#text").height < 40.0, "wraps at 305px");
    // Extra width goes to the columns in proportion to their widths.
    assert!((layout_of(&doc, "#a").width - 100.0).abs() < 1.0);
    assert!((layout_of(&doc, "#b").width - 300.0).abs() < 1.0);
    // A percentage table is left alone: px widths would go stale on resize.
    let p = doc.query_selector("#p").unwrap().unwrap();
    let style = doc.get_node(p).unwrap().attr(local_name!("style"));
    assert_eq!(style, Some("width:36px"));
}

#[::core::prelude::v1::test]
fn table_height_is_a_minimum() {
    let html = r#"<!DOCTYPE html><html><body style="margin:0">
<table id="t" cellspacing="0" cellpadding="0" style="width:200px;height:50px">
<tr><td><div style="height:120px"></div></td></tr>
</table>
<div id="after">after</div>
</body></html>"#;
    let doc = laid_out(html, 800);
    assert!(layout_of(&doc, "#t").height >= 120.0);
    assert!(layout_of(&doc, "#after").y >= 120.0, "not painted over");
}

#[::core::prelude::v1::test]
fn font_lists_without_a_generic_family_get_one() {
    let html = r#"<!DOCTYPE html><html><body>
<div id="v" style="font-family: Verdana"><span id="inherits">x</span></div>
<div id="t" style="font-family: 'Times New Roman'">x</div>
<div id="c" style="font-family: Consolas, NoSuchFont">x</div>
<div id="g" style="font-family: Verdana, serif">x</div>
<div id="e" style="font-family: 'Segoe UI', emoji">x</div>
<div id="s" style="font-family: system-ui">x</div>
</body></html>"#;
    let doc = laid_out(html, 800);
    let family = |sel: &str| {
        let id = doc.query_selector(sel).unwrap().unwrap();
        doc.resolved_style_value(id, "font-family")
    };
    assert_eq!(family("#v"), "Verdana, sans-serif");
    assert_eq!(family("#inherits"), "Verdana, sans-serif");
    assert_eq!(family("#t"), "Times New Roman, serif");
    assert_eq!(family("#c"), "Consolas, NoSuchFont, monospace");
    assert_eq!(family("#g"), "Verdana, serif");
    // Generic families in CSS that Blitz reads as font names.
    assert_eq!(family("#e"), "Segoe UI, emoji, sans-serif");
    assert_eq!(family("#s"), "system-ui, sans-serif");
}

#[::core::prelude::v1::test]
fn images_shrink_to_their_cell_but_not_in_auto_width_boxes() {
    // Outlook's profile card: a 220px photo (here a 220px-wide image box)
    // in a 175px cell is shown 175px wide, as mail clients show it.
    let html = r#"<!DOCTYPE html><html><body style="margin:0">
<table cellspacing="0" cellpadding="0" style="width:175px"><tr><td style="width:175px">
<table align="center" cellspacing="0" cellpadding="0"><tr><td>
<img id="photo" style="width:220px;height:220px"></td></tr></table>
</td></tr></table>
<table cellspacing="0" cellpadding="0"><tr><td><img id="auto" width="300" height="100"></td></tr></table>
<div style="float:left"><img id="float" width="300" height="100"></div>
<div style="display:inline-block"><img id="inline" width="300" height="100"></div>
</body></html>"#;
    let doc = laid_out(html, 800);
    assert!((layout_of(&doc, "#photo").width - 175.0).abs() < 1.0);
    for sel in ["#auto", "#float", "#inline"] {
        let w = layout_of(&doc, sel).width;
        assert!((w - 300.0).abs() < 1.0, "{sel} = {w}");
    }
}

#[::core::prelude::v1::test]
fn centers_align_center_tables() {
    // Newsletter wrappers: `<table width="640" align="center">`, no `margin: auto`.
    let html = r#"<!DOCTYPE html>
<html>
<body style="margin: 0;">
<table id="wrap" width="640" cellpadding="0" cellspacing="0" align="center">
  <tr><td>
    <table id="inner" width="600" align="CENTER"><tr><td height="40">Hi</td></tr></table>
  </td></tr>
</table>
</body>
</html>"#;

    let mut doc = HtmlDocument::from_html(
        html,
        DocumentConfig {
            viewport: Some(Viewport {
                window_size: (900, 600),
                hidpi_scale: 1.0,
                color_scheme: ColorScheme::Light,
                zoom: 1.0,
            }),
            ua_stylesheets: email_ua_stylesheets(),
            ..Default::default()
        },
    );
    doc.resolve_frame(Timestamp::from_duration(Duration::ZERO));

    let x = |sel: &str| {
        let id = doc.query_selector(sel).unwrap().unwrap();
        doc.get_node(id).unwrap().final_layout().location.x
    };
    assert!((x("#wrap") - 130.0).abs() < 2.0, "wrap x = {}", x("#wrap"));
    assert!(
        (x("#inner") - 20.0).abs() < 2.0,
        "inner x = {} (in its cell)",
        x("#inner")
    );
}

#[::core::prelude::v1::test]
fn in_place_dom_find_highlights_and_restores_text_cleanly() {
    let html = "<!DOCTYPE html><html><body><p>Hello foo bar and Foo baz</p></body></html>";
    let mut doc = HtmlDocument::from_html(
        html,
        DocumentConfig {
            viewport: Some(Viewport {
                window_size: (600, 400),
                hidpi_scale: 1.0,
                color_scheme: ColorScheme::Light,
                zoom: 1.0,
            }),
            ua_stylesheets: email_ua_stylesheets(),
            ..Default::default()
        },
    );
    doc.resolve_frame(Timestamp::from_duration(Duration::ZERO));

    // 1. Apply in-place highlights for "foo" (2 smart-case matches).
    let mut marks = apply_dom_find_highlights(&mut doc, "foo", Some(0));
    assert_eq!(marks.len(), 2);
    assert_eq!(
        doc.query_selector("mark.gpui-find-cur").unwrap(),
        Some(marks[0])
    );

    // 2. O(1) active class flip to match 1.
    update_active_mark_class(&mut doc, &marks, Some(0), Some(1));
    assert_eq!(
        doc.query_selector("mark.gpui-find-cur").unwrap(),
        Some(marks[1])
    );

    // 3. Unwrap & coalesce text nodes, then search a longer spanning query "foo bar".
    clear_dom_find_highlights(&mut doc, &mut marks);
    assert!(marks.is_empty());
    assert_eq!(doc.query_selector("mark.gpui-find").unwrap(), None);

    let mut marks2 = apply_dom_find_highlights(&mut doc, "foo bar", Some(0));
    assert_eq!(marks2.len(), 1);
    clear_dom_find_highlights(&mut doc, &mut marks2);
    assert_eq!(doc.query_selector("mark.gpui-find").unwrap(), None);
}

#[::core::prelude::v1::test]
fn the_emoji_font_goes_second() {
    let [a, b, c, emoji] = [(); 4].map(|_| parley::fontique::FamilyId::new());
    assert_eq!(
        emoji_second(vec![a, b, c], emoji),
        Some(vec![a, emoji, b, c])
    );
    assert_eq!(
        emoji_second(vec![a, b, emoji], emoji),
        Some(vec![a, emoji, b])
    );
    assert_eq!(emoji_second(vec![emoji, a], emoji), None);
    assert_eq!(emoji_second(vec![], emoji), None);
}

/// Mail's emoji, in a text font lacking them, come in color, not from a
/// black-and-white font further down the `sans-serif` list.
#[::core::prelude::v1::test]
fn emoji_in_text_come_in_color() {
    let mut font_ctx = font_context();
    if font_ctx
        .collection
        .family_by_name("Noto Color Emoji")
        .is_none()
    {
        eprintln!("skipped: Noto Color Emoji is not installed");
        return;
    }
    let html = "<!DOCTYPE html><html><body style=\"margin:0;background:#fff\">\
        <p style=\"font-size:40px\">\u{1F642}</p></body></html>";
    let mut doc = HtmlDocument::from_html(
        html,
        DocumentConfig {
            viewport: Some(Viewport {
                window_size: (200, 120),
                hidpi_scale: 1.0,
                color_scheme: ColorScheme::Light,
                zoom: 1.0,
            }),
            ua_stylesheets: email_ua_stylesheets(),
            font_ctx: Some(font_ctx),
            ..Default::default()
        },
    );
    doc.resolve_frame(Timestamp::from_duration(Duration::ZERO));
    let mut scene = anyrender::recording::Scene::new();
    blitz_paint::paint_scene(&mut scene, &mut doc, 1.0, 200, 120, 0, 0);
    let mut renderer = VelloCpuImageRenderer::new(200, 120);
    let img = rasterize(&mut renderer, &scene, 200, 120).unwrap();
    let colored = img
        .pixels()
        .filter(|p| {
            let [b, g, r, _] = p.0;
            r.max(g).max(b) - r.min(g).min(b) > 60
        })
        .count();
    assert!(colored > 500, "only {colored} colored pixels");
}
