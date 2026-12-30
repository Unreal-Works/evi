use std::collections::HashSet;
use std::fmt::Write as _;
use std::path::PathBuf;

use clap::builder::StyledStr;
use clap::builder::styling::{AnsiColor, Effects, Style, Styles};
use clap::{CommandFactory, FromArgMatches, Parser, Subcommand, ValueEnum};

use crate::config::CoverageReporter;

const STYLES: Styles = Styles::styled()
    .header(AnsiColor::BrightBlue.on_default().effects(Effects::BOLD))
    .usage(AnsiColor::BrightBlue.on_default().effects(Effects::BOLD))
    .literal(AnsiColor::Cyan.on_default().effects(Effects::BOLD))
    .placeholder(AnsiColor::Cyan.on_default())
    .valid(AnsiColor::Green.on_default().effects(Effects::BOLD))
    .invalid(AnsiColor::Yellow.on_default().effects(Effects::BOLD))
    .error(AnsiColor::Red.on_default().effects(Effects::BOLD));

struct CommandSection {
    title: &'static str,
    color: AnsiColor,
    commands: &'static [&'static str],
}

// Group top-level subcommands by workflow with a distinct color per section.
const COMMAND_SECTIONS: &[CommandSection] = &[
    CommandSection {
        title: "project",
        color: AnsiColor::Cyan,
        commands: &["init", "dev", "build", "run"],
    },
    CommandSection {
        title: "quality",
        color: AnsiColor::Green,
        commands: &["test", "fmt", "lint", "analyze", "check"],
    },
    CommandSection {
        title: "packaging",
        color: AnsiColor::Yellow,
        commands: &["add", "remove", "sync", "lock"],
    },
    CommandSection {
        title: "roblox",
        color: AnsiColor::Blue,
        commands: &["rbx"],
    },
    CommandSection {
        title: "tooling",
        color: AnsiColor::Magenta,
        commands: &["plugin", "lsp", "tool", "rustudio", "help"],
    },
];

const HEADER_RULE_WIDTH: usize = 52;
const SECTION_GLYPH: &str = "▸";

pub fn parse() -> Cli {
    let mut cmd = build_command();
    let matches = cmd.get_matches_mut();
    Cli::from_arg_matches(&matches).unwrap_or_else(|err| err.format(&mut cmd).exit())
}

fn build_command() -> clap::Command {
    let cmd = Cli::command();
    let template = build_help_template(&cmd);
    cmd.help_template(template)
}

fn build_help_template(cmd: &clap::Command) -> StyledStr {
    let mut built = cmd.clone();
    built.build();

    let subcommands: Vec<(&str, String)> = built
        .get_subcommands()
        .filter(|sub| !sub.is_hide_set())
        .map(|sub| {
            let about = sub.get_about().map(|s| s.to_string()).unwrap_or_default();
            (sub.get_name(), about)
        })
        .collect();

    let width = subcommands
        .iter()
        .map(|(name, _)| name.len())
        .max()
        .unwrap_or(0);

    let dim = Style::new().dimmed();
    let brand = AnsiColor::Cyan.on_default().effects(Effects::BOLD);

    let mut out = String::new();
    let _ = writeln!(
        out,
        "{}{}{} {}{}{}",
        brand.render(),
        built.get_name(),
        brand.render_reset(),
        dim.render(),
        built.get_version().unwrap_or_default(),
        dim.render_reset(),
    );
    let _ = writeln!(out, "{{about-with-newline}}");
    let _ = writeln!(out, "{{usage-heading}} {{usage}}");

    let mut seen = HashSet::new();
    for section in COMMAND_SECTIONS {
        let mut entries = Vec::new();
        for name in section.commands {
            if let Some((_, about)) = subcommands.iter().find(|(sub, _)| sub == name) {
                seen.insert(*name);
                entries.push((*name, about.as_str()));
            }
        }
        if entries.is_empty() {
            continue;
        }
        let label = section.color.on_default().effects(Effects::DIMMED);
        let command = section.color.on_default().effects(Effects::BOLD);
        write_section_header(&mut out, section.title, &label, &dim);
        for (name, about) in entries {
            write_command_line(&mut out, name, about, width, &command);
        }
    }

    // Show any newly added subcommand under Other instead of hiding it silently.
    let ungrouped: Vec<(&str, &str)> = subcommands
        .iter()
        .filter(|(name, _)| !seen.contains(*name))
        .map(|(name, about)| (*name, about.as_str()))
        .collect();
    let header_label = Style::new()
        .fg_color(STYLES.get_header().get_fg_color())
        .effects(Effects::DIMMED);
    if !ungrouped.is_empty() {
        let literal = STYLES.get_literal();
        write_section_header(&mut out, "Other", &header_label, &dim);
        for (name, about) in ungrouped {
            write_command_line(&mut out, name, about, width, literal);
        }
    }

    write_section_header(&mut out, "options", &header_label, &dim);
    let _ = writeln!(out, "{{options}}");

    StyledStr::from(out)
}

