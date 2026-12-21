# Setting up mail for Bolide

Bolide only reads and tags mail that notmuch has indexed. It does not fetch mail, and it sends
through an external command. A working setup has four parts, each handled by its own small tool:

1. **Fetch** mail from the server into a local maildir.
2. **Index** it with `notmuch new`, and add tags automatically.
3. **Send** mail through a sendmail-compatible command.
4. **Notify** (optional): start fetching as soon as new mail arrives, instead of on a timer.

Bolide checks the notmuch database every 30 seconds, and whenever its window gets focus, so new
mail shows up without a restart (`[database] poll-seconds` changes the interval).

This page lists tools that work well with notmuch. For a first setup, the shortest path is:

- **Gmail:** lieer for fetching and sending.
- **Any other IMAP provider:** mbsync plus msmtp, and goimapnotify if you want mail to arrive
  instantly.

## notmuch itself

- [Getting started with notmuch](https://notmuchmail.org/getting-started/): `notmuch setup`
  writes `~/.notmuch-config` (or `~/.config/notmuch/default/config`), and `notmuch new` indexes
  your maildir. Bolide reads your name, addresses, maildir path and excluded tags from this
  config.
- [Initial tagging](https://notmuchmail.org/initial_tagging/): how to tag new mail, such as
  lists, newsletters and spam, as it is indexed.
- [notmuch hooks](https://notmuchmail.org/manpages/notmuch-hooks-5/): `pre-new` and `post-new`
  scripts that run around `notmuch new`. They are a good place to fetch mail first and tag it
  afterwards.
- [`synchronize_flags`](https://notmuchmail.org/manpages/notmuch-config-1/): keeps the
  `unread`, `flagged`, `replied` and similar tags in step with maildir flags, so other clients
  and the IMAP server see what you read in Bolide.
- [Other notmuch front ends](https://notmuchmail.org/frontends/), and the
  [Arch Wiki page](https://wiki.archlinux.org/title/Notmuch), which is useful on any
  distribution.

## Fetching mail

| Tool | Use it for |
| --- | --- |
| [lieer](https://github.com/gauteh/lieer) (`gmi`) | Gmail. It uses the Gmail API rather than IMAP and keeps Gmail labels and notmuch tags in sync both ways. Archiving or tagging in Bolide changes labels in Gmail. It can also send mail (see below). |
| [isync / mbsync](https://isync.sourceforge.io) | Any IMAP server. Fast and reliable two-way maildir sync, and the most common choice. See the [Arch Wiki](https://wiki.archlinux.org/title/Isync) for configuration examples. |
| [OfflineIMAP](https://github.com/OfflineIMAP/offlineimap3) | IMAP sync written in Python. It is slower than mbsync but has more options. |
| [getmail6](https://github.com/getmail6/getmail6) | Downloading from POP3 or IMAP when you do not need two-way sync. |
| [DavMail](https://davmail.sourceforge.net) | Microsoft Exchange or Office 365 servers without plain IMAP access. It acts as a local IMAP and SMTP gateway that mbsync and msmtp can use. |

Providers that require OAuth2, such as Gmail over IMAP and Microsoft 365, need a helper that
gets tokens for mbsync and msmtp. [oama](https://github.com/pdobsan/oama) is one.

## Tagging new mail

- [afew](https://github.com/afewmail/afew): an initial tagging tool that runs after
  `notmuch new`. It can tag mailing lists and spam, tag mail you sent, and move mail between
  maildir folders based on tags.
- A plain `post-new` hook with `notmuch tag --batch` is often enough:

  ```sh
  #!/bin/sh
  # ~/.config/notmuch/default/hooks/post-new (the folder depends on where your config is)
  notmuch tag --batch <<'EOF'
  +lists -inbox -- tag:new and to:rust-users@lists.example.org
  +github -- tag:new and from:notifications@github.com
  -new -- tag:new
  EOF
  ```

  For this to work, set `[new] tags = new;unread;inbox` in your notmuch config, so that
  `tag:new` marks the messages of the last run.

## Sending mail

Bolide pipes each message to the `[compose] sendmail` command, with recipients after `--`.

- [msmtp](https://marlam.de/msmtp/) (the default, `msmtp --read-envelope-from`): an SMTP
  client with one account per address. `--read-envelope-from` picks the account from the
  message's `From:` header.
- lieer: `sendmail = "gmi send -t -C ~/mail/gmail"` sends through the Gmail API, with `-C`
  pointing at your lieer folder. Gmail files its own copy of sent mail, which lieer then
  downloads, so also set `sent-folder = ""` so that Bolide does not store a second copy.
  Bcc does not work this way: `gmi send` only accepts recipients that appear in the message
  headers, and Bolide removes the `Bcc:` header before sending.

Bolide stores copies of sent mail and drafts in your maildir with `notmuch insert`, in the
`Sent` and `Drafts` folders (`sent-folder` and `drafts-folder` change them). With mbsync these
folders are uploaded to the server on the next sync.

## New mail notifications

Instead of fetching mail every few minutes, an IMAP IDLE client can start the fetch as soon as
the server reports new mail:

- [goimapnotify](https://gitlab.com/shackra/goimapnotify): watches one or more IMAP folders
  and runs a command, such as `mbsync inbox && notmuch new`, when something changes. Its README
  has examples, including a systemd user service.
- [imapnotify](https://github.com/a-sk/node-imapnotify): the older Node.js tool that
  goimapnotify is based on.

For lieer, which does not use IMAP, run `gmi sync` from a systemd timer or a `pre-new` hook.

## Syncing tags between computers

- [muchsync](https://www.muchsync.org) keeps notmuch tags and mail identical on several
  machines over SSH. You need it only if you use notmuch on more than one computer and do not
  use lieer, which already syncs tags through Gmail.

## Encryption

Bolide verifies and decrypts mail through notmuch, which uses GnuPG for PGP/MIME and gpgsm for
S/MIME. To decrypt, make sure `gpg --decrypt` works in a terminal and that a pinentry program
can ask for your passphrase. notmuch's `[crypto]` settings and Bolide's `[crypto]` section in
[`config.example.toml`](../config.example.toml) control when this happens.

## On NixOS and Home Manager

Home Manager has modules for most of the tools above: `accounts.email`, `programs.notmuch`,
`programs.mbsync`, `programs.lieer`, `programs.msmtp`, `programs.afew` and
`services.imapnotify` (which runs goimapnotify). One `accounts.email.accounts.<name>`
definition can set up fetching, sending, indexing and notifications together. See the
[Home Manager options](https://nix-community.github.io/home-manager/options.xhtml). Bolide
itself is in this repository's flake (see the [README](../README.md#with-nix)).
