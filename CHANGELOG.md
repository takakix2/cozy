# Changelog

## v0.2.41

### Fixed

- **On Windows, a key is no longer taken twice.** Windows reports both pressing and releasing a key, and cozy acted on both: every typed character went in twice, and in the image viewer `→` skipped a picture and `z` did nothing.
- **On Windows, saving a file that has hard links keeps them**, as it already did on Linux and macOS. The save used to replace the file, so the other names kept the old content without a word. When the number of links cannot be read, cozy writes the file in place instead of replacing it.
- **On Windows, saving a file keeps what belongs to it**: permissions given to that file alone, the hidden and system attributes, alternate data streams and the creation time. They used to be lost on every save. When Windows refuses to replace the file, for example because another program holds it, cozy writes it in place.

## v0.2.40

### Changed

- **AVIF is decoded by parts whose license fits cozy's.** The decoder used since v0.2.38 (`zenavif` with `rav1d-safe`) is AGPL-3.0 or commercial, which does not go with cozy's MIT OR Apache-2.0. AV1 is now decoded by `re_rav1d` (BSD-2-Clause, a copy of the Rust port of dav1d) and cozy reads the file format itself. Still no C library and no assembler. A test now fails when a dependency allows nothing but a GPL-family license.
- A 2188×1674 AVIF picture opens in about 60% of the time it took; small ones are as fast as before or faster.
- **Transparent AVIF images keep their transparency**, as transparent PNG images do. It used to be dropped.
- **`rust-version` is now 1.90.** It said 1.88, but the dependencies did not build with that.

### Added

- **Tiled AVIF images open**, such as the ones macOS writes for pictures larger than 512 pixels. They used to be refused. One whose description does not match its tiles is still refused instead of being put together by guessing.

- **Release archives carry `THIRD-PARTY-NOTICES.md`**, the license texts of the parts built into `cozy` and `czv`.

### Fixed

- AVIF images that say they are to be rotated, mirrored or cropped are shown that way.

## v0.2.39

### Added

- **Click to move the cursor** while editing (Edit and Glide). On by default; `mouse = false` in the config turns it off. A click on the line numbers goes to the start of that row, a click past the end of a line to its end, and a click below the file to the last line.
- **`Action::Click { column, row }`** — for hosts that embed cozy and want to deliver taps themselves. cozy asks nothing of an embedding host's terminal.

### Fixed

- **Inside tmux, the first key is no longer lost when the terminal outside tmux does not answer** (for example a detached session). The startup check now asks the outer terminal, the same way the image query does, instead of being answered by tmux itself.

### Changed

- **No more prebuilt binaries for Intel Macs.** Releases carry Apple Silicon and Linux (x86_64, arm64) builds. On an Intel Mac, `cargo install cozy` still works.
- **Selecting text with the mouse while editing now takes Shift + drag** (some terminals use another key), because the terminal hands the mouse to cozy there. The reading views — Markdown preview, Help and `czv` — are unchanged: a plain drag still selects. While editing, the wheel moves the cursor.

## v0.2.38

### Added