fn write_section_header(out: &mut String, title: &str, accent: &Style, dim: &Style) {
    let label_chars = SECTION_GLYPH.chars().count() + 1 + title.chars().count();
    let rule_len = HEADER_RULE_WIDTH.saturating_sub(label_chars + 1).max(4);
    let rule = "─".repeat(rule_len);
    let _ = writeln!(
        out,
        "\n{}{SECTION_GLYPH} {title}{} {}{rule}{}",
        accent.render(),
        accent.render_reset(),
        dim.render(),
        dim.render_reset(),
    );
}

fn write_command_line(out: &mut String, name: &str, about: &str, width: usize, style: &Style) {
    if about.is_empty() {
        let _ = writeln!(out, "  {}{name}{}", style.render(), style.render_reset());
    } else {
        let _ = writeln!(
            out,
            "  {}{name:<width$}{}  {about}",
            style.render(),
            style.render_reset(),
            width = width,
        );
    }
}

#[derive(Debug, Parser)]
#[command(
    name = "evi",
    version,
    about = "All in one Roblox toolchain",
    styles = STYLES
)]
pub struct Cli {
    /// Path to an evi.toml config file. Defaults to ./evi.toml when present.
    #[arg(long, short, global = true)]
    pub config: Option<PathBuf>,

    /// Enable debug logging.
    #[arg(long, short, global = true)]
    pub verbose: bool,

    #[command(subcommand)]
    pub command: Command,
}

#[derive(Debug, Subcommand)]
pub enum Command {
    /// Create an evi.toml file and starter layout in the current directory.
    Init {
        /// Overwrite an existing evi.toml if one is already present.
        #[arg(long)]
        force: bool,

        /// Only write evi.toml without creating starter project files.
        #[arg(long)]
        minimal: bool,
    },

    /// Start the development server
    Dev {
        /// Port that Roblox Studio connects to.
        #[arg(long)]
        port: Option<u16>,

        /// Disable live DataModel syncback for this session.
        #[arg(long)]
        no_syncback: bool,

        /// Force auto-opening Roblox Studio even if studio.auto_open is false.
        #[arg(long, conflicts_with = "no_open")]
        open: bool,

        /// Skip auto-opening Roblox Studio even if studio.auto_open is set, and
        /// Rustudio web too.
        #[arg(long, conflicts_with = "open")]
        no_open: bool,
    },

    /// Build a Roblox place or model file.
    Build {
        /// Path to the project file.
        #[arg(long, short)]
        project: Option<PathBuf>,

        /// Output path for the built rbxl or rbxm file.
        #[arg(long, short)]
        output: Option<PathBuf>,

        /// Keep development files and allow assets that only work on this
        /// computer, for a place that isn't going to be published.
        #[arg(long)]
        local: bool,

        /// Extra arguments forwarded directly to the underlying build tool.
        #[arg(last = true)]
        args: Vec<String>,
    },

