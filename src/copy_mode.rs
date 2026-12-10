use crossterm::event::{KeyCode, KeyModifiers};

use crate::input::TerminalKey;

pub(crate) fn first_non_blank_col(text: &str) -> Option<u16> {
    let mut col = 0u16;
    for ch in text.chars() {
        if !ch.is_whitespace() {
            return Some(col);
        }
        col = col.saturating_add(char_cell_width(ch));
    }
    None
}

pub(crate) fn last_character_col(text: &str) -> Option<u16> {
    let mut col = 0u16;
    let mut last_col = None;
    for ch in text.chars() {
        let width = u16::from(crate::ghostty::unicode_codepoint_width(ch as u32));
        if width > 0 {
            last_col = Some(col);
            col = col.saturating_add(width);
        }
    }
    last_col
}

/// The column a vim `f`/`F`/`t`/`T` motion lands on within one row of text.
///
/// `forward` picks the nearest match right of `cursor_col` (`f`/`t`), otherwise
/// left of it (`F`/`T`). `till` stops on the cell next to the match instead of
/// on it. `repeat` (`;`/`,`) skips a till target that would not move the cursor,
/// matching vim's default `cpoptions`. Returns `None` when nothing matches, so
/// the cursor stays put.
pub(crate) fn find_char_col(
    text: &str,
    cursor_col: u16,
    target: char,
    forward: bool,
    till: bool,
    repeat: bool,
) -> Option<u16> {
    let mut cells: Vec<(u16, char)> = Vec::new();
    let mut col = 0u16;
    for ch in text.chars() {
        let width = u16::from(crate::ghostty::unicode_codepoint_width(ch as u32));
        if width == 0 {
            continue;
        }
        cells.push((col, ch));
        col = col.saturating_add(width);
    }
    let landing = |index: usize| -> Option<u16> {
        if !till {
            return Some(cells[index].0);
        }
        if forward {
            index.checked_sub(1).map(|prev| cells[prev].0)
        } else {
            cells.get(index + 1).map(|next| next.0)
        }
    };
    let candidate = |index: usize| -> Option<u16> {
        if cells[index].1 != target {
            return None;
        }
        let col = landing(index)?;
        let moves = if forward {
            col > cursor_col
        } else {
            col < cursor_col
        };
        (moves || (!repeat && col == cursor_col)).then_some(col)
    };
    if forward {
        (0..cells.len())
            .filter(|index| cells[*index].0 > cursor_col)
            .find_map(candidate)
    } else {
        (0..cells.len())
            .rev()
            .filter(|index| cells[*index].0 < cursor_col)
            .find_map(candidate)
    }
}

fn char_cell_width(ch: char) -> u16 {
    u16::from(crate::ghostty::unicode_codepoint_width(ch as u32)).max(1)
}

pub(crate) fn copy_mode_page_lines(height: u16, half_page: bool) -> usize {
    if height <= 2 {
        1
    } else if half_page {
        usize::from(height / 2)
    } else {
        usize::from(height - 2)
    }
}

pub(crate) fn copy_mode_command_char(key: TerminalKey) -> Option<char> {
    if !key.modifiers.difference(KeyModifiers::SHIFT).is_empty() {
        return None;
    }
    if let Some(ch) = key.shifted_codepoint.and_then(char::from_u32) {
        return Some(ch);
    }
    let KeyCode::Char(ch) = key.code else {
        return None;
    };
    if key.modifiers.contains(KeyModifiers::SHIFT) {
        Some(shifted_ascii_char(ch).unwrap_or(ch))
    } else {
        Some(ch)
    }
}

fn shifted_ascii_char(ch: char) -> Option<char> {
    match ch {
        'a'..='z' => Some(ch.to_ascii_uppercase()),
        '1' => Some('!'),
        '2' => Some('@'),
        '3' => Some('#'),
        '4' => Some('$'),
        '5' => Some('%'),
        '6' => Some('^'),
        '7' => Some('&'),
        '8' => Some('*'),
        '9' => Some('('),
        '0' => Some(')'),
        '-' => Some('_'),
        '=' => Some('+'),
        '[' => Some('{'),
        ']' => Some('}'),
        '\\' => Some('|'),
        ';' => Some(':'),
        '\'' => Some('"'),
        ',' => Some('<'),
        '.' => Some('>'),
        '/' => Some('?'),
        '`' => Some('~'),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::find_char_col;

    const LINE: &str = "foo(bar, baz(qux))";

    #[test]
    fn find_forward_and_backward_land_on_the_match() {
        assert_eq!(find_char_col(LINE, 0, '(', true, false, false), Some(3));
        assert_eq!(find_char_col(LINE, 3, '(', true, false, false), Some(12));
        assert_eq!(find_char_col(LINE, 12, '(', true, false, false), None);
        assert_eq!(find_char_col(LINE, 17, '(', false, false, false), Some(12));
        assert_eq!(find_char_col(LINE, 12, '(', false, false, false), Some(3));
        assert_eq!(find_char_col(LINE, 3, '(', false, false, false), None);
    }

    #[test]
    fn till_stops_beside_the_match() {
        assert_eq!(find_char_col(LINE, 0, ',', true, true, false), Some(6));
        assert_eq!(find_char_col(LINE, 17, 'b', false, true, false), Some(10));
    }

    #[test]
    fn till_next_to_its_match_stays_put_unless_repeated() {
        // Cursor on 'o' at col 2, '(' at col 3: `t(` lands where it already is.
        assert_eq!(find_char_col(LINE, 2, '(', true, true, false), Some(2));
        // `;` skips past it to the cell before the next '('.
        assert_eq!(find_char_col(LINE, 2, '(', true, true, true), Some(11));
        // Backward: cursor on 'b' at col 4, '(' at col 3.
        assert_eq!(find_char_col(LINE, 4, '(', false, true, false), Some(4));
        assert_eq!(find_char_col(LINE, 4, '(', false, true, true), None);
    }

    #[test]
    fn wide_glyphs_advance_columns_by_their_cell_width() {
        // '日' and '本' are two cells wide, so 'x' sits at col 4.
        assert_eq!(find_char_col("日本x", 0, 'x', true, false, false), Some(4));
        assert_eq!(find_char_col("日本x", 0, 'x', true, true, false), Some(2));
        assert_eq!(find_char_col("日本x", 4, '日', false, false, false), Some(0));
    }
}
