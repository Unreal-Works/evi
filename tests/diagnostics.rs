//! Checks that `evi fmt --check`, `evi lint` and `evi analyze` report exactly
//! the problems that examples/diagnostics was written to have.

use std::path::Path;
use std::process::Command;

/// Runs evi in the example and returns each problem as `path:line severity[code]: message`.
fn diagnostics(args: &[&str]) -> Vec<String> {
    let output = Command::new(env!("CARGO_BIN_EXE_evi"))
        .env("EVI_SKIP_LAUNCHER", "1")
        .env("XDG_CACHE_HOME", env!("CARGO_TARGET_TMPDIR"))
        .args(args)
        .current_dir(Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/diagnostics"))
        .env("NO_COLOR", "1")
        .output()
        .expect("run evi");
    let text = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(1), "{text}");

    let mut found = Vec::new();
    let mut header = "";
    for line in text.lines() {
        if line.starts_with("error[") || line.starts_with("warning[") {
            header = line;
        } else if let Some((_, location)) = line.split_once("┌─ ") {
            let (location, _column) = location.rsplit_once(':').expect("path:line:column");
            found.push(format!("{} {header}", location.replace('\\', "/")));
        }
    }
    found.sort();
    found
}

#[test]
fn fmt_reports_the_unformatted_file() {
    // Without --check, fmt would fix the example.
    assert_eq!(
        diagnostics(&["fmt", "--check"]),
        [
            "src/client/Broken.client.luau:5 error[parse_error]: expected `)` to close function call",
            "src/client/Hud.client.luau:5 error[unformatted]: file is not formatted",
        ]
    );
}

#[test]
fn lint_reports_each_selene_lint() {
    assert_eq!(
        diagnostics(&["lint"]),
        [
            "src/client/Broken.client.luau:5 error[parse_error]: expected `)` to close function call",
            "src/client/Hud.client.luau:16 warning[multiple_statements]: only one statement per line is allowed",
            "src/server/Combat.server.luau:15 error[if_same_then_else]: this has the same block as a previous if",
            "src/server/Combat.server.luau:19 warning[empty_if]: empty if block",
            "src/server/Combat.server.luau:25 error[almost_swapped]: this looks like you are trying to swap `left` and `right`",
            "src/server/Combat.server.luau:29 warning[divide_by_zero]: dividing by zero is not allowed, use math.huge instead",
            "src/server/Combat.server.luau:32 error[suspicious_reverse_loop]: this loop will only ever run once at most",
            "src/server/Combat.server.luau:38 warning[shadowing]: shadowing variable `damage`",
            "src/server/Combat.server.luau:9 warning[unused_variable]: unusedBonus is assigned a value, but never used",
            "src/shared/Inventory.luau:39 error[undefined_variable]: `Inventry` is not defined",
        ]
    );
}

#[test]
fn analyze_reports_each_type_error() {
    assert_eq!(
        diagnostics(&["analyze"]),
        [
            "src/client/Broken.client.luau:6 error[SyntaxError]: Expected ')' (to close '(' at line 5), got 'end'",
            "src/server/Combat.server.luau:32 warning[ForRange]: For loop should iterate backwards; did you forget to specify -1 as step?",
            "src/server/Combat.server.luau:9 warning[LocalUnused]: Variable 'unusedBonus' is never used; prefix with '_' to silence",
            "src/shared/Inventory.luau:25 error[TypeError]: Expected this to be 'number', but got 'string'",
            "src/shared/Inventory.luau:28 error[TypeError]: Key 'amount' not found in table 'Item'",
            "src/shared/Inventory.luau:32 error[TypeError]: Expected this to be 'number', but got 'string'",
            "src/shared/Inventory.luau:36 error[TypeError]: Table type '{ name: string }' not compatible with type 'Item' because the former is missing field 'count'",
            "src/shared/Inventory.luau:39 error[TypeError]: Unknown global 'Inventry'; consider assigning to it first",
        ]
    );
}