    /// Run a Luau script headlessly.
    Run {
        /// Luau script to run. The run ends when it returns or errors.
        script: PathBuf,

        /// Run the script on the client instead of the server.
        #[arg(long)]
        client: bool,

        /// Place file to run in. Defaults to building the project first.
        #[arg(long)]
        place: Option<PathBuf>,

        /// Path to the project file to build when --place is not given.
        #[arg(long, short)]
        project: Option<PathBuf>,

        /// Seconds of Play before the run is stopped as timed out.
        #[arg(long, default_value_t = 60.0)]
        timeout: f32,

        /// Render frames offscreen (needs a GPU or software Vulkan).
        #[arg(long)]
        render: bool,
    },

    /// Run Luau tests headlessly.
    Test {
        /// Test files or directories to run, or patterns to match their paths.
        filters: Vec<String>,

        /// Only run tests whose full name matches this pattern.
        #[arg(long, short = 't', value_name = "PATTERN")]
        test_name_pattern: Option<String>,

        /// Collect coverage even if test.coverage.enabled is false.
        #[arg(long, conflicts_with = "no_coverage")]
        coverage: bool,

        /// Skip coverage even if test.coverage.enabled is true.
        #[arg(long)]
        no_coverage: bool,

        /// Directory for coverage files.
        #[arg(long, value_name = "DIR")]
        coverage_directory: Option<PathBuf>,

        /// Coverage reports to write, separated by commas.
        #[arg(long, value_enum, value_delimiter = ',', value_name = "REPORTERS")]
        coverage_reporters: Vec<CoverageReporter>,

        /// Rewrite snapshots that no longer match and remove obsolete ones.
        #[arg(long, short)]
        update_snapshot: bool,

        /// Fail on missing snapshots instead of writing them. Defaults to true
        /// when the CI environment variable is set.
        #[arg(long)]
        ci: bool,

        /// Succeed when no tests are found.
        #[arg(long)]
        pass_with_no_tests: bool,

        /// Jest to use instead of the bundled one: a model file, project file
        /// or directory, a path such as game.ReplicatedStorage.DevPackages.Jest,
        /// or "bundled".
        #[arg(long)]
        jest: Option<String>,

        /// Let the game's own scripts run alongside the tests.
        #[arg(long)]
        run_scripts: bool,

        /// Have a player in the game. Defaults to true with --run-scripts.
        #[arg(long, conflicts_with = "no_player")]
        player: bool,

        /// Start only a server, without a player.
        #[arg(long)]
        no_player: bool,

        /// Path to the project file.
        #[arg(long, short)]
        project: Option<PathBuf>,

        /// Seconds of Play before the run is stopped.
        #[arg(long)]
        timeout: Option<f32>,

        /// Seconds that a test can go without a yield before it is stopped.
        #[arg(long)]
        script_timeout: Option<f32>,

        /// Number of Rustudio workers to run in parallel. Defaults to automatic.
        #[arg(long, short = 'j')]
        workers: Option<usize>,

        /// Run the game on a simulated clock with this many steps a second, as fast
        /// as the computer allows.
        #[arg(long, value_name = "FPS")]
        simulated_fps: Option<u32>,
    },

    /// Format Luau files.
    Fmt {
        /// Check formatting without modifying files.
        #[arg(long)]
        check: bool,

        /// Extra arguments forwarded directly to the underlying formatter.
        #[arg(last = true)]
        args: Vec<String>,
    },

    /// Lint Luau files.
    Lint {
        /// Extra arguments forwarded directly to the underlying linter.
        #[arg(last = true)]
        args: Vec<String>,
    },

    /// Run static type analysis.
    Analyze {
        /// Use this sourcemap instead of a fresh, temporary one.
        #[arg(long, value_name = "FILE")]
        sourcemap: Option<PathBuf>,

        /// Extra arguments forwarded directly to the underlying analyzer.
        #[arg(last = true)]
        args: Vec<String>,
    },

