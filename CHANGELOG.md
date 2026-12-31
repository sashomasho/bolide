# Changelog

All notable changes to Bolide are listed here. Versions follow
[Semantic Versioning](https://semver.org); before 1.0, a minor version may change the config.

## [Unreleased]

- right-click on selected text in a plain-text message, or in the header fields, to copy it

## [0.2.0] - 2026-12-31

- tags without a `[tag-colors]` entry now get one of twelve evenly spaced hues instead of any hue,
  so their colors are easier to tell apart; most tags change color
- tag pills in dark themes have more saturated backgrounds, so neighboring hues stay apart
- a tab's title uses the whole tab; the close button shows on hover over the title's faded end,
  on the active tab too
- a saved search's name in the sidebar runs up to its unread count; the edit button shows on hover
  over the name's faded end
- a hairline outlines the active tab and runs along the bottom of the tab bar
- emoji in HTML mail are drawn in color instead of picking up a monochrome font
- the window title follows the active tab instead of keeping the startup search
- the tab bar has minimize, maximize and close buttons, and drags the window, when there is no
  system title bar; `[display] client-decorations = true` asks for that everywhere
- the preview pane button moved from the tab bar to the status bar, next to the theme button
- quotes in plain-text mail have a bar for each level instead of leftover `>`s, without the extra
  gaps between lines; runs of empty quote lines show as one gap
- email addresses in plain-text mail are links; an address some clients repeat after itself
  (`a@b.c<mailto:a@b.c>`) shows once, unless the two differ
- web links in plain-text mail that repeat their own text (`b.c<https://b.c>`) show once, unless the
  two differ
- email links open a new message in Bolide, with the link's recipients, subject and text filled in,
  instead of the system's mail program; a link can't attach files or set the sender
- plain-text messages with very long quotes scroll smoothly
- find in thread scrolls to the match in long plain-text messages; it could end up far off screen
- HTML-only mail shown as text keeps bold and italic, the sender's blank lines and full-width
  dividers; paragraphs without margins, as in Outlook signatures, stay together
- the "Show HTML" / "Show Plain Text" button is a switch with an icon for each; text converted from
  HTML has its own icon and says so in the tooltip
- long quotes in plain text are folded to their first lines; click "Show … more lines" to open one,
  or press `z` for all in the message (`toggle-quotes`). The same goes for the older messages
  Outlook leaves below a reply, except in forwarded mail
- paragraphs in plain-text messages have slightly larger gaps between them
- images inside a message, like photos and screenshots, show under its plain text too; a
  "+3 small images" link or `I` (`toggle-small-images`) shows the small ones, mostly logos in
  signatures
- mail with separate plain-text and HTML pieces, such as some forwards, shows all of them in both
  views; each view left out the pieces of the other kind
- attached emails without a file name are named by their subject instead of "attachment", and all of
  them end in `.eml`
- attached emails open in a read-only tab of their own instead of the system's mail program, which
  is still in their right-click menu as "Open with system"
- plain-text messages are shown in the system's monospace font; HTML mail shown as text keeps the
  app's. `[display] text-font-family` sets another font for both
- plain-text messages keep their indents, tabs and runs of spaces, so tables, patches and drawings
  line up; copied text has ordinary spaces
- starting a second Bolide no longer removes the attachments opened in the first
- files that old mail programs wrote into the message text (uuencoded, `begin 644 name.pdf`) are
  attachments instead of pages of gibberish
- the space after a link in plain-text messages no longer goes missing
- find in thread highlights matches in plain-text messages as they are shown, with their quotes and
  links, instead of switching to the raw text; it also searches only what is shown
- long quotes open while find has matches in them and fold again after, except the one with the
  current match
- replies in a thread are indented up to 12 levels instead of 5, in smaller steps, so long exchanges
  keep their shape

## [0.1.0] - 2026-12-21

The first public release.

- notmuch thread list with saved searches, tabs, query history and a preview pane
- conversation view with find in thread, HTML mail rendered by Blitz and remote images blocked
  by default
- tagging with completion, marks, a visual selection mode and undo
- composing, replying and forwarding, with address completion, signatures, attachments, an
  external editor and draft autosave
- PGP/MIME and S/MIME through notmuch, calendar invite cards and part filters
- built-in and custom themes, configurable key bindings, zoom, and a config that reloads while
  the app runs
- Wayland, with X11 as an optional build feature; a Nix flake

[Unreleased]: https://github.com/sashomasho/bolide/compare/v0.2.0...HEAD
[0.2.0]: https://github.com/sashomasho/bolide/compare/v0.1.0...v0.2.0
[0.1.0]: https://github.com/sashomasho/bolide/releases/tag/v0.1.0
