use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::{env, fs};

use anyhow::{Context, Result, bail};

use crate::config::{AutoOpen, EviConfig, RustudioConfig, StudioConfig};
use crate::rustudio;

/// A place that Studio can open.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Place {
    Local(PathBuf),
    Cloud { place_id: u64, universe_id: u64 },
}

/// The place that `evi dev` opens, or would open when `studio.auto_open` is
/// false.
pub fn configured_place(config: &EviConfig) -> Result<Place> {
    let project = &config.project;
    let local = || {
        let place = project.place_file.as_ref().unwrap_or(&project.build_output);
        Place::Local(place.clone())
    };
    let place_id = match config.studio.auto_open {
        AutoOpen::Word(_) => return Ok(local()),
        AutoOpen::Place(id) => id.get(),
        AutoOpen::Project(_) => match project.place_id {
            _ if project.place_file.is_some() => return Ok(local()),
            Some(id) => id,
            None if project.universe_id.is_some() => {
                bail!("project.universe_id is set without a place, set studio.auto_open to its ID")
            }
            None => return Ok(local()),
        },
    };
    let universe_id = project.universe_id.or(config.rbx.universe).with_context(|| {
        format!(
            "evi doesn't know which game place {place_id} is in, set universe under [rbx] in evi.toml"
        )
    })?;
    Ok(Place::Cloud {
        place_id,
        universe_id,
    })
}

/// Launch Roblox Studio for a place.
///
/// Rustudio stands in for Studio when `studio.bin` points at it, or on Linux
/// when no Studio launcher is configured and a Rustudio install is found.
pub fn open_place(
    place: &Place,
    studio: &StudioConfig,
    rustudio_cfg: &RustudioConfig,
) -> Result<Child> {
    let (program, prefix_args) = resolve_studio_program(studio, rustudio_cfg)?;
    if studio.bin.is_none() && is_rustudio(&program) {
        tracing::info!(
            path = %program.display(),
            "no Roblox Studio on this OS, opening the place in Rustudio"
        );
    }
    let mut target_args = if is_rustudio(&program) {
        rustudio_place_args(place)?
    } else {
        build_place_args(place)
    };

    // Convert Linux place file paths to Windows UNC paths when launching a host .exe from WSL.
    if cfg!(target_os = "linux") && is_wsl() && is_windows_exe(&program) {
        if let Some(pos) = target_args.iter().position(|arg| arg == "--localPlaceFile") {
            if let Some(place_arg) = target_args.get_mut(pos + 1) {
                *place_arg = to_windows_path(Path::new(place_arg))?;
            }
        }
    }

    let mut command = Command::new(&program);
    command
        .args(prefix_args)
        .args(&studio.args)
        .args(target_args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());

    tracing::info!(program = %program.display(), "launching Roblox Studio");
    command
        .spawn()
        .with_context(|| format!("failed to launch Roblox Studio via {}", program.display()))
}

fn build_place_args(place: &Place) -> Vec<String> {
    match place {
        Place::Local(file) => vec![
            "--task".to_string(),
            "EditFile".to_string(),
            "--localPlaceFile".to_string(),
            file.display().to_string(),
        ],
        Place::Cloud {
            place_id,
            universe_id,
        } => vec![
            "--task".to_string(),
            "EditPlace".to_string(),
            "--placeId".to_string(),
            place_id.to_string(),
            "--universeId".to_string(),
            universe_id.to_string(),
        ],
    }
}

/// Whether a Studio launcher is Rustudio, which takes the place file as a
/// plain argument instead of Roblox Studio's `--task` flags.
pub fn is_rustudio(program: &Path) -> bool {
    program
        .file_stem()
        .and_then(|stem| stem.to_str())
        .is_some_and(|stem| stem.eq_ignore_ascii_case("rustudio"))
}

/// Whether `evi dev` would open the place in Rustudio rather than Studio.
pub fn launches_rustudio(studio: &StudioConfig, rustudio_cfg: &RustudioConfig) -> bool {
    resolve_studio_program(studio, rustudio_cfg)
        .map(|(program, _)| is_rustudio(&program))
        .unwrap_or(false)
}

