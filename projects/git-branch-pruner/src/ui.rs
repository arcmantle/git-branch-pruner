use std::io::{self, Write};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};

use anstyle::{AnsiColor, Effects, Style};
use regex::Regex;
use terminal_size::{Width, terminal_size};

static NO_COLOR: AtomicBool = AtomicBool::new(false);

pub fn set_no_color(disabled: bool) {
    NO_COLOR.store(disabled, Ordering::Relaxed);
    if disabled {
        anstream::ColorChoice::Never.write_global();
    }
}

fn color_enabled_for_stream(choice: anstream::ColorChoice) -> bool {
    !NO_COLOR.load(Ordering::Relaxed)
        && std::env::var_os("NO_COLOR").is_none()
        && choice != anstream::ColorChoice::Never
}

fn apply_style(text: &str, style: Style, enabled: bool) -> String {
    if enabled {
        format!("{style}{text}{style:#}")
    } else {
        text.to_string()
    }
}

pub fn bold(text: &str) -> String {
    let style = Style::new().effects(Effects::BOLD);
    let enabled = color_enabled_for_stream(anstream::stdout().current_choice());
    apply_style(text, style, enabled)
}

pub fn yellow(text: &str) -> String {
    let style = Style::new().fg_color(Some(AnsiColor::Yellow.into()));
    let enabled = color_enabled_for_stream(anstream::stdout().current_choice());
    apply_style(text, style, enabled)
}

pub fn yellow_err(text: &str) -> String {
    let style = Style::new().fg_color(Some(AnsiColor::Yellow.into()));
    let enabled = color_enabled_for_stream(anstream::stderr().current_choice());
    apply_style(text, style, enabled)
}

pub fn green(text: &str) -> String {
    let style = Style::new().fg_color(Some(AnsiColor::Green.into()));
    let enabled = color_enabled_for_stream(anstream::stdout().current_choice());
    apply_style(text, style, enabled)
}

pub fn red_err(text: &str) -> String {
    let style = Style::new().fg_color(Some(AnsiColor::Red.into()));
    let enabled = color_enabled_for_stream(anstream::stderr().current_choice());
    apply_style(text, style, enabled)
}

pub fn dim(text: &str) -> String {
    let style = Style::new().effects(Effects::DIMMED);
    let enabled = color_enabled_for_stream(anstream::stdout().current_choice());
    apply_style(text, style, enabled)
}

pub fn println_out(s: &str) {
    let mut out = anstream::stdout().lock();
    let _ = writeln!(out, "{s}");
}

pub fn eprintln_err(s: &str) {
    let mut err = anstream::stderr().lock();
    let _ = writeln!(err, "{s}");
}

fn ansi_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\x1b\[[0-9;]*m").unwrap())
}

/// Returns the printable char count of `s`, ignoring ANSI escape codes.
pub fn visible_len(s: &str) -> usize {
    ansi_re().replace_all(s, "").chars().count()
}

/// Returns the current terminal width, falling back to 120.
pub fn terminal_width() -> usize {
    if let Some((Width(w), _)) = terminal_size()
        && w > 0
    {
        return w as usize;
    }
    120
}

/// Shortens `s` to at most `max_len` visible chars, appending "…" if cut.
pub fn truncate(s: &str, max_len: usize) -> String {
    if max_len == 0 {
        return String::new();
    }
    let count = s.chars().count();
    if count <= max_len {
        return s.to_string();
    }
    if max_len == 1 {
        return "…".to_string();
    }
    let mut out: String = s.chars().take(max_len - 1).collect();
    out.push('…');
    out
}

/// Prints headers and rows to stdout with automatic column alignment and branch truncation.
pub fn print_table(headers: &[&str], rows: &[Vec<String>]) {
    const COL_PAD: usize = 2;
    const MIN_BRANCH_COL: usize = 20;
    const MAX_BRANCH_COL: usize = 70;
    let n = headers.len();

    let mut widths: Vec<usize> = headers.iter().map(|h| h.chars().count()).collect();
    for row in rows {
        for (j, cell) in row.iter().enumerate().take(n) {
            let w = visible_len(cell);
            if w > widths[j] {
                widths[j] = w;
            }
        }
    }

    let other_width: usize = widths.iter().skip(1).map(|w| w + COL_PAD).sum();
    let term_cap = terminal_width()
        .saturating_sub(other_width + COL_PAD)
        .max(MIN_BRANCH_COL);
    let cap0 = MAX_BRANCH_COL.min(term_cap);
    if !widths.is_empty() && widths[0] > cap0 {
        widths[0] = cap0;
    }

    let mut stdout = anstream::stdout().lock();

    for (i, h) in headers.iter().enumerate() {
        let cell = bold(h);
        if i + 1 < n {
            let pad = (widths[i] + COL_PAD).saturating_sub(h.chars().count());
            let _ = write!(stdout, "{cell}{}", " ".repeat(pad));
        } else {
            let _ = writeln!(stdout, "{cell}");
        }
    }

    for row in rows {
        for (j, cell) in row.iter().enumerate() {
            let rendered = if j == 0 {
                truncate(cell, widths[0])
            } else {
                cell.clone()
            };
            if j + 1 < n {
                let pad = (widths[j] + COL_PAD).saturating_sub(visible_len(&rendered));
                let _ = write!(stdout, "{rendered}{}", " ".repeat(pad));
            } else {
                let _ = writeln!(stdout, "{rendered}");
            }
        }
    }
}

/// Writes a plain-text table to `w` (no color, no ellipsis truncation).
pub fn print_table_to<W: Write>(
    w: &mut W,
    headers: &[&str],
    rows: &[Vec<String>],
) -> io::Result<()> {
    const COL_PAD: usize = 2;
    let n = headers.len();

    let mut widths: Vec<usize> = headers.iter().map(|h| h.chars().count()).collect();
    for row in rows {
        for (j, cell) in row.iter().enumerate().take(n) {
            let l = cell.chars().count();
            if l > widths[j] {
                widths[j] = l;
            }
        }
    }

    for (i, h) in headers.iter().enumerate() {
        if i + 1 < n {
            let pad = (widths[i] + COL_PAD).saturating_sub(h.chars().count());
            write!(w, "{h}{}", " ".repeat(pad))?;
        } else {
            writeln!(w, "{h}")?;
        }
    }

    for row in rows {
        for (j, cell) in row.iter().enumerate() {
            if j + 1 < n {
                let pad = (widths[j] + COL_PAD).saturating_sub(cell.chars().count());
                write!(w, "{cell}{}", " ".repeat(pad))?;
            } else {
                writeln!(w, "{cell}")?;
            }
        }
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_visible_len() {
        assert_eq!(visible_len("hello"), 5);
        assert_eq!(visible_len(""), 0);
        assert_eq!(visible_len("\x1b[32mgreen\x1b[0m"), 5);
        assert_eq!(visible_len("\x1b[1;31mred text\x1b[0m"), 8);
        assert_eq!(visible_len("no color"), 8);
    }

    #[test]
    fn test_truncate() {
        assert_eq!(truncate("hello", 10), "hello");
        assert_eq!(truncate("hello", 5), "hello");
        assert_eq!(truncate("hello world", 8), "hello w…");
        assert_eq!(truncate("abcde", 3), "ab…");
        assert_eq!(truncate("ab", 2), "ab");
        assert_eq!(truncate("a", 1), "a");
        assert_eq!(truncate("ab", 1), "…");
        assert_eq!(truncate("ab", 0), "");
    }
}
