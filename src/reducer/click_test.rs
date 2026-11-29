//! 左クリック（`Action::Click`）の検体。
//!
//! ⭐ 位置は**実際に描いた画面**から取る —— 逆算が描画とずれたら、ここが赤になる。

use crate::action::Action;
use crate::reducer::reduce;
use crate::state::{EditorMode, EditorState, TextBuffer};
use crate::ui::render::render_text_buffer;
use ratatui::{Terminal, backend::TestBackend, layout::Rect};

/// `lines` を幅 `width` × 高さ 6 の本文に描いた編集面。本文は画面の 1 行目から
/// （0 行目に何か在るときの形）。行番号は 1 桁 ＝ 本文は 4 桁目から。
fn drawn(lines: &[&str], width: u16, numbers: bool) -> EditorState {
    let mut editor = EditorState::new(None);
    editor.buffer = TextBuffer::from_lines(lines.iter().map(|s| s.to_string()).collect());
    editor.mode = EditorMode::Edit;
    editor.show_line_numbers_runtime = Some(numbers);
    editor.soft_wrap = true;
    redraw(&mut editor, width);
    editor
}

fn redraw(editor: &mut EditorState, width: u16) {
    let mut term = Terminal::new(TestBackend::new(width, 8)).unwrap();
    term.draw(|f| render_text_buffer(editor, f, Rect::new(0, 1, width, 6)))
        .unwrap();
}

fn click(editor: &mut EditorState, column: u16, row: u16) -> (usize, usize) {
    reduce(editor, Action::Click { column, row });
    (editor.cursor.y, editor.cursor.x)
}

#[test]
fn a_click_lands_on_the_character_under_it() {
    let mut e = drawn(&["abcdef", "ghijkl"], 30, true);
    assert_eq!(click(&mut e, 4, 1), (0, 0));
    assert_eq!(click(&mut e, 7, 2), (1, 3));
}

/// 行番号の上は行頭、行末より右は行末、ファイルより下は最後の行。
#[test]
fn clicks_outside_the_text_clamp_to_the_line() {
    let mut e = drawn(&["abcdef", "gh"], 30, true);
    e.cursor.x = 3;
    assert_eq!(click(&mut e, 1, 1), (0, 0));
    assert_eq!(click(&mut e, 20, 1), (0, 6));
    assert_eq!(click(&mut e, 5, 5), (1, 1));
}

#[test]
fn without_line_numbers_the_text_starts_at_the_left_edge() {
    let mut e = drawn(&["abcdef"], 30, false);
    assert_eq!(click(&mut e, 2, 1), (0, 2));
}

/// 全角は 2 桁のどちらを押しても同じ字。TAB は空白の幅のどこでも TAB。
#[test]
fn wide_characters_and_tabs_are_counted_by_their_columns() {
    let mut e = drawn(&["あいう", "a\tb"], 30, false);
    assert_eq!(click(&mut e, 2, 1), (0, 3));
    assert_eq!(click(&mut e, 3, 1), (0, 3));
    assert_eq!(click(&mut e, 5, 2), (1, 1));
    assert_eq!(click(&mut e, 8, 2), (1, 2));
}

/// 折り返した 2 段目は同じ行の続き。その下の行は段の数だけずれる。
#[test]
fn wrapped_rows_map_back_to_their_line() {
    let mut e = drawn(&["abcdefghijKLMNO", "next"], 10, false);
    assert_eq!(click(&mut e, 2, 2), (0, 12));
    assert_eq!(click(&mut e, 1, 3), (1, 1));
}

#[test]
fn a_scrolled_view_counts_from_its_first_line() {
    let lines: Vec<String> = (0..20).map(|n| format!("line{n}")).collect();
    let refs: Vec<&str> = lines.iter().map(String::as_str).collect();
    let mut e = drawn(&refs, 30, false);
    e.cursor.y = 12;
    redraw(&mut e, 30);
    let top = e.scroll_offset;
    assert!(top > 0);
    assert_eq!(click(&mut e, 0, 1), (top, 0));
}

/// 本文の外の行（帯・ステータス）と、編集でないモードでは動かない。
#[test]
fn rows_outside_the_buffer_and_other_modes_do_nothing() {
    let mut e = drawn(&["abc", "def"], 30, false);
    assert_eq!(click(&mut e, 2, 0), (0, 0));
    assert_eq!(click(&mut e, 2, 7), (0, 0));
    e.mode = EditorMode::Search;
    assert_eq!(click(&mut e, 2, 2), (0, 0));
}

/// 打ちかけの `d` はクリックで消える（残ると次の移動が削除になる）。
#[test]
fn a_click_drops_a_half_typed_command() {
    let mut e = drawn(&["abc", "def"], 30, false);
    e.mode = EditorMode::Glide;
    e.pending_operator = Some(crate::glide::Operator::Delete);
    e.glide_count = "3".to_string();
    assert_eq!(click(&mut e, 1, 2), (1, 1));
    assert!(e.pending_operator.is_none());
    assert!(e.glide_count.is_empty());
}