/// The content folders that `rbxasset://` paths are loaded from, for the Studio
/// that `evi dev` opens and for an installed Rustudio.
pub fn content_dirs(studio: &StudioConfig) -> Vec<PathBuf> {
    if let Some(dir) = &studio.content {
        return vec![dir.clone()];
    }
    let mut dirs: Vec<PathBuf> = Vec::new();
    for dir in studio_content_dir(studio)
        .into_iter()
        .chain(rustudio::content_dir())
    {
        // Rustudio can use the content folder of an installed Studio.
        let same = |other: &PathBuf| {
            other == &dir
                || matches!((other.canonicalize(), dir.canonicalize()), (Ok(a), Ok(b)) if a == b)
        };
        if !dirs.iter().any(same) {
            dirs.push(dir);
        }
    }
    dirs
}

fn studio_content_dir(studio: &StudioConfig) -> Option<PathBuf> {
    let beside = |exe: PathBuf| exe.parent().map(|dir| dir.join("content"));
    let existing = |dir: PathBuf| dir.is_dir().then_some(dir);

    if let Some(dir) = studio.bin.clone().and_then(beside).and_then(existing) {
        return Some(dir);
    }
    if cfg!(target_os = "windows") {
        let versions = PathBuf::from(env::var_os("LOCALAPPDATA")?).join("Roblox/Versions");
        return find_newest_windows_studio(&versions)
            .and_then(beside)
            .and_then(existing);
    }
    if cfg!(target_os = "macos") {
        let home = env::var_os("HOME").map(PathBuf::from).unwrap_or_default();
        return [PathBuf::from("/"), home]
            .into_iter()
            .map(|root| root.join("Applications/RobloxStudio.app/Contents/Resources/content"))
            .find_map(existing);
    }
    if is_wsl() {
        return find_wsl_windows_studio()
            .and_then(beside)
            .and_then(existing);
    }
    vinegar_content_dir()
}

/// Vinegar runs the Windows Studio on Linux and keeps each version it installs
/// in a folder of its own.
fn vinegar_content_dir() -> Option<PathBuf> {
    let home = PathBuf::from(env::var_os("HOME")?);
    let data = env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| home.join(".local/share"));
    [home.join(".var/app/org.vinegarhq.Vinegar/data"), data]
        .iter()
        .filter_map(|data| find_newest_windows_studio_with_time(&data.join("vinegar/versions")))
        .max_by_key(|(modified, _)| *modified)
        .and_then(|(_, exe)| exe.parent().map(|dir| dir.join("content")))
        .filter(|dir| dir.is_dir())
}

fn rustudio_place_args(place: &Place) -> Result<Vec<String>> {
    match place {
        Place::Local(file) => Ok(vec![file.display().to_string()]),
        Place::Cloud { place_id, .. } => bail!(
            "Rustudio can't open place {place_id} from Roblox, set studio.auto_open to \"local\""
        ),
    }
}

fn resolve_studio_program(
    studio: &StudioConfig,
    rustudio_cfg: &RustudioConfig,
) -> Result<(PathBuf, Vec<String>)> {
    if let Some(bin) = &studio.bin {
        return Ok((bin.clone(), Vec::new()));
    }

    if cfg!(target_os = "windows") {
        let local_app_data = env::var_os("LOCALAPPDATA")
            .context("LOCALAPPDATA is not set, configure studio.bin in evi.toml")?;
        let versions_dir = Path::new(&local_app_data).join("Roblox").join("Versions");
        let exe = find_newest_windows_studio(&versions_dir)
            .context("could not find RobloxStudioBeta.exe, configure studio.bin in evi.toml")?;
        return Ok((exe, Vec::new()));
    }

    if cfg!(target_os = "macos") {
        return Ok((
            PathBuf::from("open"),
            vec!["-a".to_string(), "RobloxStudio".to_string()],
        ));
    }

    if cfg!(target_os = "linux") && is_wsl() {
        let exe = find_wsl_windows_studio().context(
            "detected WSL, but could not find Windows RobloxStudioBeta.exe, configure studio.bin in evi.toml",
        )?;
        return Ok((exe, Vec::new()));
    }

    if let Ok(found) = rustudio::discover(rustudio_cfg) {
        return Ok((found.path, rustudio_cfg.args.clone()));
    }

    bail!(
        "no default Roblox Studio launcher on this OS, install Rustudio or set studio.bin in evi.toml (for example vinegar)"
    )
}

