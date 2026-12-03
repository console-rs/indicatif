use std::fmt::{Debug, Formatter, Write as _};
use std::io::Write as _;
use std::sync::{Arc, Mutex};

use vt100::Parser;

use crate::TermLike;

/// A thin wrapper around [`vt100::Parser`].
///
/// This is just an [`Arc`] around its internal state, so it can be freely cloned.
#[cfg_attr(docsrs, doc(cfg(feature = "in_memory")))]
#[derive(Debug, Clone)]
pub struct InMemoryTerm {
    state: Arc<Mutex<InMemoryTermState>>,
}

impl InMemoryTerm {
    pub fn new(rows: u16, cols: u16) -> InMemoryTerm {
        assert!(rows > 0, "rows must be > 0");
        assert!(cols > 0, "cols must be > 0");
        InMemoryTerm {
            state: Arc::new(Mutex::new(InMemoryTermState::new(rows, cols))),
        }
    }

    pub fn reset(&self) {
        let mut state = self.state.lock().unwrap();
        *state = InMemoryTermState::new(state.height, state.width);
    }

    /// Resizes the terminal the way most terminal emulators do: lines that wrapped are
    /// re-wrapped at the new width, and the cursor stays on the text it was on.
    ///
    /// Only the text is kept, not its formatting.
    pub fn resize(&self, rows: u16, cols: u16) {
        assert!(rows > 0, "rows must be > 0");
        assert!(cols > 0, "cols must be > 0");
        let mut state = self.state.lock().unwrap();
        state.resize(rows, cols);
    }

    pub fn contents(&self) -> String {
        let state = self.state.lock().unwrap();

        // For some reason, the `Screen::contents` method doesn't include newlines in what it
        // returns, making it useless for our purposes. So we need to manually reconstruct the
        // contents by iterating over the rows in the terminal buffer.
        let mut rows = state
            .parser
            .screen()
            .rows(0, state.width)
            .collect::<Vec<_>>();

        // Reverse the rows and trim empty lines from the end
        rows = rows
            .into_iter()
            .rev()
            .skip_while(|line| line.is_empty())
            .map(|line| line.trim_end().to_string())
            .collect();

        // Un-reverse the rows and join them up with newlines
        rows.reverse();
        rows.join("\n")
    }

    pub fn contents_formatted(&self) -> Vec<u8> {
        let state = self.state.lock().unwrap();

        // For some reason, the `Screen::contents` method doesn't include newlines in what it
        // returns, making it useless for our purposes. So we need to manually reconstruct the
        // contents by iterating over the rows in the terminal buffer.
        let mut rows = state
            .parser
            .screen()
            .rows_formatted(0, state.width)
            .collect::<Vec<_>>();

        // Reverse the rows and trim empty lines from the end
        rows = rows
            .into_iter()
            .rev()
            .skip_while(|line| line.is_empty())
            .collect();

        // Un-reverse the rows
        rows.reverse();

        // Calculate buffer size
        let reset = b"[m";
        let len = rows.iter().map(|line| line.len() + reset.len() + 1).sum();

        // Join rows up with reset codes and newlines
        let mut contents = rows.iter().fold(Vec::with_capacity(len), |mut acc, cur| {
            acc.extend_from_slice(cur);
            acc.extend_from_slice(reset);
            acc.push(b'\n');
            acc
        });

        // Remove last newline again, but leave the reset code
        contents.truncate(len.saturating_sub(1));
        contents
    }

    pub fn moves_since_last_check(&self) -> String {
        let mut s = String::new();
        for line in std::mem::take(&mut self.state.lock().unwrap().history) {
            writeln!(s, "{line:?}").unwrap();
        }
        s
    }
}

impl TermLike for InMemoryTerm {
    fn width(&self) -> u16 {
        self.state.lock().unwrap().width
    }

    fn height(&self) -> u16 {
        self.state.lock().unwrap().height
    }

    fn move_cursor_up(&self, n: usize) -> std::io::Result<()> {
        match n {
            0 => Ok(()),
            _ => {
                let mut state = self.state.lock().unwrap();
                state.history.push(Move::Up(n));
                state.write_str(&format!("\x1b[{n}A"))
            }
        }
    }