    /// fmt -> lint -> analyze
    Check {
        /// Apply formatting fixes instead of only checking.
        #[arg(long)]
        fix: bool,
    },

    /// Add packages to the project.
    Add {
        /// Packages as scope/name, scope/name@version or the URL of a Git repository.
        #[arg(required = true)]
        packages: Vec<String>,

        /// Add packages to dev-dependencies.
        #[arg(long, conflicts_with = "server")]
        dev: bool,

        /// Add packages to server-dependencies.
        #[arg(long, conflicts_with = "dev")]
        server: bool,

        /// Custom alias key in wally.toml (only valid when adding one package).
        #[arg(long)]
        name: Option<String>,

        /// Tag, branch or commit of a Git repository to use.
        #[arg(long)]
        rev: Option<String>,

        /// Folder of the package in a Git repository.
        #[arg(long)]
        path: Option<String>,

        /// Update wally.toml without syncing installed packages.
        #[arg(long)]
        no_sync: bool,
    },

    /// Remove packages from the project.
    Remove {
        /// Dependency aliases, scope/name identifiers or URLs of Git repositories to remove.
        #[arg(required = true)]
        packages: Vec<String>,

        /// Remove packages from dev-dependencies.
        #[arg(long, conflicts_with = "server")]
        dev: bool,

        /// Remove packages from server-dependencies.
        #[arg(long, conflicts_with = "dev")]
        server: bool,

        /// Update wally.toml without syncing installed packages.
        #[arg(long)]
        no_sync: bool,
    },

    /// Sync installed packages with the lockfile.
    Sync {
        /// Fail if the lockfile is missing or out of date with wally.toml.
        #[arg(long)]
        locked: bool,
    },

    /// Update the project's lockfile.
    Lock {
        /// Allow package upgrades for all dependencies.
        #[arg(long, short = 'U')]
        upgrade: bool,

        /// Allow upgrades for specific packages (scope/name, scope/name@req or a Git URL).
        #[arg(long, short = 'P', value_name = "PACKAGE")]
        upgrade_package: Vec<String>,

        /// Check if the lockfile is up to date without modifying it.
        #[arg(long)]
        check: bool,
    },

    /// Alias for `add` when packages are given, or `sync` when none are given.
    #[command(alias = "i", hide = true)]
    Install {
        /// Packages as scope/name, scope/name@version or the URL of a Git repository.
        packages: Vec<String>,

        /// Add packages to dev-dependencies.
        #[arg(long, conflicts_with_all = ["server", "locked"])]
        dev: bool,

        /// Add packages to server-dependencies.
        #[arg(long, conflicts_with_all = ["dev", "locked"])]
        server: bool,

        /// Custom alias key in wally.toml (only valid when adding one package).
        #[arg(long, conflicts_with = "locked")]
        name: Option<String>,

        /// Tag, branch or commit of a Git repository to use.
        #[arg(long, conflicts_with = "locked")]
        rev: Option<String>,

        /// Folder of the package in a Git repository.
        #[arg(long, conflicts_with = "locked")]
        path: Option<String>,

        /// Update wally.toml without syncing installed packages.
        #[arg(long, conflicts_with = "locked")]
        no_sync: bool,

        /// Fail if the lockfile is missing or out of date with wally.toml.
        #[arg(long)]
        locked: bool,
    },

    /// Compare the project with Roblox and bring Roblox up to date.
    Rbx {
        #[command(subcommand)]
        action: RbxAction,
    },

    /// Manage the Roblox Studio companion plugin for this tool.
    Plugin {
        /// Arguments forwarded directly to rojo plugin such as install.
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        args: Vec<String>,
    },

    /// Start the built-in Luau LSP server.
    Lsp {
        /// Arguments forwarded directly to luau-lsp lsp.
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        args: Vec<String>,
    },

    /// Forward raw arguments to Rustudio.
    Rustudio {
        /// Arguments passed straight through to Rustudio.
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        args: Vec<String>,
    },

    /// Print the JSON Schema of evi.toml.
    #[command(hide = true)]
    Schema,