fn is_wsl() -> bool {
    if env::var_os("WSL_DISTRO_NAME").is_some() || env::var_os("WSL_INTEROP").is_some() {
        return true;
    }

    for proc_file in ["/proc/sys/kernel/osrelease", "/proc/version"] {
        if let Ok(content) = fs::read_to_string(proc_file) {
            let lower = content.to_ascii_lowercase();
            if lower.contains("microsoft") || lower.contains("wsl") {
                return true;
            }
        }
    }

    false
}

fn is_windows_exe(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("exe"))
}

fn find_wsl_windows_studio() -> Option<PathBuf> {
    let mut dirs = wsl_studio_candidate_dirs();

    // Fall back to asking Windows for %LOCALAPPDATA% when it is not under /mnt/c/Users.
    if let Some(local_app_data) = query_windows_local_app_data() {
        dirs.push(local_app_data.join("Roblox").join("Versions"));
        dirs.push(local_app_data.join("Bloxstrap").join("Versions"));
        dirs.push(local_app_data.join("Fishstrap").join("Versions"));
    }

    let mut best: Option<(std::time::SystemTime, PathBuf)> = None;
    for dir in dirs {
        if let Some((modified, exe)) = find_newest_windows_studio_with_time(&dir) {
            if best
                .as_ref()
                .map(|(best_time, _)| modified > *best_time)
                .unwrap_or(true)
            {
                best = Some((modified, exe));
            }
        }
    }

    best.map(|(_, path)| path)
}

fn wsl_studio_candidate_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    let users_root = Path::new("/mnt/c/Users");

    if let Ok(entries) = fs::read_dir(users_root) {
        for entry in entries.flatten() {
            let name = entry.file_name();
            let Some(name_str) = name.to_str() else {
                continue;
            };
            if matches!(
                name_str,
                "Public" | "Default" | "Default User" | "All Users"
            ) {
                continue;
            }
            let local = entry.path().join("AppData").join("Local");
            dirs.push(local.join("Roblox").join("Versions"));
            dirs.push(local.join("Bloxstrap").join("Versions"));
            dirs.push(local.join("Fishstrap").join("Versions"));
        }
    }

    dirs.push(PathBuf::from("/mnt/c/Program Files (x86)/Roblox/Versions"));
    dirs.push(PathBuf::from("/mnt/c/Program Files/Roblox/Versions"));
    dirs
}

fn query_windows_local_app_data() -> Option<PathBuf> {
    let cmd = ["/mnt/c/Windows/System32/cmd.exe", "cmd.exe"]
        .into_iter()
        .find(|candidate| Path::new(candidate).exists() || *candidate == "cmd.exe")?;

    let output = Command::new(cmd)
        .args(["/C", "echo", "%LOCALAPPDATA%"])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }

    let win_path = String::from_utf8_lossy(&output.stdout).trim().to_string();
    if win_path.is_empty() || win_path == "%LOCALAPPDATA%" {
        return None;
    }

    let wslpath_out = Command::new("wslpath")
        .args(["-u", &win_path])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    if !wslpath_out.status.success() {
        return None;
    }

    let unix_path = String::from_utf8_lossy(&wslpath_out.stdout)
        .trim()
        .to_string();
    (!unix_path.is_empty()).then(|| PathBuf::from(unix_path))
}

