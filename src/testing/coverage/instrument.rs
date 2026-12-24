//! Adds hit counters to Luau source.
//!
//! Ported from jest-roblox-cli (src/instrument), Copyright (c) 2026
//! Christopher Buss, MIT License. The full notice is in
//! LICENSE-jest-roblox-cli next to this file. native/luau_coverage.cpp finds
//! the places to count with Luau's own parser, and this module inserts the
//! counters there.

use std::ffi::{c_char, c_void};
use std::fmt::Write as _;

/// Global table that instrumented modules count into. The runner reads it.
const GLOBAL: &str = "__EVI_COVERAGE";

/// Zero-based line and byte column.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Default)]
pub struct Position {
    pub line: u32,
    pub column: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Span {
    pub start: Position,
    pub end: Position,
}

/// Mirrors EviLuauSite in native/luau_coverage.cpp.
#[repr(C)]
struct RawSite {
    kind: u32,
    begin: Position,
    end: Position,
    body: Position,
    name: *const c_char,
    name_len: usize,
}

const SITE_STATEMENT: u32 = 0;
const SITE_FUNCTION: u32 = 1;
const SITE_BRANCH: u32 = 2;
const SITE_BLOCK_ARM: u32 = 3;
const SITE_EXPR_ARM: u32 = 4;
const SITE_IMPLICIT_ELSE_ARM: u32 = 5;
const SITE_ERROR: u32 = 6;

unsafe extern "C" {
    fn evi_luau_coverage_sites(
        source: *const c_char,
        length: usize,
        context: *mut c_void,
        callback: extern "C" fn(*mut c_void, *const RawSite),
    );
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Function {
    pub name: String,
    pub span: Span,
    body: Position,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ArmKind {
    /// Counted at its first statement.
    Block(Position),
    /// Counted when the expression is evaluated.
    Expr,
    /// Counted in an `else` written at this position.
    ImplicitElse(Position),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Arm {
    pub span: Span,
    kind: ArmKind,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Branch {
    /// `if`, `expr-if` or `binary-expr`.
    pub kind: String,
    pub arms: Vec<Arm>,
}

/// Everything in a file that coverage counts, in source order.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Sites {
    pub statements: Vec<Span>,
    pub functions: Vec<Function>,
    pub branches: Vec<Branch>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyntaxError {
    pub position: Position,
    pub message: String,
}

#[derive(Default)]
struct Collected {
    sites: Sites,
    errors: Vec<SyntaxError>,
}

extern "C" fn collect(context: *mut c_void, site: *const RawSite) {
    // SAFETY: `find_sites` passes a `Collected` that outlives the call, and the
    // site is valid for the duration of this callback.
    let (collected, site) = unsafe { (&mut *context.cast::<Collected>(), &*site) };
    let name = || {
        // SAFETY: the C++ side passes a pointer and length of one live string.
        let bytes = unsafe { std::slice::from_raw_parts(site.name.cast::<u8>(), site.name_len) };
        String::from_utf8_lossy(bytes).into_owned()
    };
    let span = Span {
        start: site.begin,
        end: site.end,
    };
    let sites = &mut collected.sites;
    let kind = match site.kind {
        SITE_STATEMENT => return sites.statements.push(span),
        SITE_FUNCTION => {
            return sites.functions.push(Function {
                name: name(),
                span,
                body: site.body,
            });
        }
        SITE_BRANCH => {
            return sites.branches.push(Branch {
                kind: name(),
                arms: Vec::new(),
            });
        }
        SITE_ERROR => {
            return collected.errors.push(SyntaxError {
                position: site.begin,
                message: name(),
            });
        }
        SITE_BLOCK_ARM => ArmKind::Block(site.body),
        SITE_EXPR_ARM => ArmKind::Expr,
        SITE_IMPLICIT_ELSE_ARM => ArmKind::ImplicitElse(site.body),
        _ => return,
    };
    if let Some(branch) = sites.branches.last_mut() {
        branch.arms.push(Arm { span, kind });
    }
}

/// Find everything to count in `source`.
pub fn find_sites(source: &str) -> Result<Sites, Vec<SyntaxError>> {
    let mut collected = Collected::default();
    // SAFETY: the pointers stay valid for this call, which doesn't keep them.
    unsafe {
        evi_luau_coverage_sites(
            source.as_ptr().cast(),
            source.len(),
            (&raw mut collected).cast(),
            collect,
        );
    }
    if collected.errors.is_empty() {
        Ok(collected.sites)
    } else {
        Err(collected.errors)
    }
}

/// What to write first where several insertions share a position.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Order {
    /// Closing an inner expression comes before closing the one around it.
    Close(std::cmp::Reverse<Position>),
    ImplicitElse,
    /// The arm and the function a statement starts are entered before it.
    Function,
    Arm,
    Statement,
    /// Opening an outer expression comes before opening the one inside it.
    Open(std::cmp::Reverse<Position>),
}

struct Insertion {
    at: Position,
    order: Order,
    text: String,
}

/// Rewrite `source` so that it counts every site under `key`. Every line keeps
/// its number, so errors still point at the right place.
pub fn instrument(source: &str, key: &str, sites: &Sites) -> String {
    let mut insertions = Vec::new();
    for (index, span) in sites.statements.iter().enumerate() {
        insertions.push(Insertion {
            at: span.start,
            order: Order::Statement,
            text: format!("__cov_s[{}] += 1; ", index + 1),
        });
    }
    for (index, function) in sites.functions.iter().enumerate() {
        insertions.push(Insertion {
            at: function.body,
            order: Order::Function,
            text: format!(" __cov_f[{}] += 1; ", index + 1),
        });
    }
    for (branch_index, branch) in sites.branches.iter().enumerate() {
        for (arm_index, arm) in branch.arms.iter().enumerate() {
            let counter = format!("__cov_b[{}][{}] += 1", branch_index + 1, arm_index + 1);
            match arm.kind {
                ArmKind::Block(body) => insertions.push(Insertion {
                    at: body,
                    order: Order::Arm,
                    text: format!(" {counter}; "),
                }),
                ArmKind::ImplicitElse(at) => insertions.push(Insertion {
                    at,
                    order: Order::ImplicitElse,
                    text: format!(" else {counter} "),
                }),
                ArmKind::Expr => {
                    insertions.push(Insertion {
                        at: arm.span.start,
                        order: Order::Open(std::cmp::Reverse(arm.span.end)),
                        text: format!("(__cov_br({}, {}) and (", branch_index + 1, arm_index + 1),
                    });
                    insertions.push(Insertion {
                        at: arm.span.end,
                        order: Order::Close(std::cmp::Reverse(arm.span.start)),
                        text: "))".to_string(),
                    });
                }
            }
        }
    }
    insertions.sort_by_key(|insertion| (insertion.at, insertion.order));

    let lines: Vec<&str> = source.split_inclusive('\n').collect();
    let header = header_lines(&lines);
    let mut out = String::with_capacity(source.len() * 2);
    let mut insertions = insertions.into_iter().peekable();
    for (number, line) in lines.iter().enumerate() {
        if number == header {
            out.push_str(&preamble(key, sites));
        }
        let mut written = 0;
        while let Some(insertion) = insertions.next_if(|next| next.at.line as usize == number) {
            let column = (insertion.at.column as usize).clamp(written, line.len());
            out.push_str(&line[written..column]);
            out.push_str(&insertion.text);
            written = column;
        }
        out.push_str(&line[written..]);
    }
    if lines.len() == header {
        out.push_str(&preamble(key, sites));
    }
    // Sites can start on the empty line after a final newline.
    for insertion in insertions {
        out.push_str(&insertion.text);
    }
    out
}

/// Sets up a file's counters, on one line so that no line number changes.
fn preamble(key: &str, sites: &Sites) -> String {
    let mut out = format!(
        "local __cov = _G.{GLOBAL}; if not __cov then __cov = {{}}; _G.{GLOBAL} = __cov end; "
    );
    let _ = write!(
        out,
        "local __cov_s, __cov_f, __cov_b; do \
         local file = __cov[{key}]; \
         if not file then \
         local b = {{}}; for i, n in {{{arms}}} do b[i] = table.create(n, 0) end; \
         file = {{ s = table.create({statements}, 0), f = table.create({functions}, 0), b = b }}; \
         __cov[{key}] = file \
         end; \
         __cov_s, __cov_f, __cov_b = file.s, file.f, file.b end; ",
        key = quote(key),
        statements = sites.statements.len(),
        functions = sites.functions.len(),
        arms = sites
            .branches
            .iter()
            .map(|branch| branch.arms.len().to_string())
            .collect::<Vec<_>>()
            .join(", "),
    );
    let has_expr = sites
        .branches
        .iter()
        .flat_map(|branch| &branch.arms)
        .any(|arm| arm.kind == ArmKind::Expr);
    if has_expr {
        out.push_str("local function __cov_br(b, a) __cov_b[b][a] += 1; return true end; ");
    }
    out
}

fn quote(text: &str) -> String {
    let mut out = String::from("\"");
    for c in text.chars() {
        match c {
            '"' | '\\' => {
                out.push('\\');
                out.push(c);
            }
            c if c.is_control() => {
                let _ = write!(out, "\\{:03}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// How many lines the `--!strict` style directives at the top take up. They
/// only count as directives while no code comes before them.
pub fn header_lines(lines: &[&str]) -> usize {
    let mut header = 0;
    let mut closer: Option<String> = None;
    for (number, line) in lines.iter().enumerate() {
        let mut rest = *line;
        loop {
            if let Some(close) = &closer {
                let Some(index) = rest.find(close.as_str()) else {
                    break;
                };
                rest = &rest[index + close.len()..];
                closer = None;
                continue;
            }
            rest = rest.trim_start();
            if rest.is_empty() {
                break;
            }
            let Some(comment) = rest.strip_prefix("--") else {
                return header;
            };
            let level = comment
                .strip_prefix('[')
                .map(|text| text.len() - text.trim_start_matches('=').len());
            match level {
                Some(level) if comment[1 + level..].starts_with('[') => {
                    closer = Some(format!("]{}]", "=".repeat(level)));
                    rest = &comment[2 + level..];
                }
                _ => {
                    if comment.starts_with('!') {
                        header = number + 1;
                    }
                    break;
                }
            }
        }
    }
    header
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(source: &str, span: Span) -> &str {
        let offset = |position: Position| {
            source
                .split_inclusive('\n')
                .take(position.line as usize)
                .map(str::len)
                .sum::<usize>()
                + position.column as usize
        };
        &source[offset(span.start)..offset(span.end)]
    }

    fn sites(source: &str) -> Sites {
        find_sites(source).unwrap_or_else(|errors| panic!("{errors:?}\n{source}"))
    }

    /// Instrumented code has to parse and keep its line count.
    fn instrumented(source: &str) -> String {
        let out = instrument(source, "src/a.luau", &sites(source));
        if let Err(errors) = find_sites(&out) {
            panic!("{errors:?}\n{out}");
        }
        let newlines = |text: &str| text.matches('\n').count();
        assert_eq!(newlines(&out), newlines(source), "{out}");
        out
    }

    #[test]
    fn finds_statements_functions_and_branches() {
        let source = "\
local M = {}
function M.pick(a: number?, b)
    if a then
        return a
    elseif b then
        return b
    end
    return a and b or 1
end
local double = function(x) return if x then x * 2 else 0 end
return M
";
        let sites = sites(source);
        assert_eq!(sites.statements.len(), 9);
        let names: Vec<_> = sites.functions.iter().map(|f| f.name.as_str()).collect();
        assert_eq!(names, ["M.pick", "(anonymous)"]);
        let branches: Vec<_> = sites
            .branches
            .iter()
            .map(|branch| (branch.kind.as_str(), branch.arms.len()))
            .collect();
        assert_eq!(
            branches,
            [
                ("if", 3),
                ("binary-expr", 2),
                ("binary-expr", 2),
                ("expr-if", 2)
            ]
        );
        assert_eq!(text(source, sites.branches[1].arms[0].span), "a and b");
        assert_eq!(text(source, sites.branches[2].arms[1].span), "b");
    }

    #[test]
    fn counters_go_in_front_of_what_they_count() {
        let out = instrumented("if a then\n    b()\nend\nlocal c = a or b\n");
        let lines: Vec<_> = out.lines().collect();
        assert!(lines[0].ends_with("__cov_s[1] += 1; if a then"), "{out}");
        assert_eq!(lines[1], "     __cov_b[1][1] += 1; __cov_s[3] += 1; b()");
        assert_eq!(lines[2], " else __cov_b[1][2] += 1 end");
        assert_eq!(
            lines[3],
            "__cov_s[2] += 1; local c = (__cov_br(2, 1) and (a)) or (__cov_br(2, 2) and (b))"
        );
    }

    #[test]
    fn nested_and_adjacent_sites_stay_balanced() {
        instrumented("return a and b and c or (if d then e elseif f then g else h)\n");
        instrumented("return `{a and b}` .. (c or d)\n");
        instrumented("local function f() end local g = function() end\n");
        instrumented("if a then end if b then else end\n");
        instrumented("if a then b() end");
        instrumented("repeat local x = f() until x or y\n");
        instrumented("for i = 1, 3 do if i == 2 then continue end end\n");
        instrumented("local t = { f = function(self) return self and 1 end, [a or b] = 2 }\n");
        instrumented("@native local function f(): number return 1 end\n");
        instrumented("const X = 1\nreturn X\n");
        instrumented("type A = { b: number }\nexport type B<T> = T | A\nreturn nil :: any\n");
        instrumented("(f or g)()\n;(h)()\n");
        instrumented("");
        instrumented("\n\n");
    }

    #[test]
    fn directives_stay_above_the_counters() {
        let out = instrumented("--!strict\n--[[ header\n]]\n--!native\nreturn 1\n");
        let lines: Vec<_> = out.lines().collect();
        assert_eq!(&lines[..4], ["--!strict", "--[[ header", "]]", "--!native"]);
        assert!(lines[4].starts_with("local __cov ="), "{out}");

        let out = instrumented("--!strict");
        assert!(out.starts_with("--!strict"), "{out}");
        let out = instrumented("local a = 1\n--!strict\n");
        assert!(out.starts_with("local __cov ="), "{out}");
    }

    #[test]
    fn ignore_comments_remove_code() {
        let all = sites("if a then\n    b()\nelse\n    c()\nend\nd()\n");
        assert_eq!((all.statements.len(), all.branches[0].arms.len()), (4, 2));

        let next = sites("-- cov ignore next: unreachable\nif a then\n    b()\nend\nd()\n");
        assert_eq!((next.statements.len(), next.branches.len()), (1, 0));

        let then = sites("-- cov ignore if\nif a then\n    b()\nelse\n    c()\nend\n");
        assert_eq!((then.statements.len(), then.branches[0].arms.len()), (2, 1));

        let implicit = sites("--[[ cov ignore else ]]\nif a then\n    b()\nend\n");
        assert_eq!(implicit.branches[0].arms.len(), 1);

        let other = sites("-- cov ignore everything\nif a then\n    b()\nend\n");
        assert_eq!(other.statements.len(), 2);
    }

    #[test]
    fn type_functions_are_not_counted() {
        let sites = sites("type function id(t)\n    return t or nil\nend\nreturn nil\n");
        assert_eq!(sites.statements.len(), 1);
        assert!(sites.functions.is_empty() && sites.branches.is_empty());
    }

    #[test]
    fn syntax_errors_are_reported_with_their_position() {
        let errors = find_sites("local a = 1\nlocal = 2\n").unwrap_err();
        assert_eq!(errors[0].position.line, 1);
        assert!(!errors[0].message.is_empty());
    }

    #[test]
    fn keys_are_quoted() {
        assert_eq!(quote("a\"b\\c\n"), "\"a\\\"b\\\\c\\010\"");
    }
}