    fn move_cursor_down(&self, n: usize) -> std::io::Result<()> {
        match n {
            0 => Ok(()),
            _ => {
                let mut state = self.state.lock().unwrap();
                state.history.push(Move::Down(n));
                state.write_str(&format!("\x1b[{n}B"))
            }
        }
    }

    fn move_cursor_right(&self, n: usize) -> std::io::Result<()> {
        match n {
            0 => Ok(()),
            _ => {
                let mut state = self.state.lock().unwrap();
                state.history.push(Move::Right(n));
                state.write_str(&format!("\x1b[{n}C"))
            }
        }
    }

    fn move_cursor_left(&self, n: usize) -> std::io::Result<()> {
        match n {
            0 => Ok(()),
            _ => {
                let mut state = self.state.lock().unwrap();
                state.history.push(Move::Left(n));
                state.write_str(&format!("\x1b[{n}D"))
            }
        }
    }

    fn write_line(&self, s: &str) -> std::io::Result<()> {
        let mut state = self.state.lock().unwrap();
        state.history.push(Move::Str(s.into()));
        state.history.push(Move::NewLine);

        // Don't try to handle writing lines with additional newlines embedded in them - it's not
        // worth the extra code for something that indicatif doesn't even do. May revisit in future.
        debug_assert!(
            s.lines().count() <= 1,
            "calling write_line with embedded newlines is not allowed"
        );

        // vte100 needs the full \r\n sequence to jump to the next line and reset the cursor to
        // the beginning of the line. Be flexible and take either \n or \r\n
        state.write_str(s)?;
        state.write_str("\r\n")
    }

    fn write_str(&self, s: &str) -> std::io::Result<()> {
        let mut state = self.state.lock().unwrap();
        state.history.push(Move::Str(s.into()));
        state.write_str(s)
    }

    fn clear_line(&self) -> std::io::Result<()> {
        let mut state = self.state.lock().unwrap();
        state.history.push(Move::Clear);
        state.write_str("\r\x1b[2K")
    }

    fn clear_to_end_of_screen(&self) -> std::io::Result<()> {
        let mut state = self.state.lock().unwrap();
        state.history.push(Move::ClearToEnd);
        state.write_str("\x1b[0J")
    }

    fn flush(&self) -> std::io::Result<()> {
        let mut state = self.state.lock().unwrap();
        state.history.push(Move::Flush);
        state.parser.flush()
    }
}

struct InMemoryTermState {
    width: u16,
    height: u16,
    parser: vt100::Parser,
    history: Vec<Move>,
}

impl InMemoryTermState {
    pub(crate) fn new(rows: u16, cols: u16) -> InMemoryTermState {
        InMemoryTermState {
            width: cols,
            height: rows,
            parser: Parser::new(rows, cols, 0),
            history: vec![],
        }
    }

    pub(crate) fn write_str(&mut self, s: &str) -> std::io::Result<()> {
        self.parser.write_all(s.as_bytes())
    }

