use super::*;
use ratatui::crossterm::event::KeyModifiers;

#[test]
fn the_view_holds_the_cursor_at_every_size() {
    for total in 0..24 {
        for height in 0..12 {
            for cursor in 0..total {
                let v = view(total, height, cursor);
                let at = format!("view({total}, {height}, {cursor})");
                if height > 0 {
                    assert!(v.rows.contains(&cursor), "{at} lost the cursor");
                }
                let lines = v.rows.len() + usize::from(v.above > 0) + usize::from(v.below > 0);
                assert!(lines <= height, "{at} asks for {lines} of {height} lines");
            }
        }
    }
}

/// While the matrix is down its keys belong to the prompt.
#[test]
fn the_matrix_takes_no_prompt_keys_while_down() {
    for code in [
        KeyCode::Up,
        KeyCode::Down,
        KeyCode::BackTab,
        KeyCode::Enter,
        KeyCode::Esc,
    ] {
        assert_eq!(
            nav(&KeyEvent::new(code, KeyModifiers::NONE), false),
            None,
            "{code:?} was taken from the prompt"
        );
    }
}

/// The transcript gives way first, down to its last line.
#[test]
fn two_lines_of_the_strip_stand_while_a_line_is_left() {
    for (taken, lines) in [(3, 8), (12, 3), (15, 2), (18, 2), (19, 1), (20, 0)] {
        assert_eq!(height(24, taken, 20), lines, "{taken}");
    }
    assert_eq!(height(24, 3, 2), 2);
}
