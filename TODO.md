# TODO

Features notmuch-tauri (taurid) has that this app does not yet.

## Bigger

- [ ] **Encrypted and signed mail**: decrypt PGP/MIME and S/MIME through
  notmuch/GnuPG (a Decrypt button and `d`, `[crypto] auto-decrypt`), and show
  whether signatures verify. Keep the plaintext in memory only, with remote
  content blocked in it.
- [ ] **Part filters** (`[[part-filter]]`): run a command on attachments of a
  given MIME type or name and show its output inline (e.g. `pdftotext` for
  PDFs, a script that summarises `.ics` files).

## Searching

- [x] **Address completion** for `from:` / `to:` terms in the search bar
  (people you wrote to first; the bare address is inserted).
- [ ] **Query history**: remember typed queries (up to 200) and walk them
  fish-style with ↑/↓ (or C-p/C-n) in the search bar, matching what is typed.
- [ ] **Saved-search shortcut keys**: `key = "g i"` on a `[[searches]]` entry
  opens it from anywhere.

## Smaller

- [ ] **`[display] date-position`**: the date at the `"start"` (default) or
  `"end"` of thread-list rows.
- [ ] **Hovered link in the thread status bar**: show the URL under the
  pointer in HTML mail, like a browser.
- [ ] **Icon picker** for saved searches instead of typing the icon name.