    fn resize(&mut self, rows: u16, cols: u16) {
        let screen = self.parser.screen();
        let (cursor_row, cursor_col) = screen.cursor_position();

        // Join the rows that wrapped into logical lines. A cell is `None` when it is the
        // second half of a wide character.
        let mut lines: Vec<Vec<Option<String>>> = vec![];
        let mut line = vec![];
        let mut cursor = (0, 0);
        for row in 0..self.height {
            if row == cursor_row {
                cursor = (lines.len(), line.len() + usize::from(cursor_col));
            }
            for col in 0..self.width {
                let cell = screen.cell(row, col).unwrap();
                line.push(match cell.is_wide_continuation() {
                    true => None,
                    false => Some(cell.contents().to_owned()),
                });
            }
            if !screen.row_wrapped(row) {
                lines.push(std::mem::take(&mut line));
            }
        }
        if !line.is_empty() {
            lines.push(line);
        }

        // Trim the blanks a line ends with, but not those before the cursor, and the blank
        // lines below the cursor.
        for (i, line) in lines.iter_mut().enumerate() {
            let keep = if i == cursor.0 { cursor.1 } else { 0 };
            while line.len() > keep && line.last().is_some_and(|c| c.as_deref() == Some("")) {
                line.pop();
            }
        }
        while lines.len() > cursor.0 + 1 && lines.last().is_some_and(Vec::is_empty) {
            lines.pop();
        }

        // Write the lines to a terminal tall enough to hold them all, to learn where the
        // cursor lands and how many rows the lines take.
        let feed = |parser: &mut Parser| {
            let mut at = (0, 0);
            for (i, line) in lines.iter().enumerate() {
                if i > 0 {
                    parser.process(b"\r\n");
                }
                for (j, cell) in line.iter().enumerate() {
                    if (i, j) == cursor {
                        at = parser.screen().cursor_position();
                    }
                    match cell.as_deref() {
                        Some("") => parser.process(b" "),
                        Some(s) => parser.process(s.as_bytes()),
                        None => {}
                    }
                }
                if (i, line.len()) == cursor {
                    at = parser.screen().cursor_position();
                }
            }
            at
        };
        let cells = lines.iter().map(|l| l.len() + 1).sum::<usize>();
        let tall = u16::try_from(cells).unwrap_or(u16::MAX).max(rows);
        let mut parser = Parser::new(tall, cols, 0);
        let (row, col) = feed(&mut parser);
        let used = parser.screen().cursor_position().0 + 1;
        let scrolled = used.saturating_sub(rows);

        // Write them again at the real size, then put the cursor back on its text.
        let mut parser = Parser::new(rows, cols, 0);
        feed(&mut parser);
        let row = row.saturating_sub(scrolled);
        let col = col.min(cols - 1);
        parser.process(format!("\x1b[{};{}H", row + 1, col + 1).as_bytes());

        self.parser = parser;
        self.width = cols;
        self.height = rows;
    }
}

impl Debug for InMemoryTermState {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("InMemoryTermState").finish_non_exhaustive()
    }
}

#[derive(Debug, PartialEq, Clone)]
enum Move {
    Up(usize),
    Down(usize),
    Left(usize),
    Right(usize),
    Str(String),
    NewLine,
    Clear,
    ClearToEnd,
    Flush,
}

#[cfg(test)]
mod test {
    use super::*;

    fn cursor_pos(in_mem: &InMemoryTerm) -> (u16, u16) {
        in_mem
            .state
            .lock()
            .unwrap()
            .parser
            .screen()
            .cursor_position()
    }

    #[test]
    fn line_wrapping() {
        let in_mem = InMemoryTerm::new(10, 5);
        assert_eq!(cursor_pos(&in_mem), (0, 0));

        in_mem.write_str("ABCDE").unwrap();
        assert_eq!(in_mem.contents(), "ABCDE");
        assert_eq!(cursor_pos(&in_mem), (0, 5));
        assert_eq!(
            in_mem.moves_since_last_check(),
            r#"Str("ABCDE")
"#
        );

        // Should wrap onto next line
        in_mem.write_str("FG").unwrap();
        assert_eq!(in_mem.contents(), "ABCDE\nFG");
        assert_eq!(cursor_pos(&in_mem), (1, 2));
        assert_eq!(
            in_mem.moves_since_last_check(),
            r#"Str("FG")
"#
        );

        in_mem.write_str("HIJ").unwrap();
        assert_eq!(in_mem.contents(), "ABCDE\nFGHIJ");
        assert_eq!(cursor_pos(&in_mem), (1, 5));
        assert_eq!(
            in_mem.moves_since_last_check(),
            r#"Str("HIJ")
"#
        );
    }

    #[test]
    fn write_line() {
        let in_mem = InMemoryTerm::new(10, 5);
        assert_eq!(cursor_pos(&in_mem), (0, 0));

        in_mem.write_line("A").unwrap();
        assert_eq!(in_mem.contents(), "A");
        assert_eq!(cursor_pos(&in_mem), (1, 0));
        assert_eq!(
            in_mem.moves_since_last_check(),
            r#"Str("A")
NewLine
"#
        );

        in_mem.write_line("B").unwrap();
        assert_eq!(in_mem.contents(), "A\nB");
        assert_eq!(cursor_pos(&in_mem), (2, 0));
        assert_eq!(
            in_mem.moves_since_last_check(),
            r#"Str("B")
NewLine
"#
        );

        in_mem.write_line("Longer than cols").unwrap();
        assert_eq!(in_mem.contents(), "A\nB\nLonge\nr tha\nn col\ns");
        assert_eq!(cursor_pos(&in_mem), (6, 0));
        assert_eq!(
            in_mem.moves_since_last_check(),
            r#"Str("Longer than cols")
NewLine
"#
        );
    }

