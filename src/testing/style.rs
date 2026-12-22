//! Terminal styles for test results. They follow the look of jest-roblox-cli
//! and Vitest: badges for what a block is, dim text for what matters less.

use std::fmt::Display;

/// Durations above this are pointed out as slow.
const SLOW_MS: f64 = 300.0;

const FALLBACK_WIDTH: usize = 80;

#[derive(Debug, Clone, Copy)]
pub struct Style {
    pub color: bool,
    /// Width of the terminal, if the output goes to one.
    pub columns: Option<usize>,
}

macro_rules! paints {
    ($($name:ident: $code:literal,)*) => {
        $(pub fn $name(&self, text: impl Display) -> String {
            self.paint($code, text)
        })*
    };
}

impl Style {
    pub fn stdout() -> Self {
        Self {
            color: stdout_supports_color(),
            columns: columns(&console::Term::stdout()),
        }
    }

    pub fn stderr() -> Self {
        Self {
            color: crate::diagnostics::stderr_supports_color(),
            columns: columns(&console::Term::stderr()),
        }
    }

    fn width(&self) -> usize {
        self.columns.unwrap_or(FALLBACK_WIDTH)
    }

    pub fn paint(&self, code: &str, text: impl Display) -> String {
        let text = text.to_string();
        if self.color && !text.is_empty() {
            format!("\x1b[{code}m{text}\x1b[0m")
        } else {
            text
        }
    }

    paints! {
        bold: "1",
        dim: "2",
        red: "31",
        green: "32",
        yellow: "33",
        cyan: "36",
        gray: "90",
        failed: "1;31",
        passed: "1;32",
        pending: "1;33",
        dim_red: "2;31",
        run_badge: "1;30;46",
        fail_badge: "1;37;41",
        project_badge: "30;45",
    }

    /// A path with its file name standing out.
    pub fn path(&self, path: &str) -> String {
        match path.rsplit_once('/') {
            Some((directory, name)) => self.dim(format_args!("{directory}/")) + &self.bold(name),
            None => self.bold(path),
        }
    }

    pub fn duration(&self, ms: f64) -> String {
        let text = format!("{ms:.0}ms");
        if ms > SLOW_MS {
            self.yellow(text)
        } else {
            self.green(text)
        }
    }

    /// A rule across the terminal with a title in its middle.
    pub fn banner(&self, title: &str) -> String {
        let badge = format!(" {title} ");
        let rest = self.width().saturating_sub(badge.chars().count());
        let left = (rest / 2).max(1);
        let right = rest.saturating_sub(left).max(1);
        format!(
            "{}{}{}",
            self.red("─".repeat(left)),
            self.fail_badge(badge),
            self.red("─".repeat(right))
        )
    }

    /// The rule that ends failure `index` of `total`.
    pub fn failure_end(&self, index: usize, total: usize) -> String {
        let counter = format!("[{index}/{total}]");
        let fill = self.width().saturating_sub(counter.len() + 1).max(1);
        self.dim_red(format_args!("{}{counter}─", "─".repeat(fill)))
    }
}

fn columns(term: &console::Term) -> Option<usize> {
    term.size_checked()
        .map(|(_, columns)| usize::from(columns))
        .filter(|columns| *columns > 0)
}

pub fn stdout_supports_color() -> bool {
    use std::io::IsTerminal;

    if std::env::var_os("NO_COLOR").is_some_and(|value| !value.is_empty()) {
        return false;
    }
    if std::env::var_os("CLICOLOR_FORCE").is_some_and(|value| !value.is_empty() && value != "0") {
        return true;
    }
    std::io::stdout().is_terminal()
}

pub fn strip_ansi(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        if c == '\x1b' {
            // Jest only writes `ESC [ ... m`.
            for c in chars.by_ref() {
                if c.is_ascii_alphabetic() {
                    break;
                }
            }
        } else {
            out.push(c);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_style_leaves_text_alone() {
        let plain = Style {
            color: false,
            columns: Some(20),
        };
        assert_eq!(plain.path("src/a.luau"), "src/a.luau");
        assert_eq!(plain.duration(400.2), "400ms");
        assert_eq!(plain.banner("Failed"), "────── Failed ──────");
        assert_eq!(plain.failure_end(1, 2), format!("{}[1/2]─", "─".repeat(14)));
    }

    #[test]
    fn slow_durations_stand_out() {
        let color = Style {
            color: true,
            columns: Some(20),
        };
        assert_eq!(color.duration(300.0), "\x1b[32m300ms\x1b[0m");
        assert_eq!(color.duration(301.0), "\x1b[33m301ms\x1b[0m");
    }

    #[test]
    fn ansi_codes_are_stripped() {
        assert_eq!(strip_ansi("\x1b[31mred\x1b[39m \x1b[1;2mx"), "red x");
    }
}
