//! 左クリック → カーソル位置。描画（`ui/render/body.rs`）の逆算で、同じ折り返し
//! （`wrap_chunks`）と同じ幅の数え方（`byte_at_visual_col`）を使う。

use crate::state::{EditorMode, EditorState};
use crate::utils::wrap::{byte_at_visual_col, wrap_chunks};

/// 画面の `(column, row)` へカーソルを移す。編集と Glide 以外、本文の外は何もしない。
pub(crate) fn handle_click(editor: &mut EditorState, column: u16, row: u16) {
    if !matches!(editor.mode, EditorMode::Edit | EditorMode::Glide) {
        return;
    }
    let Some((area, gutter)) = editor.text_area else {
        return;
    };
    if row < area.y || row >= area.bottom() || column < area.x || column >= area.right() {
        return;
    }
    let Some(last) = editor.buffer.lines.len().checked_sub(1) else {
        return;
    };

    // 途中まで打った命令（`d` / `3` / `g` / `t`）は、クリックで取り消す。
    editor.pending_operator = None;
    editor.glide_prefix = None;
    editor.glide_find_pending = None;
    editor.glide_count.clear();

    let width = editor.text_display_width;
    let soft_wrap = editor.soft_wrap && width > 0;
    // 行番号の上（本文より左）は、その行（段）の先頭。
    let target_col = usize::from((column - area.x).saturating_sub(gutter));

    let mut rows_left = usize::from(row - area.y);
    let mut y = editor.scroll_offset.min(last);
    loop {
        let line = &editor.buffer.lines[y];
        let chunks = if soft_wrap {
            wrap_chunks(line, width)
        } else {
            vec![(0, line.len())]
        };
        // ファイルの末尾より下は、最後の行の最後の段へ。
        if rows_left < chunks.len() || y == last {
            let sub = rows_left.min(chunks.len() - 1);
            let (start, end) = chunks[sub];
            let x = byte_at_visual_col(line, start, end, target_col, sub + 1 == chunks.len());
            editor.cursor.y = y;
            editor.cursor.x = x;
            return;
        }
        rows_left -= chunks.len();
        y += 1;
    }
}
