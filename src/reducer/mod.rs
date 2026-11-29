pub mod browse;
pub mod buffer;
mod click;
pub mod clipboard;
pub mod command;
pub mod cursor;
pub mod delete;
pub mod editor;
pub mod file;
pub mod helper;
pub mod insert;
pub mod operator;
pub mod replace;
pub mod search;
pub mod status;

#[cfg(test)]
mod click_test;
#[cfg(test)]
mod editor_test;
#[cfg(test)]
mod paste_test;
#[cfg(test)]
mod view_test;
#[cfg(test)]
mod wheel_test;

use crate::action::Action;
use crate::state::EditorState;

pub enum EventResult {
    Continue,
    Exit,
}

/// Read-only scrolling views (Markdown preview and Help) share one navigation
/// model: a cursor line, a scroll offset, a total line count, and a viewport
/// height. `ReadView` selects which set of `EditorState` fields to drive so the
/// same motion logic serves both.
#[derive(Clone, Copy)]
enum ReadView {
    Markdown,
    Help,
}

fn read_view(mode: &crate::state::EditorMode) -> Option<ReadView> {
    match mode {
        crate::state::EditorMode::Markdown => Some(ReadView::Markdown),
        crate::state::EditorMode::Help => Some(ReadView::Help),
        _ => None,
    }
}

/// `View`（`czv`）で**面そのものを動かす**。⚠️ 呼ぶ側がモードを確かめてから呼ぶ。
///
/// # 🚨 なぜ専用の経路が要るのか（実機で踏んだ・2026-09-12）
///
/// View は本文を `render_text_buffer` で描くので、素だと **`j` がカーソルを動かし、
/// `adjust_scroll` が端で初めて追いつく**。⚠️ カーソルは描かれない面なので、
/// これは **`j` を押しても何も起きない区間が 1 画面分ある**ことを意味する。
///
/// 📏 実測（幅 100 × 高さ 20 で `README.md`）: **`j` を 5 回押して `1/281` のまま**。
/// 20 回でようやく `22/281`。⭐⭐ **ページャーで最もよく押す鍵が、最初の 15 回死んでいた。**
///
/// ∴ View では **`scroll_offset` を動かし、カーソルをその先頭行に留める**。
/// ⭐ カーソルを置き去りにしないのは `adjust_scroll` と喧嘩しないため ——
/// 先頭行は常に可視なので、あちらは何もしない。
/// 📌 逆に `gg` / `G` / `20G` / 検索は**カーソルを動かして `adjust_scroll` に追わせる**形で
/// 既に正しく動く（📏 実測済み）。**動かすのは「面を 1 行ずつ送る」鍵だけ**。
fn view_scroll(editor: &mut EditorState, delta: isize) {
    let last = editor.buffer.lines.len().saturating_sub(1);
    let next = if delta.is_negative() {
        editor.scroll_offset.saturating_sub(delta.unsigned_abs())
    } else {
        editor.scroll_offset.saturating_add(delta as usize)
    };
    editor.scroll_offset = next.min(last);
    editor.cursor.y = editor.scroll_offset;
    editor.cursor.x = 0;
}

/// View で 1 回に送る行数。⚠️ `page_size` は 0 になりうる（描画前）ので下限を置く。
fn view_page_step(editor: &EditorState) -> usize {
    editor.page_size.max(1)
}

/// Move the highlighted hunk in session diff review. The render layer keeps it
/// on screen by adjusting its own scroll offset.
fn diff_move_hunk(editor: &mut EditorState, delta: isize) -> EventResult {
    if let Some(dr) = editor.diff_review.as_mut()
        && !dr.hunks.is_empty()
    {
        let max = dr.hunks.len() as isize - 1;
        dr.current = (dr.current as isize + delta).clamp(0, max) as usize;
    }
    EventResult::Continue
}

fn rv_line_count(editor: &EditorState, view: ReadView) -> usize {
    match view {
        ReadView::Markdown => editor
            .markdown_rendered_line_count
            .max(editor.buffer.lines.len())
            .max(1),
        ReadView::Help => editor.help_rendered_line_count.max(1),
    }
}

fn rv_page_step(editor: &EditorState, view: ReadView) -> usize {
    let height = match view {
        ReadView::Markdown => editor.markdown_view_height,
        ReadView::Help => editor.help_view_height,
    };
    if height == 0 {
        editor.page_size
    } else {
        height
    }
    .max(1)
}