- **`cozy --help` / `-h` (and `czv --help`) print a short usage and exit.** Until now only `--version` / `-V` were read, so `--help` was taken as a file name — the editor opened a file called `--help`, or, with no terminal attached, failed with `Device not configured`. The usage fits a small phone in portrait (36 columns) and names the typed command, as `--version` does. Other arguments are unchanged: `-v` or `--versions` still open files of that name.
- **`cozy::usage(name)`** — the same text, for hosts that answer `cozy --help` themselves.
- **The mouse wheel scrolls the reading views** — the Markdown preview, Help and `czv`. The text moves and the highlighted row stays on its line until it would leave the screen, then it is pushed along at the edge (vim's `Ctrl-E` / `Ctrl-Y`). The ↑ / ↓ keys do the same, as in `less`: they move the text one row. `j` / `k` and `H` / `M` / `L` are unchanged and still move the highlight. cozy does not take the mouse from the terminal — it asks only that the wheel be sent as ↑ / ↓ (alternate scroll) while a reading view is open — so text can be selected and copied with the mouse everywhere, without holding Shift. How far a notch goes is the terminal's setting.
- **Images from the web in the Markdown preview, when you ask for them.** An `![alt](https://…)` image shows as `[image: alt · press i to fetch]`; press `i` in the preview to fetch every web image in the document, and each one is drawn as it arrives (the status bar counts them, `images 2/5`). Nothing is fetched until you press `i` — opening a document never contacts the image's server. cozy runs `curl` to fetch (no new dependency; proxy and certificate settings work as they do for curl), takes `http` and `https` only, gives up after 10 seconds, and refuses images over 20 MB; a failure is shown in place of the image. Fetched images are kept in memory while cozy runs and are never written to disk. Feature `remote-images`, on by default; hosts that embed cozy with `default-features = false` and `imageview` do not get it.
- **`Action::Wheel(rows)`** — for hosts that embed cozy and deliver scrolling themselves (for example a finger swipe). In the reading views it scrolls as above; while editing it moves the cursor.
- **`czv` opens AVIF images** (feature `avif`, on by default). Decoding is pure Rust (zenavif), so the build still needs no C library and no assembler. Folder navigation lists `.avif` files too. A tiled AVIF whose tile layout cannot be read — for example a 2188×1674 picture written as 512-pixel tiles, as macOS writes large images — is refused with `cannot decode AVIF: tiled image …` instead of being shown as a scrambled column of tiles. AVIF is slower to decode than the other formats (about 0.3–0.6 s for a 1350×1920 page).

### Changed

- Images in the Markdown preview now take at most half the preview's height (was four fifths), so the text around a picture stays on screen.
- Hosts that embed cozy with `default-features = false` and `imageview` get no AVIF decoder unless they also turn on `avif`.
- **Browse opens large folders at once.** It used to read everything under the folder before drawing anything, so a network share or your home folder kept the screen blank until the whole walk finished (about 1.4 s for 110,000 entries on a warm disk, much longer on a cold network share). Now it reads only the top level, reads a folder when you open it, and walks the rest in the background. The footer shows `indexing N` until the walk is done; the count and the entries found in the background update on their own while you wait, without a key press. `/` still searches folders you have not opened: when you press it, Browse waits up to 0.3 s for the walk to finish, then searches what has been found so far. Folders of ordinary size are walked within 0.1 s of starting, so for them nothing looks different. Taking in what the background walk found never holds the screen for more than about 70 ms at a time, even for hundreds of thousands of entries.
- Moving the cursor in Browse no longer re-scans every entry while a filter is active. The list of rows on screen is kept and rebuilt only when a folder is opened or closed, the filter changes, or new entries arrive (1.5 ms → about 1 µs per key with 110,000 entries).

### Fixed

- **The first key after starting `cozy` or `czv` is no longer lost when the terminal does not answer queries.** At startup cozy asks the terminal what images it can draw. When nothing answered (some test harnesses and terminal-less sessions do this), startup waited 2 seconds and the reader left behind by that query then swallowed the first thing you typed (up to 50 bytes of a paste). cozy now first asks a single status question and waits up to 0.4 s; only a terminal that answers is asked about images. Terminals that answer — practically every real one — see no change. Others start in about 0.4 s instead of 2, show images as text as before, and keep every key.
- **Embedded cozy no longer leaves old text on screen after a resize** (for example when a phone's soft keyboard opens and closes). The host's terminal size is now answered from the size the host passes in, instead of asking a terminal the host does not have; the clear that follows a resize used to fail there, so the next frame was drawn over what the smaller screen had shown. The embedded image viewer, which stopped with an error on the same resize, now redraws too.

## v0.2.37

### Added

- **Images in embedded `czv`.** A host that embeds cozy can now say what its terminal draws (`CozyConfig::image_caps` — Sixel, Kitty or iTerm2, the cell size in pixels, and how many Sixel colours it takes). With that set, `czv picture.png` opens the image viewer inside the host, and the Markdown preview shows its images, without asking the terminal anything. Without it, nothing changes.
- **`cozy::VERSION`** — the crate's version, for hosts that want to show it.

## v0.2.36

### Added

- **`n` / `N` in `czv` step through search hits.** In `czv`, `Enter` in the search prompt
  now confirms the search and returns to the page with the hits still highlighted
  (`Ctrl+N` / `Ctrl+P` still step inside the prompt). From the page, `n` and `N` go to
  the next and previous hit, wrapping at the ends. While the current hit is on screen
  they step from it; once you have scrolled away they start from what you are looking
  at, as `less` does.
- **`zz` / `zt` / `zb` in `czv`** put the current search hit at the middle, top or bottom
  of the screen. With no search, they do nothing.
- **Help lists the `czv` keys.** Both Help layouts gain a `czv (pager)` section — paging,
  half-page, search, `n` / `N`, `zz` / `zt` / `zb` and the ways out. Until now the pager's
  keys were shown nowhere on screen.

### Unchanged

- `Esc` still quits `czv`; the highlight goes with it. The editor's search prompt keeps
  `Enter` = next match.

## v0.2.35

### Added

- **`czv` shows images in the terminal.** `czv photo.png` and `curl … | czv` open a
  full-screen image viewer. The format is identified by its first bytes, not the file
  name, and PNG, JPEG, GIF, WebP, BMP and ICO are read. The graphics protocol is chosen
  for the terminal — Kitty, iTerm2 or Sixel — with a text fallback where none is
  available. `z` toggles fit-to-screen and actual size; `q` / `Esc` close.
- **4096-colour Sixel.** On a Sixel terminal, cozy asks the terminal how many colour
  registers it has (XTSMGRAPHICS, in-band, so it works over ssh without configuration).
  When the answer is 4096, images are drawn with cozy's own dithered 4096-colour encoder,
  which removes the banding a 256-colour palette leaves in gradients; otherwise the
  256-colour encoder is used as before.
- **`←` / `→` move through the images in the same folder**, in natural order
  (`img2` before `img10`), with the position shown in the footer (`2/42`). Holding the
  key skips the images in between instead of drawing each one.
- **Images inside the Markdown preview.** `![alt](path)` is drawn as the image itself.
  Paths resolve relative to the Markdown file; `http(s)` images are not fetched and keep
  the one-line text form. Images partly scrolled out of view are clipped at the edge
  rather than popping in and out.
- **`F2` in `czv` switches a Markdown file between source and preview.** `czv` opens a
  Markdown file as source by default; `F2` shows the rendered preview, images included,
  and `F2` again returns. Other files are unaffected.

### Changed

- The image support lives behind the `imageview` feature, on by default. Hosts that
  embed cozy with `default-features = false` carry none of its dependencies.

## v0.2.34

### Added

- **`czv` accepts piped input (`git log | czv`, `czv -`).** `czv` can now be used as a `$PAGER`. To prevent memory exhaustion from infinite streams (such as `yes | czv`), reading is capped at 64MB with a visible `[truncated]` notice. Automatic character encoding (UTF-8, Shift_JIS, EUC-JP) and line ending (CRLF/LF) detection apply to piped input as well.
- **Half-page scrolling in `czv` and read views.** Added `d` / `Ctrl+D` (half-page down) and `u` / `Ctrl+U` (half-page up) in `czv`, Help, and Markdown preview.
- **Exit with code 1 and clean message (`czv: missing filename`)** when `czv` is invoked in a terminal without a filename or piped input.

### Fixed

- **Pasting text into footer prompts.** Bracketed paste (`Ctrl+Shift+V` / terminal paste) and `Ctrl+V` are now routed to Search, Replace, Save, Open, Goto, Command Palette, and Commit Message prompts instead of being silently dropped.
- **`make install` installs both `cozy` and `czv`** and uses `install -m 755` instead of `cp` to prevent ETXTBSY on active binaries.

### Changed

- **Minimum Supported Rust Version (MSRV) raised to 1.88.** Upgraded ratatui to 0.30 and crossterm to 0.29. Embedded vendored ratatui-markdown parsing code for Mermaid diagrams (licensed under MIT OR Apache-2.0).

## v0.2.33

### Added

- **`czv` — a second command that opens a file to read, not to edit.** cozy already had
  a read-only scrolling view (Help, and the Markdown preview) with vim keys on it; `czv`
  points that view at an ordinary file. It scrolls with `j`/`k`, `gg`/`G`, `H`/`M`/`L`,
  counts (`5j`), and `Space`/`f`/`b`, searches with `/`, and shows `[read-only]` and how
  far you have read — the line at the top of the screen out of the total, which is what
  `less` shows.

  ⭐ **Editing is not blocked by a check; it is absent.** The keys in this mode produce
  no editing action at all, so there is nothing to forget to guard. `i`, `x`, `dd` and
  the rest simply are not keys here.

- **Three ways out of the view: `q`, `Esc`, and `Ctrl+Q`.** In the editor `Ctrl+Q` is
  deliberately the heavy key, because leaving discards unsaved work. There is nothing to
  lose in a viewer, so the exit is the lightest key instead — and `q` is the one every
  pager has trained fingers to reach for. The bar says `q Quit`.

- **`/` starts a search in Glide mode as well.** It is an alias for `Ctrl+F`, which
  still works; the point is that fingers coming from vi or `less` reach for `/` and now
  find it there. ⚠️ It is not a global binding: in Edit mode `/` is still a character, so
  paths and URLs type normally.

### Changed

- **cozy describes itself as an editor *and pager*.** The crate description and the
  README said "text editor", which was the whole of it until this release.

### Notes

The viewer is one program with two entry points, not two programs: `czv` is the same
crate, opened in a different mode. Nothing about the editor changed — `cozy` still opens
in Edit, still saves, and `/` in a document is still a slash.

## v0.2.32

### Changed

- **Help lists one key per row, and a `/` in it is always a key you can press.** In a
  screen made of key names, the slash had been doing three jobs at once: separating two
  keys that do the same thing (`Ctrl+B / F3`), pairing two descriptions with two keys
  (`Undo / Redo`), and being a key in its own right (`Alt+/`). The row that made this
  unreadable was `Alt+\ / Alt+/    File top / bottom` — it ends in a slash, and nothing
  on the line tells you whether that slash is a separator or part of the key beside it.

  Rows that carried two meanings are now two rows: `Ctrl+Z  Undo` and `Ctrl+Y  Redo`,
  `Ctrl+A  Line start` and `Ctrl+E  Line end`. Where one action genuinely has two keys,
  they are joined with `·` instead — `Ctrl+B · F3`, `Alt+/ · Ctrl+End`. ⭐ So every
  slash left on the screen is a key, and there is one rule to read instead of three.

- **The Glide sections are split the same way.** `d / c / y    Delete / Change / Yank +
  motion` asked you to match three keys to three words by position; it is now
  `d <motion>  Delete`, `c <motion>  Change`, `y <motion>  Yank`, one per row. Movement
  reads the same way: `h · ←  Move left`, then `j`, `k`, `l` on their own lines. ⭐ Help
  is where people pick up vim-style motion, so the rows are laid out to be learned
  rather than counted. This makes the wide Help longer — 60 rows to 91 — which costs
  nothing mechanically, because Help has always scrolled.

### Fixed

- **Two rows of the wide Help had their descriptions out of line with every other row.**
  File top and file bottom each list two keys, and that pair is one column wider than
  the key field was, so those two rows — and only those two — pushed their text to the
  right. The field now fits the longest default key.

⚠️ The shortcut bar along the bottom of the screen still uses `/` as a separator
(`gg/G Top/Bottom`). It is a different kind of surface — it has no room to grow and
silently truncates when it runs out — so it is being handled separately rather than
given the same answer.

## v0.2.31

### Fixed

- **Help now tells the truth about your keys on a narrow screen too.** If you remap
  anything under `[keys]`, Help has to be the place that says so — the footer only has
  room for three to five slots, so Help is where the whole picture lives, and the people
  most likely to open it are exactly the people who changed something.

  v0.2.27 made that true for the wide layout. It was never true for the narrow one:
  below 50 columns cozy draws a different, two-column Help, and every key in it was a
  hard-coded string. Remap `toggle_markdown` and the wide Help followed you while the
  narrow Help kept saying `^D`. **This is the layout phones and embedded terminals get**,
  so the face that lied was the one most often read on a small screen.

  ⭐ Six rows in the *wide* layout were hard-coded too, and had been missed: line wrap,
  diff review, line start/end, and file top/bottom. All of them are remappable. Every
  row that `[keys]` can move is now built from the live keymap, on both layouts. Rows it
  cannot move — the Glide motions (`hjkl`, `w b e`, `dd`) — stay as they are, because
  those were never lying.

### Changed

- **The narrow Help lost its `F1 Help  F2 Md  F3 Brws  F4 Diff` strip.** The function
  keys it listed are now shown on the rows themselves (`^H / F1`, `^D / F2`, `^B / F3`),
  so keeping the strip meant one screen saying the same thing twice — and only one half
  would have followed a remap. Diff review, which had no row of its own, gained one.
- **The narrow Help spells Alt keys as `Alt+\` rather than `M-\`.** The spelling now
  comes from the same place the footer's does instead of being written by hand.
- The wide Help shows file top and bottom on their own rows, each listing both of its
  keys (`Alt+\ / Ctrl+Home`), which retires the separate "the same, without Alt" line.

## v0.2.30

### Changed

- **Every file opens now. What changes is whether it can be saved.** Until this release
  cozy declined anything it could not read as text, which protected those files but also
  meant you could not look at one. Opening a file was never what damaged it — saving over
  it was. So the refusal moved to where the damage happens.

  A file cozy cannot read as text opens as **`[view only]`**: shown through latin-1, so
  **one column on screen is one byte of the original**, with control characters drawn as
  `^X` and NUL as `^@`. Binary is legible this way — the `IHDR` in a PNG header and the
  `ELF` in an ELF header read as themselves. Saving is refused and the file is untouched.

  ⭐ **Which files those are is now something you can predict.** The line is whether the
  file contains a NUL byte — the same test `grep` and `git` use. Before this, it was
  whether the bytes happened to survive a decode-and-re-encode round trip, which is not
  something anyone can see: a PNG header round-trips as Shift_JIS, so cozy opened it as
  **editable text** and drew its magic number as `臼NG`. A gzip header does not, so cozy
  refused it. Same kind of file, opposite treatment, no way to tell in advance.

  ⚠️ Typing into a view-only buffer is allowed and the save is what stops — the same
  shape as a read-only file, so there is one rule to learn rather than two.

  ⚠️ **This is deliberately not what nano does.** Measured against GNU nano 7.2: opening
  a PNG and pressing write-out, with no edits, takes it from 12 bytes to 14 (nano reports
  `Converted from DOS format` and rewrites the line endings); an ELF grows by one byte;
  64 random bytes grow by one. nano opens anything and will quietly damage it. cozy opens
  anything and will not.

## v0.2.29

### Added

- **Shift_JIS and EUC-JP files open, edit and save back unchanged.** Until now cozy
  declined anything that was not UTF-8 — correct, in that it never damaged those files,
  but it could not hold them either.

  ⭐ **The encoding is not guessed.** A candidate is accepted only if decoding the file
  and re-encoding the result reproduces the original bytes exactly. So whatever cozy
  opens is, by construction, something it can give back. A file that round-trips under no
  candidate is still declined, and still left untouched.

  ⚠️ This is deliberately narrower than what other editors do. `latin-1` is not among the
  candidates, because every possible byte sequence is valid in it — adding it would let
  cozy open *anything*, with Japanese text rendered as mojibake. A vim without a locale
  behaves that way: it does not damage the file, but it does not show it either. cozy
  declines instead.

  ⚠️ Round-tripping guarantees the bytes, not the reading: a short byte sequence can be
  valid under more than one encoding. The status line therefore names what was assumed —
  `Edit: notes.txt [Shift_JIS]` — the way vim shows `fileencoding`. UTF-8 says nothing,
  since it is the default.

  This completes the shape work started in 0.2.24: the encoding, the line endings and the
  final newline are now all remembered when a file is opened and restored when it is
  saved. A Shift_JIS file with CRLF line endings comes back byte-for-byte.

### Fixes

- **The message for a file cozy cannot open now says what it means.** It read `Not UTF-8
  text`, which stopped being true once other encodings opened; it now reads `Unsupported
  encoding`. The important half was already right and is unchanged: the file was not
  opened, and nothing was written to it.

## v0.2.28

### Fixes

- **The help screen names the keys that actually work.** The shortcut bar learned this in
  0.2.27; the help screen had not, and it is the more important of the two — the bar shows
  three to five bindings, so the help screen is the only place the whole keymap is
  visible. Anyone who rebinds a key is therefore the person most likely to open it, and
  it was the part that stayed wrong.

  ⚠️ Two lines are spelled differently now, as a consequence of being generated rather
  than typed: the primary binding comes first and is written out in full. `F2 / Ctrl+D`
  reads `Ctrl+D / F2`, and `Ctrl+Z / Y` reads `Ctrl+Z / Ctrl+Y`. Glide-mode motions
  (`hjkl`, `w b e`, `dd`) are unchanged — those cannot be rebound, so they were never
  telling you anything untrue.

## v0.2.27

### Fixes

- **The shortcut bar now names the keys that actually work.** Key names in the footer
  were written as string literals, so rebinding an action in `[keys]` changed what the
  key did without changing what the bar said — it kept advertising `Ctrl+H Help` while
  `Ctrl+H` did nothing. On a phone that bar is the only way to discover a binding, so a
  stale name costs the entrance itself. The bar is now built from the live key map.

- **Rebinding an action no longer removes its fallback key.** Four actions carry a second
  binding for a stated reason: `F1` for Help because `Ctrl+H` arrives as Backspace (0x08)
  on some terminals, `F3` for Browse because `Ctrl+B` is tmux's prefix, `F2` for the
  Markdown preview, and `Ctrl+[` for Cancel because the kitty keyboard protocol splits it
  from `Esc`. Writing `enter_help = "f5"` used to delete `F1` as well — the reason had
  been written down next to the binding, and the override erased it along with the key.

  ⚠️ Second bindings that exist as a matter of *style* rather than reach — `Alt+\` and
  `Ctrl+Home` for the top of the file — are still replaced by an override. Both are
  primary; neither is a fallback for the other.

- **A config file is now read for what it contains.** `page_size` was a required field,
  so a `config.toml` that did not mention it failed to parse **as a whole** — `[keys]`,
  colours and all — leaving the editor on its defaults. Every field now has one, so a
  file that sets only what it cares about works.

- **Configuration complaints no longer land on top of the editor.** They were printed to
  standard error, which is the same terminal cozy is drawing in: a bad config could leave
  the first line of the file overwritten by half a warning. Complaints now appear on the
  status line, like every other message.

## v0.2.26

### Fixes

- **The cursor lands on the right column in files with tabs.** cozy counted a tab as one
  column and handed the byte to the terminal, which advances to its own next tab stop —
  and counts from the absolute screen column, so the line-number gutter shifted every
  stop. On `/etc/hosts` this put the end of one line seven columns off: the cursor
  stopped short of the end of the line, and another line wrapped early.

  Tabs are now expanded to spaces by cozy itself, so the columns are cozy's to decide and
  cannot disagree with the terminal's. Tab stops are measured from the start of the
  logical line, so a wrapped continuation row still lines up.

  ⭐ This is the same rule as the control characters in 0.2.25 — *do not give the terminal
  bytes it will act on* — with the exception removed. Tabs had been left as a deliberate
  carve-out because they appear in ordinary text; that carve-out was where the damage was.

- **A read-only file is no longer overwritten without warning, and says so on open.**
  Whether a `444` file could be written depended on something invisible: with no hard
  link cozy replaced it by renaming a temporary file into place — which needs write
  permission on the *directory*, not the file — and reported `Saved:`. With a hard link
  it took the other path, opened the file directly, and failed. Two files that look
  identical unless you read the second column of `ls -l` behaved in opposite ways, and
  the one that "worked" was the wrong one.

  The permission check now happens before that fork, so both paths answer the same way,
  and the status line carries `[read-only]` from the moment the file is opened rather
  than waiting for a failed save — the save message ends with the reason, and a long path
  pushes it off a narrow screen.

  ⚠️ **Whether the file can be written is asked of the operating system, not guessed from
  the permission bits.** Running as root, or holding write access through an ACL, means
  the save goes through; the `[read-only]` badge still appears, because the file is
  marked read-only even when you happen to be able to write it. This matches how vim
  treats its `readonly` flag.

## v0.2.25

### Fixes

- **A file can no longer repaint cozy's own screen.** Control characters in an opened
  file were handed to the terminal raw, so the terminal obeyed them instead of showing
  them. Measured before the fix, inside an isolated pane: a file containing an escape
  sequence could **erase the line-number gutter**, **write text onto a different line**
  of cozy's display, and **change the terminal's title** — just by being opened. cozy's
  screen is a gutter, a footer, and an `Edit:` / `Saved:` status line, so all of it was
  writable by the contents of the file being edited. That is UI spoofing, not a cosmetic
  glitch: a file could in principle paint a `Saved:` line that never happened.

  Control characters are now drawn in caret notation — `^M` for a carriage return, `^[`
  for an escape, `^H` for a backspace, `^?` for delete — and nothing but the notation
  reaches the terminal. A carriage return inside a line no longer overwrites what came
  before it or spills outside cozy's frame.

  ⭐ This is the other half of the byte-level work in 0.2.24. Keeping a lone `\r` as an
  ordinary character is what lets mixed-ending and Classic-Mac files come back
  byte-identical; drawing it as `^M` is what stops that same byte from lying about what
  is on screen. The bytes are unchanged by this release — the eight round-trip files from
  0.2.24, plus one containing an escape sequence, all still save identically.

- **The cursor lands on the character it appears to be on.** Three different width
  calculations existed side by side, disagreeing about control characters — the wrap used
  one column, the cursor used zero. On a line holding a carriage return, the wrap and the
  cursor already disagreed with each other, before any of the drawing changed. They now
  share a single rule, and the drawing asks that same rule what to draw. Pressing
  `Ctrl+E` on a line whose content is `a` followed by a carriage return now stops at
  column 7, matching the `a^M` that is actually drawn; it used to stop at 6,
  indistinguishable from an ordinary two-character line.

  ⚠️ **Tabs are deliberately unchanged.** Unlike the other control characters a tab
  appears in ordinary text, so drawing it as `^I` would change how every file with a tab
  in it looks. What a tab should be worth is tracked separately.

## v0.2.24

### Fixes

- **A file cozy opens now comes back with the same bytes.** Opening a file and pressing
  save — with no edits — used to rewrite it in two ways, both of them inside perfectly
  valid UTF-8. Every `\r` was dropped, so a CRLF file shrank (`a\r\nb\r\n`, 6 bytes,
  came back as 4); and a newline was appended to any file that did not already end with
  one (`no final newline`, 16 bytes, came back as 17). Between them, that is where *"I
  changed one line and the diff is the whole file"* came from.

  The buffer only ever recorded *what the lines said*, never *how the file wrote them
  down*, so both facts were lost at open and invented at save. cozy now measures them
  when it reads and restores them when it writes. Seven shapes were verified in the real
  binary, not just in tests: CRLF, **mixed endings**, a file whose only line break is a
  lone `\r`, no trailing newline, a 0-byte file, LF, and a one-line CRLF file — all
  byte-identical after open-and-save.

  ⭐ **Files with mixed line endings are not normalised.** A file counts as CRLF only if
  *every* `\n` in it is preceded by `\r`; a single bare `\n` puts the whole file in LF,
  where the remaining `\r`s are ordinary characters and get written back exactly where
  they were. Editing such a file keeps each line's own ending: typing into
  `a\r\nb\nc\r\n` leaves the `b\n` line alone.

  ⚠️ **Two deliberate departures from other editors.** cozy does not add a trailing
  newline to a file that lacked one — vim adds it (`fixendofline`), nano adds it, and
  cozy chooses to return the file rather than tidy it. And a lone `\r` is not read as a
  line break, so a Classic Mac file opens as one line rather than three; nano reads it
  as three and appends a `\r` of its own. Both are consequences of the same rule: a file
  cozy opens is a file it gives back. New files are unaffected and still end with a
  newline.

## v0.2.23

### Fixes

- **A file cozy cannot read is no longer opened — and no longer saved over.** Opening a
  file that is not valid UTF-8 (a Shift_JIS note, say) gave a blank buffer that looked
  exactly like a new file: same empty screen, same `Edit:` status line, no warning. cozy
  kept the filename, so the next `Ctrl+S` reported `Saved:` and wrote the buffer over the
  original. Measured before the fix: 16 bytes became 6, and the only message on screen
  said the save had succeeded.

  An editor holds someone else's file, so this is fixed structurally rather than with a
  better warning: cozy no longer accepts the *name* of a file it could not read. With no
  filename there is no save target, and the original bytes are out of reach even if the
  user never notices anything is wrong. `NotFound` and `InvalidData` had been sharing one
  branch — only `NotFound` means "a new file", and opening those empty is the point of the
  program, so that half is unchanged.

  The reason now appears on the Welcome screen itself, which has no status bar, and both
  entrances say the same thing: `Ctrl+O` used to surface `stream did not contain valid
  UTF-8`, which is true and tells you nothing about your file.

- **The open prompt starts empty.** `Ctrl+O` used to arrive with the current filename
  already in the field and the cursor at the end, so anyone who treated it as an empty
  prompt got the two names joined: editing `ok.txt` and typing `sjis.txt` asked for
  `ok.txtsjis.txt`, and cozy correctly answered `File not found`. The user typed one name,
  was told it does not exist, and retyped it to the same answer.

  Save prefills for a reason — saving to the same name is its default. Opening is the
  opposite operation, so there is nothing to pre-load, and nano's `Ctrl+R` starts empty
  too. `Ctrl+B` remains the way to pick a file rather than name it.

## v0.2.22

### Fixes

- **The in-app help now names every function key — including one that was nowhere.**
  On a narrow terminal the help listed **no** function key at all: not `F1`, not `F2`,
  not `F3`. And `F4` appeared in neither layout, even though `F4` is the **only** key
  bound to the diff review — a feature with no discoverable way in and no line in the
  help describing it.

  This matters most for `F1`. It exists because `Ctrl+H` does not always arrive: some
  terminals deliver it as the Backspace byte and swallow it, and a tmux configured to
  select panes with `Ctrl+H` consumes it before cozy ever sees it. In both cases `F1` is
  the only remaining way into the help — which is not much use if the help is the only
  place it is written down. The wide layout now says why it is there, the way the Browse
  row already says `(F3 for tmux)`.

- **The file top/bottom row looks like the rest of the table.** Shipped in 0.2.21, it
  wrote `M-\` and `^Home` where every neighbouring row spells `Ctrl+…` in full, put an
  alternate key in the parentheses this table reserves for explanations, and started its
  description one column late. The keys and what they do are unchanged.

## v0.2.21

### Highlights

- **The file's top and bottom finally have keys: `Alt+\` / `Alt+/`, or `Ctrl+Home` /
  `Ctrl+End`.** Those are nano's own spellings — it carries both, so cozy carries both.

  This is not a new capability so much as a missing wire. `Motion::FileTop` and
  `Motion::FileBottom` have always existed; Glide's `gg` and `G` use them. What was
  missing was any way to reach them from Edit mode, which is where cozy rests by
  default. The README documented `Ctrl+Home` / `Ctrl+End` for exactly this until a
  documentation cleanup removed the line in June — the line described a key that had
  never been written, and deleting it took away the last record that the gap existed.

  ⚠️ Neither spelling can be typed on a phone's software keyboard. That is what Glide's
  `gg` / `G` are for, and they are unchanged. With a hardware keyboard attached, both
  work.

### Fixes

- **`Ctrl+A` and `Ctrl+E` move within the line again, as the README has always said.**
  Both READMEs — and therefore the crates.io page — document them as *Line start* and
  *Line end*, and cozy's pitch is that you type like nano, where that is exactly what
  they are. What they actually did was jump to the **start and end of the whole
  document**: pressing `Ctrl+E` anywhere in a file landed you on the last line.

  The line meaning had no other key, either. Bare `Home`/`End` are unbound by default,
  the in-app help never mentioned `Ctrl+A`/`Ctrl+E` at all, and the command palette has
  no entry for them — so in Edit mode, the default resting mode, there was **no way to
  reach the end of the current line** except by holding the arrow key. That is a
  keyboard's worth of work on a desktop and a real cost on a phone, which is where cozy
  mostly runs.

  Reading views are unaffected: in the help screen and the Markdown preview, `Ctrl+A`
  and `Ctrl+E` still go to the top and bottom of the document, which is what a pager
  should do. The in-app help now lists the pair in both its wide and narrow layouts.

## v0.2.20

### Fixes

- **A half-typed `gg` no longer sticks in the read view.** In the help screen and the
  Markdown preview, pressing `g` — the first half of `gg` — shows `[g]` in the footer
  while cozy waits for the second key. Any arrow or page key left that `[g]` sitting
  there for the rest of the session: the keys that clear it are the ones handled by the
  per-mode branch, and arrows resolve in the global shortcut table and return before
  that branch is ever reached.

  The display has been there since July, but `[g]` normally lives for the few tens of
  milliseconds between two `g` presses, and the only way to strand it was to reach for
  an arrow key mid-motion. It became an everyday sight on a phone, where a finger pan
  arrives as a run of arrow keys.

## v0.2.19

### Highlights

- **The crates.io page now says how to install cozy without `cargo`.** v0.2.18 shipped
  prebuilt binaries and a Homebrew tap, and then told nobody: crates.io renders the
  README **as it was at publish time**, so the crate page kept offering
  `cargo install cozy` as the only way in — the exact gap v0.2.18 existed to close, left
  standing in the first place most people look.

  There is no way to correct that without publishing again, which is what this release
  is. ⚠️ **No code changed** — v0.2.19 is byte-for-byte the same editor as v0.2.18. If
  you already have it, there is nothing to update for.

## v0.2.18

### Highlights

- **cozy can be installed without a Rust toolchain.** Until now there was exactly one
  way in — `cargo install cozy` — which serves the half of the audience that already has
  `cargo`. The pitch is *type like nano*, so the person who most wants cozy is the one
  least likely to have a Rust toolchain at all.

  This release publishes prebuilt binaries for macOS and Linux (Apple Silicon and Intel,
  x86-64 and arm64) on the GitHub release, plus a Homebrew tap:

  ```sh
  brew install takakix2/tap/cozy
  ```

  Homebrew is the macOS answer specifically. A tarball dropped in `~/.local/bin` is on
  `PATH` by default on current Debian/Ubuntu and Fedora, and **not** on macOS — so a
  manual install "succeeds" and then `cozy` is command not found, which reads as *the
  app is broken* rather than *my PATH is short*. Homebrew's prefix is always on `PATH`.
  There is also a shell installer on the release, and it installs to `~/.local/bin`
  rather than `$CARGO_HOME/bin` for the same reason.

  ⚠️ **The code is unchanged from v0.2.17.** Nothing about the editor is different in
  this release; what changed is how you can get it. The Linux binaries keep clipboard
  support, and require glibc 2.35 or newer.

## v0.2.17

### Highlights

- **cozy now answers where its config file lives.** An embedding host could already
  *move* that file — `CozyConfig::config_dir` has always been public — but nothing
  published where it lands when the host does not move it. Half a contract: you could
  override the answer without being able to ask what you were overriding.

  So argo wrote the rule out a second time, and the two copies drifted. One machine
  ended up holding `~/Library/Application Support/cozy/config.toml` *and*
  `~/.hsh/cozy/config.toml`, and editing either one changed only one of the two ways
  of launching cozy — the same editor, the same machine, two settings.

  `cozy::user_config_path(config_dir)` is now exported. Pass the host's override to get
  the file under it; pass `None` to get the default cozy would have used
  (`$XDG_CONFIG_HOME/cozy/config.toml`, falling back to `~/.cozy/config.toml`). The
  override and its default are a pair, and only one side of the pair was reachable.

  ⚠️ **Nothing about cozy's own behaviour changed.** This release adds an export, so a
  desktop `cargo install cozy` sees no difference; it exists so a host can ask instead
  of reimplement.

## v0.2.16

### Highlights

- **Paths outside `$HOME` can be shown from the sandbox root now.** v0.2.14 shortened a
  path under `$HOME` to `~/…`, which covers what people usually open. It did nothing for
  anything above that: inside the phone app, `cozy /notes.md` still answered
  `File: [/private/var/mobile/Containers/…/notes.md]` — the container path the shell
  around it deliberately never shows, and one you cannot usefully type back.

  A host that runs cozy inside a sandbox can now say where the root is by setting
  `COZY_SANDBOX_ROOT` to the physical container path (the same shape as `COZY_COMPACT` —
  cozy cannot work this out for itself). With that, a path under the root displays as
  `/notes.md`, and typing `/notes.md` back resolves under the root, so the two directions
  agree.

  `$HOME` still wins where both apply, because it is the more specific of the two —
  otherwise `~/notes.md` would come back as `/Documents/notes.md` on iOS. A path already
  under the root is left alone rather than prefixed twice, since a host that translates
  before handing the file over will pass one in.

  ⚠️ With no `COZY_SANDBOX_ROOT` set, nothing changes at all — this is invisible on a
  desktop.

## v0.2.15

### Highlights

- **A cramped footer now offers `^Q Quit` where it used to offer `^X Exit`.** The two
  keys look like different answers and are almost the same one: `^X` and `^S` both
  land in the identical `File:` prompt, and only diverge after you press Enter. So on
  a narrow screen one of those two slots was spent saying the same thing twice, while
  the key that does something genuinely different — leave *without* saving — was not
  shown at all.

  That matters most exactly where the room is smallest. cozy runs inside a phone
  terminal, where dropping to a shell to sort it out is not the easy escape it is on
  a desktop, so the way out belongs on screen.

  Only the two cramped layouts changed: the single-row footer (three slots) and the
  narrow two-row one (under 80 columns). At full width `^X Exit` stays — nano's
  muscle memory is worth keeping where there is room for both — and the four-row
  layout already showed both.

  ⚠️ **No key was removed.** `^X` still exits; it is only off the sign.

## v0.2.14

### Highlights

- **The Save and Open prompts show `~` again instead of the resolved path.** cozy
  holds the file it opened as an absolute path, so pressing `Ctrl+S` on a file you
  opened as `~/notes.md` used to answer `File: [/home/you/notes.md]`. On a desktop
  that is merely verbose. Inside the phone app it is a leak: the host rewrites the
  path into the sandbox's real location before cozy sees it, so the prompt was
  spelling out `/data/data/com.hsh.mobile/files/notes.md` — a container path the
  shell around it deliberately never shows, and one you cannot usefully type.

  `~` had only ever worked in the *typing* direction (v0.2.12). This is the other
  half: a path under `$HOME` is shortened for display, and `Enter` expands it back,
  so the string on screen and the file that gets written are the same thing.

  Only whole path components match — with `HOME=/home/al`, `/home/alice/x` stays
  as it is rather than becoming `~ice/x`. A `HOME` of `/` never shortens: turning
  every path into `~/…` would make `~` mean nothing.

  ⚠️ The shortening happens where the prompt's buffer is seeded, not where it is
  drawn. That buffer is what you then edit, so shortening at draw time would leave
  the cursor pointing into a different string than the one on screen.

## v0.2.13

> ⓘ **0.2.12 never reached crates.io.** The version was bumped in the repository but
> not published, so what it described — the swap flushed on focus loss, and `~` in
> cozy's own prompts — ships here instead. Upgrading from 0.2.11 gets both releases
> at once.

### Highlights

- **Saving into a directory that does not exist now asks instead of refusing.**
  `Ctrl+S` on `~/.ssh/config` when there is no `~/.ssh` used to stop with
  `Directory not found` and leave you to quit, run `mkdir -p`, and start again.
  It now offers one line — `Create directory ~/.ssh? — [Enter] create  [Esc] cancel`
  — in the same shape as the swap-recovery offer: one line, two keys, anything
  else ignored.

  The two ends of this were both wrong to pick on their own. Creating it silently
  is what a typo does not deserve: `~/.shh/config` is a slip, and the whole value
  of the question is that you see the directory spelled out before it exists.
  Refusing is what nano and vim do, and it is defensible on a desktop where the
  shell is one `Ctrl+Z` away — but cozy also runs inside a phone app, where the
  shell you would drop to is a few centimetres wide. So it asks.

  Cancelling stays in the Save prompt with the typed name intact, because a wrong
  directory usually means a wrong name. `Ctrl+Q` still quits while the question is
  open — a prompt that swallows the quit key traps you, and the swap already holds
  the buffer.

## v0.2.12

### Highlights

- **The swap is written on the way out, not one tick later.** The cadence writes
  about a second after you stop typing, so a kill landing inside that second took
  the keystrokes with it. Nothing warns before a kill — but something does say when
  the app leaves the screen, and that moment was going unused. `Event::FocusLost`
  now flushes the swap on the spot. No new API was needed: losing focus already
  means "you are about to stop being the thing in front of the user", so a host
  that leaves the screen sends it, and a terminal that reports focus gives the CLI
  the same thing for free.

### Fixes

- **`~` works in the editor's own prompts.** Typing a home-relative path into
  Save As or Open — `~/.hshrc`, `~/notes.md` — failed with `Directory not found`,
  because cozy never expanded the tilde itself. Nothing was wrong on the command
  line: there the shell expands `~` before cozy ever sees it. But cozy's prompts
  have no shell in front of them, so the path was taken literally and read as a
  relative one containing a directory named `~`. `vim` (`:e ~/x`) and `nano` both
  expand it themselves, and cozy now does too — the bare `~`, and `~/…`. A
  `~user` prefix has no resolution here and is left alone, as is a `~` anywhere
  but the front, which turns up in ordinary filenames.

  This had been true since the first commit and shipped in every release. It
  stayed hidden because the common path — `cozy <file>`, then `Ctrl+S` — never
  involves a tilde reaching cozy. It surfaced on iOS, where the editor is called
  in-process and no word expansion happens anywhere, so even the command line
  arrived with the tilde intact.

## v0.2.11

### Highlights

- **Unsaved work survives a kill.** cozy now keeps a swap file — a snapshot of the
  buffer, written about a second after you stop typing (and every 200 keystrokes if
  you never stop). Open the file again after a crash, a `kill -9`, or an iOS app
  eviction, and cozy offers the edits back on one line: `[Enter]` restores,
  `[Esc]` discards. Restoring loads the buffer and leaves it unsaved — the file on
  disk is not touched until you say so.

  The swap is not a `.swp` beside your file: it lives in a state directory
  (`~/.local/state/cozy/swap`, or the host's config dir when embedded), so it
  cannot dirty a git worktree and works when the file's directory is read-only.
  It is removed on save and on a deliberate quit — it exists for the exits you
  did not choose — and an unclaimed one is swept after 14 days.

  This is vim's model, not nano's, and deliberately so: nano writes its emergency
  copy when a signal arrives, but iOS kills a backgrounded app with SIGKILL, where
  no handler runs at all. The only writes that survive are the ones already made.

### Fixes

- Saving through a symlink whose target does not exist yet (a dotfiles repo not
  cloned on this machine, a target deleted a moment ago) replaced the link with a
  regular file. The link is now followed to where it points, and the file is
  written there.

## v0.2.10

### Highlights

- Added a compact / low-spec host mode via the `COZY_COMPACT` environment
  variable (set it to anything but empty or `0`). When on, cozy uses the
  lightweight bordered welcome (a centered, width-capped box — no longer
  stretched edge-to-edge on a wide screen) instead of the block-art logo, and hides line
  numbers by default — both cut the number of cells redrawn each frame, which
  matters on full-repaint GPUs (e.g. an Android tablet's Mali-G52 driven by
  hsh-ios). The host sets it; cozy can't detect the GPU itself. A runtime
  `Ctrl+L` toggle still turns line numbers on even under compact.

## v0.2.9

### Highlights

- Added tree-sitter syntax highlighting for Markdown source (`.md`/`.markdown`)
  in the edit view, so headings, bold/italic emphasis, inline code, list/quote
  markers, and link URLs are colored while you type — not only in the
  `ratatui-markdown` preview. Colors mirror VS Code's Dark+ theme (blue
  headings/bold, purple italics, orange inline code, light-blue list markers,
  green quote markers; fenced-code-block contents stay the default color).
  Markdown uses a two-grammar parser (block + inline) via `tree-sitter-md`; the
  highlighter backend was generalized to drive it. Bumped the core `tree-sitter`
  dependency to 0.26 (required by `tree-sitter-md`).
- Refreshed the edit-mode and glide-mode README screenshots to show the new
  Markdown source highlighting.

## v0.2.8

### Highlights

- Reorganized the Help screen: split the cross-mode shortcuts out of "Edit Mode"
  into new "View" (line numbers, wrap, footer, Markdown preview) and "Global"
  (command palette, help) sections, and added the previously missing `Ctrl+L`,
  `Ctrl+W`, `Ctrl+U`, and `Ctrl+P` entries. Fixed column alignment on the
  multi-key rows.

## v0.2.7

### Highlights

- Added tree-sitter syntax highlighting for TypeScript (`.ts`/`.mts`/`.cts`/
  `.tsx`) and Go (`.go`). TypeScript inherits the JavaScript highlight query so
  keywords, strings, and comments are covered alongside the TS-specific nodes.

## v0.2.6

### Highlights

- Replaced the line-by-line regex syntax highlighter with tree-sitter (new
  default `treesitter` feature). Multi-line strings and block comments are now
  highlighted correctly, and highlights are computed for the visible window on
  change instead of per line on every frame.
- Function names are now highlighted (light blue). Disable the `treesitter`
  feature to fall back to the regex highlighter for a lighter embedded build.

## v0.2.5

### Highlights

- Added `F3` as a tmux-safe Browse shortcut. tmux's default prefix is `Ctrl+B`,
  which it swallows before cozy sees it, so Browse was unreachable inside tmux.
  `Ctrl+B` still works outside tmux.
- The in-app Help screen now lists the fallback keys (`Ctrl+B / F3` for Browse,
  `Ctrl+H / F1` for Help) so they are discoverable without crowding the footer.

## v0.2.4

### Highlights

- Fixed sluggish typing and shortcut response when editing highlighted files.
  Syntax highlighter regex sets are now compiled once per language instead of
  on every visible line on every frame.

## v0.2.3

### Highlights

- Added a mobile footer visibility toggle for low-height embedded terminals.
- Tightened one-row and compact footer layouts for iPhone-sized `hsh-ios`
  sessions.
- Kept search, goto, save, open, quit, and replace prompts usable when footer
  height is constrained.

## v0.2.2

### Highlights

- Refactored host boundaries for hsh-ios embedding: input, file I/O, config I/O,
  clipboard I/O, and startup runtime are now isolated from reducer/editor logic.
- Documented the planned session-diff workflow.

## v0.2.1

### Highlights

- Enabled Mermaid diagram rendering in Markdown preview.

## v0.2.0

### Highlights

- Added configurable footer and status bar colors via `config.toml`.
- Color settings accept named terminal colors and `#RRGGBB` true color values.
- Markdown preview now uses `ratatui-markdown` for rendered wrapping and code blocks.

## v0.1.15

### Highlights

- Added Markdown preview mode (`F2`) for rendered, read-only reading of Markdown documents.
- Supported fast reading controls in Markdown preview:
  - Navigation via `j`/`k` or `Up`/`Down`.
  - Page navigation via `PageUp`/`PageDown`.
  - Document jumps via `gg`/`G`, `Ngg`/`NG`.
  - Screen jumps via `H`/`M`/`L` (top/middle/bottom).
  - Counted movements (e.g. `5j`, `5gg`).
  - Easy return to the configured home mode using `Esc`.

## v0.1.8

### Highlights

- Documentation and presentation only (no code changes): lead the READMEs with the **Comfort First TUI** tagline, add a welcome-screen screenshot, and align the crate description with the comfort-first positioning.

## v0.1.7

### Highlights

- Added `default_mode` config option to choose your resting mode: `"edit"` (default, type like nano) or `"glide"` (navigate like vim). It governs every action's return target, not just startup — with Glide home, `Esc` round-trips back to Glide like vim's normal mode. Edit-entry verbs (`i`/`a`/`o`, change) still enter Edit regardless. Opt-in; newcomers keep zero hidden state.

### Validation

- `cargo test`: 79 tests passed.

## v0.1.6

### Highlights

- Added `cozy --version` and `cozy -V` for install verification without opening the TUI.
- Split Browse mode footer shortcuts into separate arrow-key and `hjkl` rows.

### Validation

- `cargo test`: 70 tests passed.

## v0.1.5

### Highlights

- Added Browse mode for opening directories and navigating a file tree.
- Improved save behavior for new buffers and relative filenames.
- Added collision-safe default save names such as `untitled (1).txt`.
- Updated README positioning around cozy as a small `nano` alternative with optional vim-like navigation.

### Validation

- `cargo test`: 70 tests passed.

## v0.1.4

- Added crates.io and license badges to the README files.