    #[test]
    fn basic_functionality() {
        let in_mem = InMemoryTerm::new(10, 80);

        in_mem.write_line("This is a test line").unwrap();
        assert_eq!(in_mem.contents(), "This is a test line");
        assert_eq!(
            in_mem.moves_since_last_check(),
            r#"Str("This is a test line")
NewLine
"#
        );

        in_mem.write_line("And another line!").unwrap();
        assert_eq!(in_mem.contents(), "This is a test line\nAnd another line!");
        assert_eq!(
            in_mem.moves_since_last_check(),
            r#"Str("And another line!")
NewLine
"#
        );

        in_mem.move_cursor_up(1).unwrap();
        in_mem.write_str("TEST").unwrap();

        assert_eq!(in_mem.contents(), "This is a test line\nTESTanother line!");
        assert_eq!(
            in_mem.moves_since_last_check(),
            r#"Up(1)
Str("TEST")
"#
        );
    }

    #[test]
    fn newlines() {
        let in_mem = InMemoryTerm::new(10, 10);
        in_mem.write_line("LINE ONE").unwrap();
        in_mem.write_line("LINE TWO").unwrap();
        in_mem.write_line("").unwrap();
        in_mem.write_line("LINE FOUR").unwrap();

        assert_eq!(in_mem.contents(), "LINE ONE\nLINE TWO\n\nLINE FOUR");

        assert_eq!(
            in_mem.moves_since_last_check(),
            r#"Str("LINE ONE")
NewLine
Str("LINE TWO")
NewLine
Str("")
NewLine
Str("LINE FOUR")
NewLine
"#
        );
    }

    #[test]
    fn cursor_zero_movement() {
        let in_mem = InMemoryTerm::new(10, 80);
        in_mem.write_line("LINE ONE").unwrap();
        assert_eq!(cursor_pos(&in_mem), (1, 0));

        // Check that moving zero rows/cols does not actually move cursor
        in_mem.move_cursor_up(0).unwrap();
        assert_eq!(cursor_pos(&in_mem), (1, 0));

        in_mem.move_cursor_down(0).unwrap();
        assert_eq!(cursor_pos(&in_mem), (1, 0));

        in_mem.move_cursor_right(1).unwrap();
        assert_eq!(cursor_pos(&in_mem), (1, 1));

        in_mem.move_cursor_left(0).unwrap();
        assert_eq!(cursor_pos(&in_mem), (1, 1));

        in_mem.move_cursor_right(0).unwrap();
        assert_eq!(cursor_pos(&in_mem), (1, 1));
    }

    #[test]
    fn resize_rewraps_lines() {
        let in_mem = InMemoryTerm::new(10, 10);
        in_mem.write_line("0123456789ABCDE").unwrap();
        in_mem.write_str("xyz").unwrap();
        assert_eq!(in_mem.contents(), "0123456789\nABCDE\nxyz");

        in_mem.resize(10, 5);
        assert_eq!(in_mem.contents(), "01234\n56789\nABCDE\nxyz");
        assert_eq!(cursor_pos(&in_mem), (3, 3));

        in_mem.resize(10, 20);
        assert_eq!(in_mem.contents(), "0123456789ABCDE\nxyz");
        assert_eq!(cursor_pos(&in_mem), (1, 3));
    }

    #[test]
    fn resize_keeps_the_cursor_on_its_text() {
        let in_mem = InMemoryTerm::new(3, 10);
        in_mem.write_line("0123456789ABCDE").unwrap();
        in_mem.write_str("xyz").unwrap();
        in_mem.move_cursor_up(1).unwrap();
        assert_eq!(cursor_pos(&in_mem), (1, 3));

        // Four rows no longer fit in three: the first one scrolls away.
        in_mem.resize(3, 5);
        assert_eq!(in_mem.contents(), "56789\nABCDE\nxyz");
        assert_eq!(cursor_pos(&in_mem), (1, 3));
    }
}
