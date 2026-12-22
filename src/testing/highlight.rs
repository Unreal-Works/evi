//! Syntax highlighting for the code around a failure, with the token colors
//! that Vitest and jest-roblox-cli use.

use full_moon::LuaVersion;
use full_moon::tokenizer::{Lexer, LexerResult, Symbol, Token, TokenType};

const KEYWORD: &str = "35";
const STRING: &str = "32";
const VALUE: &str = "34";
const COMMENT: &str = "90";

/// The lines of `source` with ANSI colors. Code that can't be read as Luau
/// comes back as it is.
pub fn lines(source: &str) -> Vec<String> {
    let mut out = String::with_capacity(source.len() * 2);
    let tokens = match Lexer::new(source, LuaVersion::luau()).collect() {
        LexerResult::Ok(tokens) | LexerResult::Recovered(tokens, _) => tokens,
        LexerResult::Fatal(_) => Vec::new(),
    };
    let mut end = 0;
    for (index, token) in tokens.iter().enumerate() {
        let range = token.start_position().bytes()..token.end_position().bytes();
        // A broken token can leave a gap. Never lose the text in it.
        let Some(text) = source.get(range.clone()).filter(|_| range.start >= end) else {
            continue;
        };
        out.push_str(source.get(end..range.start).unwrap_or_default());
        end = range.end;
        match color(token, next(&tokens, index)) {
            Some(code) => paint(&mut out, text, code),
            None => out.push_str(text),
        }
    }
    out.push_str(source.get(end..).unwrap_or_default());
    out.lines().map(str::to_string).collect()
}

/// Paint each line on its own, since the lines get split up.
fn paint(out: &mut String, text: &str, code: &str) {
    for (index, line) in text.split('\n').enumerate() {
        if index > 0 {
            out.push('\n');
        }
        if !line.trim().is_empty() {
            out.push_str(&format!("\x1b[{code}m{line}\x1b[0m"));
        }
    }
}

fn next(tokens: &[Token], index: usize) -> Option<&TokenType> {
    tokens[index + 1..]
        .iter()
        .map(Token::token_type)
        .find(|token| !token.is_trivia())
}

fn color(token: &Token, next: Option<&TokenType>) -> Option<&'static str> {
    match token.token_type() {
        TokenType::SingleLineComment { .. }
        | TokenType::MultiLineComment { .. }
        | TokenType::Shebang { .. } => Some(COMMENT),
        TokenType::StringLiteral { .. } | TokenType::InterpolatedString { .. } => Some(STRING),
        TokenType::Number { .. } => Some(VALUE),
        TokenType::Symbol { symbol } => match symbol {
            Symbol::True | Symbol::False | Symbol::Nil => Some(VALUE),
            _ => symbol
                .to_string()
                .starts_with(|c: char| c.is_ascii_alphabetic())
                .then_some(KEYWORD),
        },
        TokenType::Identifier { identifier } => match (identifier.as_str(), next) {
            // Luau's contextual keywords.
            ("type" | "export", Some(TokenType::Identifier { .. })) => Some(KEYWORD),
            // Calls and function names.
            (
                _,
                Some(TokenType::Symbol {
                    symbol: Symbol::LeftParen,
                }),
            ) => Some(VALUE),
            _ => None,
        },
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::style::strip_ansi;

    #[test]
    fn colors_tokens_and_keeps_the_text() {
        let source = "local x = f(\"a\", 1) -- note\n--[[ two\nlines ]]\nreturn `{x} b`, nil\n";
        let lines = lines(source);
        assert_eq!(
            lines[0],
            "\x1b[35mlocal\x1b[0m x = \x1b[34mf\x1b[0m(\x1b[32m\"a\"\x1b[0m, \
             \x1b[34m1\x1b[0m) \x1b[90m-- note\x1b[0m"
        );
        assert_eq!(lines[1], "\x1b[90m--[[ two\x1b[0m");
        assert_eq!(lines[2], "\x1b[90mlines ]]\x1b[0m");
        let plain: Vec<_> = lines.iter().map(|line| strip_ansi(line)).collect();
        assert_eq!(plain, source.lines().collect::<Vec<_>>());
    }

    #[test]
    fn broken_code_keeps_its_text() {
        for source in ["local = \"open\nprint(1)", "x = 'é' ? 2\n`{", "\u{0}é\n"] {
            let plain: Vec<_> = lines(source).iter().map(|line| strip_ansi(line)).collect();
            assert_eq!(plain, source.lines().collect::<Vec<_>>());
        }
    }
}