fn rv_cursor(editor: &EditorState, view: ReadView) -> usize {
    match view {
        ReadView::Markdown => editor.markdown_cursor_line,
        ReadView::Help => editor.help_cursor_line,
    }
}

fn rv_scroll(editor: &EditorState, view: ReadView) -> usize {
    match view {
        ReadView::Markdown => editor.markdown_scroll_offset,
        ReadView::Help => editor.help_scroll_offset,
    }
}

fn rv_store(editor: &mut EditorState, view: ReadView, cursor: usize, scroll: usize) {
    match view {
        ReadView::Markdown => {
            editor.markdown_cursor_line = cursor;
            editor.markdown_scroll_offset = scroll;
        }
        ReadView::Help => {
            editor.help_cursor_line = cursor;
            editor.help_scroll_offset = scroll;
        }
    }
}

fn set_read_cursor(editor: &mut EditorState, view: ReadView, line: usize) {
    // Moving abandons a pending two-key motion. `take_read_count_opt` clears the
    // count half at each call site, but the prefix has no such owner — and the
    // keys that reach here most often (arrows, page keys) resolve in the global
    // shortcut table and return before the per-mode `_ => SetGlidePrefix(None)`
    // arm that clears it for a plain key. Clearing it at the one place every
    // read-view move funnels through keeps the two halves from drifting apart.
    editor.glide_prefix = None;
    let last = rv_line_count(editor, view).saturating_sub(1);
    let y = line.min(last);
    let mut scroll = rv_scroll(editor, view);
    let page = rv_page_step(editor, view);
    if y < scroll {
        scroll = y;
    } else if y >= scroll.saturating_add(page) {
        scroll = y.saturating_sub(page - 1);
    }
    rv_store(editor, view, y, scroll);
}

/// Scroll the read view itself by `delta` rows; the highlighted row stays on
/// its document line and is only pushed along when it would leave the screen.
///
/// This is what a wheel (or a finger swipe forwarded as one) means. The arrow
/// keys keep moving the highlight (`move_read_cursor`) — two vim motions, the
/// same pair vim has in `j` and `Ctrl-E`. The highlight must be kept inside the
/// visible rows here: the renderer snaps the offset back to it otherwise.
fn scroll_read_view(editor: &mut EditorState, view: ReadView, delta: isize) {
    editor.glide_prefix = None;
    let page = rv_page_step(editor, view);
    let max_scroll = rv_line_count(editor, view).saturating_sub(page);
    let current = rv_scroll(editor, view);
    let scroll = if delta.is_negative() {
        current.saturating_sub(delta.unsigned_abs())
    } else {
        current.saturating_add(delta as usize)
    }
    .min(max_scroll);
    let cursor = rv_cursor(editor, view).clamp(scroll, scroll + page - 1);
    rv_store(editor, view, cursor, scroll);
}

fn move_read_cursor(editor: &mut EditorState, view: ReadView, delta: isize) {
    let current = rv_cursor(editor, view);
    let next = if delta.is_negative() {
        current.saturating_sub(delta.unsigned_abs())
    } else {
        current.saturating_add(delta as usize)
    };
    set_read_cursor(editor, view, next);
}

fn take_read_count_opt(editor: &mut EditorState) -> Option<usize> {
    let n = if editor.glide_count.is_empty() {
        None
    } else {
        editor.glide_count.parse::<usize>().ok().filter(|&n| n >= 1)
    };
    editor.glide_count.clear();
    n
}

fn read_screen_motion(
    editor: &mut EditorState,
    view: ReadView,
    motion: crate::glide::Motion,
) -> EventResult {
    editor.glide_prefix = None;
    let top = rv_scroll(editor, view);
    let page = rv_page_step(editor, view);
    let count = take_read_count_opt(editor);
    let last = rv_line_count(editor, view).saturating_sub(1);
    let line = match motion {
        crate::glide::Motion::FileTop => match count {
            Some(line) => line.saturating_sub(1).min(last),
            None => 0,
        },
        crate::glide::Motion::FileBottom => match count {
            Some(line) => line.saturating_sub(1).min(last),
            None => last,
        },
        crate::glide::Motion::ScreenTop => top,
        crate::glide::Motion::ScreenMiddle => top.saturating_add(page / 2),
        crate::glide::Motion::ScreenBottom => top.saturating_add(page.saturating_sub(1)),
        _ => return editor::apply_editor_event(editor, &Action::GlideMove(motion)),
    };
    set_read_cursor(editor, view, line);
    EventResult::Continue
}