fn to_windows_path(path: &Path) -> Result<String> {
    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else {
        env::current_dir()
            .context("failed to read current directory for wslpath conversion")?
            .join(path)
    };

    let output = Command::new("wslpath")
        .args(["-w", &absolute.display().to_string()])
        .stdin(Stdio::null())
        .output()
        .context("failed to run wslpath to convert place path for Windows Studio")?;
    if !output.status.success() {
        bail!(
            "wslpath failed for {}: {}",
            absolute.display(),
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }

    let converted = String::from_utf8_lossy(&output.stdout).trim().to_string();
    if converted.is_empty() {
        bail!("wslpath returned an empty path for {}", absolute.display());
    }
    Ok(converted)
}

fn find_newest_windows_studio(versions_dir: &Path) -> Option<PathBuf> {
    find_newest_windows_studio_with_time(versions_dir).map(|(_, path)| path)
}

fn find_newest_windows_studio_with_time(
    versions_dir: &Path,
) -> Option<(std::time::SystemTime, PathBuf)> {
    let entries = fs::read_dir(versions_dir).ok()?;
    let mut best: Option<(std::time::SystemTime, PathBuf)> = None;

    for entry in entries.flatten() {
        let candidate = entry.path().join("RobloxStudioBeta.exe");
        if !candidate.is_file() {
            continue;
        }
        let modified = entry
            .metadata()
            .and_then(|meta| meta.modified())
            .unwrap_or(std::time::UNIX_EPOCH);

        if best
            .as_ref()
            .map(|(best_time, _)| modified > *best_time)
            .unwrap_or(true)
        {
            best = Some((modified, candidate));
        }
    }

    best
}

#[cfg(test)]
mod tests {
    use super::*;

    fn place(config: &str) -> Result<Place> {
        configured_place(&toml::from_str(config).expect("evi.toml"))
    }

    fn local(file: &str) -> Place {
        Place::Local(PathBuf::from(file))
    }

    fn cloud(place_id: u64, universe_id: u64) -> Place {
        Place::Cloud {
            place_id,
            universe_id,
        }
    }

    #[test]
    fn auto_open_picks_the_place() {
        let everything = "[project]\nplace_file = \"my.rbxl\"\nplace_id = 1\nuniverse_id = 2\n\
                          [rbx]\nuniverse = 3\n[studio]\nauto_open =";
        let with = |auto_open: &str| place(&format!("{everything} {auto_open}"));
        assert_eq!(with("7").unwrap(), cloud(7, 2));
        assert_eq!(with("\"local\"").unwrap(), local("my.rbxl"));
        assert_eq!(with("true").unwrap(), local("my.rbxl"));

        let ids = "[project]\nplace_id = 1\nuniverse_id = 2\n[studio]\nauto_open =";
        let with = |auto_open: &str| place(&format!("{ids} {auto_open}"));
        assert_eq!(with("\"local\"").unwrap(), local("build/game.rbxl"));
        assert_eq!(with("true").unwrap(), cloud(1, 2));
        // `--open` opens the same place without auto_open.
        assert_eq!(with("false").unwrap(), cloud(1, 2));
    }

    #[test]
    fn the_game_of_a_place_comes_from_rbx() {
        let rbx = "[rbx]\nuniverse = 3\ncreator = { type = \"group\", id = 4 }\n";
        assert_eq!(
            place(&format!("{rbx}[studio]\nauto_open = 7")).unwrap(),
            cloud(7, 3)
        );
        assert_eq!(
            place(&format!("{rbx}[project]\nplace_id = 7")).unwrap(),
            cloud(7, 3)
        );
        // A game alone doesn't change what evi opens.
        assert_eq!(
            place(&format!("{rbx}[studio]\nauto_open = true")).unwrap(),
            local("build/game.rbxl")
        );
    }

    #[test]
    fn a_place_on_roblox_needs_its_game() {
        for config in ["[studio]\nauto_open = 7", "[project]\nplace_id = 7"] {
            let error = place(config).expect_err(config).to_string();
            assert!(
                error.contains("place 7") && error.contains("[rbx]"),
                "{error}"
            );
        }
        assert!(place("[project]\nuniverse_id = 2").is_err());
    }

    #[test]
    fn builds_local_place_args() {
        assert_eq!(
            build_place_args(&local("build/game.rbxl")),
            ["--task", "EditFile", "--localPlaceFile", "build/game.rbxl"]
        );
    }

    #[test]
    fn builds_cloud_place_args() {
        assert_eq!(
            build_place_args(&cloud(12345, 67890)),
            [
                "--task",
                "EditPlace",
                "--placeId",
                "12345",
                "--universeId",
                "67890"
            ]
        );
    }

    #[test]
    fn recognises_rustudio_launchers() {
        assert!(is_rustudio(Path::new("rustudio")));
        assert!(is_rustudio(Path::new("/home/me/.local/bin/rustudio")));
        assert!(is_rustudio(Path::new("C:/Programs/rustudio/RuStudio.exe")));
        assert!(!is_rustudio(Path::new("vinegar")));
        assert!(!is_rustudio(Path::new("RobloxStudioBeta.exe")));
    }

    #[test]
    fn a_configured_content_folder_wins() {
        let studio = StudioConfig {
            content: Some(PathBuf::from("my/content")),
            ..StudioConfig::default()
        };
        assert_eq!(content_dirs(&studio), [PathBuf::from("my/content")]);
    }

    #[test]
    fn rustudio_only_opens_local_places() {
        assert_eq!(
            rustudio_place_args(&local("build/test.rbxl")).expect("rustudio args"),
            ["build/test.rbxl"]
        );
        assert!(rustudio_place_args(&cloud(1, 2)).is_err());
    }
}