    /// Forward raw arguments directly to one of the managed tools.
    Tool {
        /// Tool binary to invoke.
        #[arg(value_enum)]
        name: ToolName,

        /// Arguments passed straight through to the selected tool.
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        args: Vec<String>,
    },
}

#[derive(Debug, Subcommand)]
pub enum RbxAction {
    /// Show what a sync would change on Roblox. Fails when there is something.
    Check {
        /// The copy of the game from [rbx.environments] in evi.toml.
        #[arg(long)]
        env: Option<String>,
    },

    /// Show what is different, ask, and then change it on Roblox.
    Sync {
        /// The copy of the game from [rbx.environments] in evi.toml.
        #[arg(long)]
        env: Option<String>,

        /// Don't ask before changing anything.
        #[arg(long, short)]
        yes: bool,

        /// Pay 100 Robux for each badge past the 5 that are free every day.
        #[arg(long)]
        allow_paid_badges: bool,
    },

    /// Add what the game already has on Roblox to evi.toml.
    Import {
        /// The game, from its address in the Creator Hub. Only needed when
        /// evi.toml has no universe yet.
        #[arg(long)]
        universe: Option<u64>,
    },

    /// Build the game and publish it, with only uploaded assets in it.
    Publish {
        /// Places from [rbx.places] in evi.toml, or "start" for the main one.
        /// All of them by default.
        places: Vec<String>,

        /// The copy of the game from [rbx.environments] in evi.toml.
        #[arg(long)]
        env: Option<String>,

        /// Don't ask before publishing.
        #[arg(long, short)]
        yes: bool,
    },
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum ToolName {
    Rojo,
    Selene,
    Wally,
    LuauLsp,
    Stylua,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_visible_subcommand_is_assigned_to_a_section() {
        let mut cmd = Cli::command();
        cmd.build();

        let grouped: HashSet<&str> = COMMAND_SECTIONS
            .iter()
            .flat_map(|section| section.commands.iter().copied())
            .collect();

        let missing: Vec<&str> = cmd
            .get_subcommands()
            .filter(|sub| !sub.is_hide_set())
            .map(|sub| sub.get_name())
            .filter(|name| !grouped.contains(name))
            .collect();

        assert!(
            missing.is_empty(),
            "subcommands missing from COMMAND_SECTIONS: {missing:?}"
        );
    }

    #[test]
    fn docs_list_every_command_and_flag() {
        let page = include_str!("../docs/src/commands.md");
        for sub in Cli::command().get_subcommands() {
            if sub.is_hide_set() {
                continue;
            }
            let name = sub.get_name();
            let (_, rest) = page
                .split_once(&format!("\n## evi {name}\n"))
                .unwrap_or_else(|| panic!("docs/src/commands.md needs `evi {name}`"));
            let section = rest.split("\n## ").next().unwrap_or(rest);
            for flag in sub.get_arguments().filter_map(|arg| arg.get_long()) {
                assert!(
                    section.contains(&format!("`--{flag}")),
                    "docs/src/commands.md needs --{flag} of `evi {name}`"
                );
            }
            for action in sub.get_subcommands() {
                let name = format!("{name} {}", action.get_name());
                let (_, rest) = section
                    .split_once(&format!("\n### evi {name}\n"))
                    .unwrap_or_else(|| panic!("docs/src/commands.md needs `evi {name}`"));
                let section = rest.split("\n### ").next().unwrap_or(rest);
                for flag in action.get_arguments().filter_map(|arg| arg.get_long()) {
                    assert!(
                        section.contains(&format!("`--{flag}")),
                        "docs/src/commands.md needs --{flag} of `evi {name}`"
                    );
                }
            }
        }
    }

    #[test]
    fn root_help_contains_all_section_headings() {
        let mut cmd = build_command();
        let help = cmd.render_help().to_string();

        for section in COMMAND_SECTIONS {
            assert!(
                help.contains(&format!("{SECTION_GLYPH} {}", section.title)),
                "missing heading '{} {}' in help:\n{help}",
                SECTION_GLYPH,
                section.title
            );
        }
        assert!(
            help.contains(&format!("{SECTION_GLYPH} options")),
            "missing options heading:\n{help}"
        );
        assert!(
            !help.contains("Commands:"),
            "unexpected default Commands heading:\n{help}"
        );
    }

    #[test]
    fn run_and_rustudio_commands_parse() {
        let run = Cli::try_parse_from(["evi", "run", "tests/run.luau", "--client"]).unwrap();
        assert!(matches!(
            run.command,
            Command::Run {
                script,
                client: true,
                place: None,
                render: false,
                timeout,
                ..
            } if script == std::path::Path::new("tests/run.luau") && timeout == 60.0
        ));

        let raw = Cli::try_parse_from(["evi", "rustudio", "--stats", "game.rbxl"]).unwrap();
        assert!(matches!(
            raw.command,
            Command::Rustudio { args } if args == ["--stats", "game.rbxl"]
        ));
    }

    #[test]
    fn test_command_parses() {
        let test = Cli::try_parse_from([
            "evi",
            "test",
            "src/shared",
            "-t",
            "greets",
            "--coverage",
            "--coverage-reporters",
            "text,json-summary",
            "-u",
        ])
        .unwrap();
        let Command::Test {
            filters,
            test_name_pattern,
            coverage: true,
            coverage_reporters,
            update_snapshot: true,
            ci: false,
            jest: None,
            timeout: None,
            script_timeout: None,
            ..
        } = test.command
        else {
            panic!("unexpected {:?}", test.command);
        };
        assert_eq!(filters, ["src/shared"]);
        assert_eq!(test_name_pattern.as_deref(), Some("greets"));
        assert_eq!(
            coverage_reporters,
            [CoverageReporter::Text, CoverageReporter::JsonSummary]
        );
        assert!(Cli::try_parse_from(["evi", "test", "--coverage", "--no-coverage"]).is_err());
    }

    #[test]
    fn packaging_commands_follow_uv_conventions() {
        assert!(Cli::try_parse_from(["evi", "update"]).is_err());

        let install_sync = Cli::try_parse_from(["evi", "install"]).unwrap();
        assert!(matches!(
            install_sync.command,
            Command::Install {
                packages,
                locked: false,
                ..
            } if packages.is_empty()
        ));

        let short_sync = Cli::try_parse_from(["evi", "i", "--locked"]).unwrap();
        assert!(matches!(
            short_sync.command,
            Command::Install {
                packages,
                locked: true,
                ..
            } if packages.is_empty()
        ));

        let short_add =
            Cli::try_parse_from(["evi", "i", "--dev", "evaera/promise@=4.0.0"]).unwrap();
        assert!(matches!(
            short_add.command,
            Command::Install {
                packages,
                dev: true,
                ..
            } if packages == vec!["evaera/promise@=4.0.0"]
        ));

        let add = Cli::try_parse_from(["evi", "add", "--dev", "evaera/promise@=4.0.0"]).unwrap();
        assert!(matches!(
            add.command,
            Command::Add {
                dev: true,
                server: false,
                no_sync: false,
                ..
            }
        ));

        let remove = Cli::try_parse_from(["evi", "remove", "Promise", "--no-sync"]).unwrap();
        assert!(matches!(
            remove.command,
            Command::Remove {
                dev: false,
                server: false,
                no_sync: true,
                ..
            }
        ));

        let sync = Cli::try_parse_from(["evi", "sync", "--locked"]).unwrap();
        assert!(matches!(sync.command, Command::Sync { locked: true }));

        let lock = Cli::try_parse_from([
            "evi",
            "lock",
            "--upgrade-package",
            "evaera/promise",
            "--check",
        ])
        .unwrap();
        assert!(matches!(
            lock.command,
            Command::Lock {
                upgrade: false,
                check: true,
                ..
            }
        ));
    }
}