/// The recovery offer is two keys wide: Enter takes the unsaved edits back, Esc
/// throws them away. Anything else is ignored rather than guessed at — the one
/// thing worse than losing the edits is quietly overwriting them.
///
/// Restoring does **not** touch the file. It loads the buffer and marks it
/// modified, which is the truth: these edits were never saved. The user saves,
/// or quits and discards, exactly as if they had just typed them.
fn answer_recovery(editor: &mut EditorState, action: &Action) -> EventResult {
    match action {
        Action::Enter => {
            let recovery = editor.recovery.take().expect("checked by the caller");
            editor.buffer = crate::state::TextBuffer::from_lines(recovery.lines);
            editor.cursor = crate::state::Cursor::default();
            editor.modified = true;
            editor.highlighter.mark_dirty();
            // Persistent, not a 3-second flash: the buffer now holds edits that
            // exist nowhere but here, and the user needs to be told that for as
            // long as it is true — not for as long as they happened to be looking.
            editor.set_status_message(
                "Unsaved changes restored — save to keep them".to_string(),
                crate::state::StatusKind::Success,
                true,
            );
            EventResult::Continue
        }
        Action::Cancel => {
            editor.recovery = None;
            crate::swap::remove(editor);
            editor.set_status_message(
                "Unsaved changes discarded".to_string(),
                crate::state::editor::StatusKind::Info,
                false,
            );
            EventResult::Continue
        }
        _ => EventResult::Continue,
    }
}

/// The create-directory offer is the same two keys as the recovery one: Enter
/// creates the missing parent and finishes the save, Esc leaves the filesystem
/// alone. Anything else is ignored rather than guessed at — creating a directory
/// is the kind of side effect that must not happen because someone kept typing.
///
/// The retry goes back through `Action::Save`/`SaveAndExit` with the **same name
/// the save was called with**, so the target is resolved by `save`/`save_as`
/// exactly once. Rebuilding the path here would be a second implementation of
/// that rule, and the two would drift.
///
/// ⚠️ Cancelling does not leave the Save prompt — the typed filename is still
/// there to be corrected. `~/.shh/config` is a typo, not a request for a new
/// directory, and this is the moment the user finds out.
fn answer_create_dir(editor: &mut EditorState, action: &Action) -> EventResult {
    match action {
        Action::Enter => {
            let offer = editor.create_dir.take().expect("checked by the caller");
            if let Err(e) = std::fs::create_dir_all(&offer.dir) {
                crate::reducer::status::set_error(
                    editor,
                    &format!("Failed to create '{}': {}", offer.dir.display(), e),
                );
                return EventResult::Continue;
            }
            let retry = if offer.and_exit {
                Action::SaveAndExit(offer.fname)
            } else {
                Action::Save(offer.fname)
            };
            reduce(editor, retry)
        }
        Action::Cancel => {
            editor.create_dir = None;
            editor.set_status_message(
                "Not saved — the directory was not created".to_string(),
                crate::state::editor::StatusKind::Info,
                false,
            );
            EventResult::Continue
        }
        // ⚠️ Ctrl+Q must keep working. A question that swallows the quit key
        // traps the user inside the editor, and pressing it harder does nothing
        // visible — the worst shape a prompt can have. Quitting here is safe:
        // it is already the explicit discard path, and the swap still holds the
        // buffer for the next launch.
        Action::Quit => EventResult::Exit,
        _ => EventResult::Continue,
    }
}

pub fn reduce(editor: &mut EditorState, action: Action) -> EventResult {
    // A recovered swap is waiting for a yes or no. Answer it first: typing into a
    // buffer that is about to be replaced would silently throw the typing away.
    if editor.recovery.is_some() {
        return answer_recovery(editor, &action);
    }

    // A save is holding, waiting to be told whether to create the directory.
    // Same reason to answer first: the next keystroke would otherwise edit the
    // buffer while the user believes they are answering a question.
    if editor.create_dir.is_some() {
        return answer_create_dir(editor, &action);
    }

    // The yank flash lasts exactly until the next keypress: clear it here, before
    // dispatch, so a fresh yank in this same call can re-arm it for one frame.
    editor.yank_highlight = None;

    // Dispatch to buffer reducer for editing actions
    match action {
        Action::InsertChar(c) => match editor.mode {
            crate::state::EditorMode::Edit => insert::handle_insert_char(editor, c),
            crate::state::EditorMode::Search => {
                search::update_search_buffer(editor, c);
                EventResult::Continue
            }
            crate::state::EditorMode::Replace => {
                replace::update_replace_buffer(editor, c);
                EventResult::Continue
            }
            crate::state::EditorMode::Save
            | crate::state::EditorMode::Open
            | crate::state::EditorMode::Quit => file::update_filename_buffer(editor, c),
            crate::state::EditorMode::Goto => {
                if c.is_ascii_digit() {
                    editor.goto_line_buffer.push(c);
                }
                EventResult::Continue
            }
            crate::state::EditorMode::DiffCommitMsg => {
                editor.commit_msg_buffer.push(c);
                EventResult::Continue
            }
            _ => EventResult::Continue,
        },
        Action::InsertString(s) => clipboard::paste_string(editor, &s),
        Action::Enter => {
            // Enter is special, handled in both but depends on mode
            // insert reducer handles Insert/Edit mode Enter
            // editor reducer handles others
            match editor.mode {
                crate::state::EditorMode::Edit => insert::handle_enter(editor),
                crate::state::EditorMode::Search => search::apply_search_next(editor),
                crate::state::EditorMode::Replace => replace::apply_replace_current(editor),
                _ => editor::apply_editor_event(editor, &action),
            }
        }
        Action::Backspace => {
            match editor.mode {
                // Glide `X` deletes the char before the cursor (mirror of `x`).
                crate::state::EditorMode::Edit | crate::state::EditorMode::Glide => {
                    delete::handle_backspace(editor)
                }
                crate::state::EditorMode::Search => {
                    search::delete_from_search_buffer(editor);
                    EventResult::Continue
                }
                crate::state::EditorMode::Replace => {
                    replace::delete_from_replace_buffer(editor);
                    EventResult::Continue
                }
                crate::state::EditorMode::Save
                | crate::state::EditorMode::Open
                | crate::state::EditorMode::Quit => file::delete_from_filename_buffer(editor),
                crate::state::EditorMode::Goto => {
                    editor.goto_line_buffer.pop();
                    EventResult::Continue
                }
                crate::state::EditorMode::DiffCommitMsg => {
                    editor.commit_msg_buffer.pop();
                    EventResult::Continue
                }
                _ => EventResult::Continue,
            }
        }
        Action::Delete => match editor.mode {
            crate::state::EditorMode::Save
            | crate::state::EditorMode::Open
            | crate::state::EditorMode::Quit => file::delete_char_at_cursor(editor),
            crate::state::EditorMode::Search => {
                search::delete_search_char_at_cursor(editor);
                EventResult::Continue
            }
            crate::state::EditorMode::Replace => {
                replace::delete_replace_char_at_cursor(editor);
                EventResult::Continue
            }
            _ => delete::handle_delete(editor),
        },
        Action::PasteFromClipboard => clipboard::paste_from_clipboard(editor),
        Action::ReplaceCurrent => replace::apply_replace_current(editor),
        Action::ReplaceAll => replace::apply_replace_all(editor),
        // ⭐ View（`czv`）の `n` / `N` は閲覧専用の起点で送る（`#18`）。欄の中は従来どおり。
        Action::SearchNext if editor.mode == crate::state::EditorMode::View => {
            search::apply_view_search_step(editor, true)
        }
        Action::SearchPrevious if editor.mode == crate::state::EditorMode::View => {
            search::apply_view_search_step(editor, false)
        }
        Action::SearchNext => search::apply_search_next(editor),
        Action::SearchPrevious => search::apply_search_previous(editor),
        Action::SearchConfirm => search::apply_search_confirm(editor),
        Action::AlignMatch(align) => search::apply_align_match(editor, align),
        Action::ToggleSearchMode => search::apply_toggle_search_mode(editor),
        Action::SwitchFocus => replace::apply_switch_focus(editor),
        Action::MoveLeft => {
            match editor.mode {
                crate::state::EditorMode::Save
                | crate::state::EditorMode::Open
                | crate::state::EditorMode::Quit => file::move_filename_cursor_left(editor),
                crate::state::EditorMode::Search => {
                    search::move_search_cursor_left(editor);
                    EventResult::Continue
                }
                crate::state::EditorMode::Replace => {
                    replace::move_replace_cursor_left(editor);
                    EventResult::Continue
                }
                // ← collapses a dir / moves to the parent in the tree.
                crate::state::EditorMode::Browse => browse::collapse_or_parent(editor),
                _ => editor::apply_editor_event(editor, &action),
            }
        }
        Action::MoveRight => {
            match editor.mode {
                crate::state::EditorMode::Save
                | crate::state::EditorMode::Open
                | crate::state::EditorMode::Quit => file::move_filename_cursor_right(editor),
                crate::state::EditorMode::Search => {
                    search::move_search_cursor_right(editor);
                    EventResult::Continue
                }
                crate::state::EditorMode::Replace => {
                    replace::move_replace_cursor_right(editor);
                    EventResult::Continue
                }
                // → expands a dir / opens a file in the tree.
                crate::state::EditorMode::Browse => browse::expand_or_open(editor),
                _ => editor::apply_editor_event(editor, &action),
            }
        }
        Action::Home => match editor.mode {
            crate::state::EditorMode::Save
            | crate::state::EditorMode::Open
            | crate::state::EditorMode::Quit => file::move_filename_cursor_home(editor),
            crate::state::EditorMode::Search => {
                search::move_search_cursor_home(editor);
                EventResult::Continue
            }
            crate::state::EditorMode::Replace => {
                replace::move_replace_cursor_home(editor);
                EventResult::Continue
            }
            _ => {
                if let Some(view) = read_view(&editor.mode) {
                    set_read_cursor(editor, view, 0);
                    EventResult::Continue
                } else {
                    editor::apply_editor_event(editor, &action)
                }
            }
        },
        Action::End => match editor.mode {
            crate::state::EditorMode::Save
            | crate::state::EditorMode::Open
            | crate::state::EditorMode::Quit => file::move_filename_cursor_end(editor),
            crate::state::EditorMode::Search => {
                search::move_search_cursor_end(editor);
                EventResult::Continue
            }
            crate::state::EditorMode::Replace => {
                replace::move_replace_cursor_end(editor);
                EventResult::Continue
            }
            _ => {
                if let Some(view) = read_view(&editor.mode) {
                    let last = rv_line_count(editor, view).saturating_sub(1);
                    set_read_cursor(editor, view, last);
                    EventResult::Continue
                } else {
                    editor::apply_editor_event(editor, &action)
                }
            }
        },
        // Browse mode reuses MoveUp/MoveDown for cursor motion and PageTop/PageBottom
        // for gg/G; dispatch those to the tree, leaving every other mode untouched.
        Action::MoveUp => match editor.mode {
            crate::state::EditorMode::Browse => browse::move_up(editor),
            crate::state::EditorMode::DiffReview => diff_move_hunk(editor, -1),
            _ => {
                if editor.mode == crate::state::EditorMode::View {
                    let n = take_read_count_opt(editor).unwrap_or(1);
                    view_scroll(editor, -(n as isize));
                    EventResult::Continue
                } else if let Some(view) = read_view(&editor.mode) {
                    let n = take_read_count_opt(editor).unwrap_or(1);
                    move_read_cursor(editor, view, -(n as isize));
                    EventResult::Continue
                } else {
                    editor::apply_editor_event(editor, &action)
                }
            }
        },
        Action::MoveDown => match editor.mode {
            crate::state::EditorMode::Browse => browse::move_down(editor),
            crate::state::EditorMode::DiffReview => diff_move_hunk(editor, 1),
            _ => {
                if editor.mode == crate::state::EditorMode::View {
                    let n = take_read_count_opt(editor).unwrap_or(1);
                    view_scroll(editor, n as isize);
                    EventResult::Continue
                } else if let Some(view) = read_view(&editor.mode) {
                    let n = take_read_count_opt(editor).unwrap_or(1);
                    move_read_cursor(editor, view, n as isize);
                    EventResult::Continue
                } else {
                    editor::apply_editor_event(editor, &action)
                }
            }
        },
        Action::PageUp => {
            if editor.mode == crate::state::EditorMode::View {
                let n = take_read_count_opt(editor).unwrap_or(1);
                view_scroll(editor, -((view_page_step(editor) * n) as isize));
                EventResult::Continue
            } else if let Some(view) = read_view(&editor.mode) {
                let n = take_read_count_opt(editor).unwrap_or(1);
                move_read_cursor(editor, view, -((rv_page_step(editor, view) * n) as isize));
                EventResult::Continue
            } else {
                editor::apply_editor_event(editor, &action)
            }
        }
        Action::PageDown => {
            if editor.mode == crate::state::EditorMode::View {
                let n = take_read_count_opt(editor).unwrap_or(1);
                view_scroll(editor, (view_page_step(editor) * n) as isize);
                EventResult::Continue
            } else if let Some(view) = read_view(&editor.mode) {
                let n = take_read_count_opt(editor).unwrap_or(1);
                move_read_cursor(editor, view, (rv_page_step(editor, view) * n) as isize);
                EventResult::Continue
            } else {
                editor::apply_editor_event(editor, &action)
            }
        }
        Action::FetchRemoteImages => {
            fetch_remote_images(editor);
            EventResult::Continue
        }
        Action::Click { column, row } => {
            click::handle_click(editor, column, row);
            EventResult::Continue
        }
        Action::Wheel(delta) => {
            if editor.mode == crate::state::EditorMode::View {
                editor.glide_prefix = None;
                view_scroll(editor, delta);
            } else if let Some(view) = read_view(&editor.mode) {
                scroll_read_view(editor, view, delta);
            } else if matches!(
                editor.mode,
                crate::state::EditorMode::Edit | crate::state::EditorMode::Glide
            ) {
                // 編集中はカーソルを動かす —— argotty の指のスワイプが以前から送っていた ↑/↓ と同じ。
                // 端末のホイールがここへ来るのは、`mouse` が有効でマウス報告を頼んでいる間（`event_loop`）。
                let step = if delta.is_negative() {
                    Action::MoveUp
                } else {
                    Action::MoveDown
                };
                for _ in 0..delta.unsigned_abs() {
                    editor::apply_editor_event(editor, &step);
                }
            }
            EventResult::Continue
        }
        Action::HalfPageUp => {
            if editor.mode == crate::state::EditorMode::View {
                let n = take_read_count_opt(editor).unwrap_or(1);
                let step = (view_page_step(editor) / 2).max(1);
                view_scroll(editor, -((step * n) as isize));
                EventResult::Continue
            } else if let Some(view) = read_view(&editor.mode) {
                let n = take_read_count_opt(editor).unwrap_or(1);
                let step = (rv_page_step(editor, view) / 2).max(1);
                move_read_cursor(editor, view, -((step * n) as isize));
                EventResult::Continue
            } else {
                editor::apply_editor_event(editor, &action)
            }
        }
        Action::HalfPageDown => {
            if editor.mode == crate::state::EditorMode::View {
                let n = take_read_count_opt(editor).unwrap_or(1);
                let step = (view_page_step(editor) / 2).max(1);
                view_scroll(editor, (step * n) as isize);
                EventResult::Continue
            } else if let Some(view) = read_view(&editor.mode) {
                let n = take_read_count_opt(editor).unwrap_or(1);
                let step = (rv_page_step(editor, view) / 2).max(1);
                move_read_cursor(editor, view, (step * n) as isize);
                EventResult::Continue
            } else {
                editor::apply_editor_event(editor, &action)
            }
        }
        Action::PageTop => match editor.mode {
            crate::state::EditorMode::Browse => browse::goto_top(editor),
            _ => {
                if let Some(view) = read_view(&editor.mode) {
                    set_read_cursor(editor, view, 0);
                    EventResult::Continue
                } else {
                    editor::apply_editor_event(editor, &action)
                }
            }
        },
        Action::PageBottom => match editor.mode {
            crate::state::EditorMode::Browse => browse::goto_bottom(editor),
            _ => {
                if let Some(view) = read_view(&editor.mode) {
                    let last = rv_line_count(editor, view).saturating_sub(1);
                    set_read_cursor(editor, view, last);
                    EventResult::Continue
                } else {
                    editor::apply_editor_event(editor, &action)
                }
            }
        },
        // `Motion::FileTop`/`FileBottom` already existed for Glide's `gg`/`G`; only the
        // keys were missing. ⚠️ Read views answer here, before the edit buffer, so
        // `Ctrl+Home` in Help means the same as `Ctrl+A` there — a pager's top.
        Action::FileTop => match editor.mode {
            crate::state::EditorMode::Browse => browse::goto_top(editor),
            _ => {
                if let Some(view) = read_view(&editor.mode) {
                    set_read_cursor(editor, view, 0);
                    EventResult::Continue
                } else {
                    editor::apply_editor_event(editor, &action)
                }
            }
        },
        Action::FileBottom => match editor.mode {
            crate::state::EditorMode::Browse => browse::goto_bottom(editor),
            _ => {
                if let Some(view) = read_view(&editor.mode) {
                    let last = rv_line_count(editor, view).saturating_sub(1);
                    set_read_cursor(editor, view, last);
                    EventResult::Continue
                } else {
                    editor::apply_editor_event(editor, &action)
                }
            }
        },
        Action::GlideMove(motion) => {
            if let Some(view) = read_view(&editor.mode) {
                read_screen_motion(editor, view, motion)
            } else {
                editor::apply_editor_event(editor, &action)
            }
        }
        Action::Cancel => match editor.mode {
            crate::state::EditorMode::Browse => browse::cancel(editor),
            crate::state::EditorMode::DiffReview => {
                editor.diff_review = None;
                editor.enter_mode(editor.home_mode());
                EventResult::Continue
            }
            // Esc out of the commit prompt returns to the review, not home — the
            // approved hunks are still pending; only the message entry is aborted.
            crate::state::EditorMode::DiffCommitMsg => {
                editor.enter_mode(crate::state::EditorMode::DiffReview);
                EventResult::Continue
            }
            // ⭐ `View`（`czv`）では `Esc` が**終了**する。
            //
            // 🚨 他のどの面でも `Esc` は「一段戻る」だが、**`czv` には戻る先が無い**
            // （閲覧が最上段）。⚠️ そこで「何もしない」に倒すと、全画面のビューアで
            // Esc を押して無反応 ＝ **死んで見える**。
            //
            // 📌 出口が 3 つ（`Ctrl+Q` / `Esc` / `q`）在るのは冗長ではなく
            // **3 種類の利用者に効かせるため**（デスクトップ・モバイル・エージェント）。
            // ⭐ 失う物が無い面なので、出口は軽いほどよい（`#14`）。
            crate::state::EditorMode::View => EventResult::Exit,
            _ => editor::apply_editor_event(editor, &action),
        },
        Action::BrowseExpandOrOpen => browse::expand_or_open(editor),
        Action::BrowseCollapseOrParent => browse::collapse_or_parent(editor),
        Action::BrowseStartFilter => browse::start_filter(editor),
        Action::BrowseFilterChar(c) => browse::filter_char(editor, c),
        Action::BrowseFilterBackspace => browse::filter_backspace(editor),
        Action::CommandInput(c) => command::input_char(editor, c),
        Action::CommandBackspace => command::backspace(editor),
        Action::CommandMoveUp => command::move_up(editor),
        Action::CommandMoveDown => command::move_down(editor),
        Action::CommandComplete => command::complete(editor),
        Action::CommandExecute => command::execute(editor),

        _ => editor::apply_editor_event(editor, &action),
    }
}

/// `i`（Markdown プレビュー）: 画面に出ている URL の画像を取りに行く。
///
/// 相手は前回描いたときに数えた物（`markdown_remote_images`）—— 描けない端末やプレビュー以外では
/// 空なので何も起きない。始めた数を伝え、取れた物は描画ループが描き直して出す。
fn fetch_remote_images(editor: &mut EditorState) {
    let asked = editor.mode == crate::state::EditorMode::Markdown
        && !editor.markdown_remote_images.is_empty();
    #[cfg(feature = "remote-images")]
    if asked {
        let started = crate::imageview::fetch::request(&editor.markdown_remote_images);
        let msg = match started {
            0 => "Images: already fetched".to_string(),
            1 => "Images: fetching 1".to_string(),
            n => format!("Images: fetching {n}"),
        };
        editor.set_status_message(msg, crate::state::editor::StatusKind::Info, false);
    }
    #[cfg(not(feature = "remote-images"))]
    let _ = asked;
}
