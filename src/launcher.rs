//! `~/.evi/evi`, which starts the evi that was used last.
//!
//! Editors need a path to their language server that is the same on every machine.
//! Where evi itself is depends on how it was installed, and on its version.

use std::env;
use std::fs;
use std::path::Path;

use anyhow::{Context, Result};

/// Set for an evi that wasn't started by the user, so that it leaves the launcher alone.
pub const SKIP_ENV: &str = "EVI_SKIP_LAUNCHER";

/// Point the launcher at the running evi.
pub fn refresh() -> Result<()> {
    // Editors start `evi lsp` through the launcher. If it wrote the launcher too, an
    // old server that restarts would undo the switch to another version.
    if env::var_os(SKIP_ENV).is_some() || env::args_os().skip(1).any(|arg| arg == "lsp") {
        return Ok(());
    }
    let dir = env::home_dir()
        .filter(|home| home.is_absolute())
        .context("no home folder")?
        .join(".evi");
    let exe = env::current_exe().context("failed to resolve current evi executable")?;
    // The program is gone when it was replaced while running.
    if exe.starts_with(&dir) || !exe.is_file() {
        return Ok(());
    }
    #[cfg(unix)]
    return write_script(&dir, &exe);
    #[cfg(windows)]
    return link_program(&dir, &exe);
}

#[cfg(unix)]
fn write_script(dir: &Path, exe: &Path) -> Result<()> {
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::PermissionsExt;

    let mut quoted = vec![b'\''];
    for &byte in exe.as_os_str().as_bytes() {
        match byte {
            b'\'' => quoted.extend_from_slice(br"'\''"),
            _ => quoted.push(byte),
        }
    }
    quoted.push(b'\'');

    // The version it points at may be uninstalled before evi runs again.
    let script = [
        b"#!/bin/sh\n# Written by evi. Starts the evi that was used last.\nevi=".as_slice(),
        &quoted,
        br#"
if [ ! -x "$evi" ]; then
    evi=$(command -v evi)
    if [ -z "$evi" ] || [ "$evi" -ef "$0" ]; then
        echo "evi was moved or removed. Run evi once to fix this." >&2
        exit 127
    fi
fi
exec "$evi" "$@"
"#,
    ]
    .concat();

    let path = dir.join("evi");
    if fs::read(&path).is_ok_and(|current| current == script) {
        return Ok(());
    }
    fs::create_dir_all(dir).with_context(|| format!("failed to create {}", dir.display()))?;
    let new = dir.join(format!("evi-{}.new", std::process::id()));
    fs::write(&new, script)
        .and_then(|()| fs::set_permissions(&new, fs::Permissions::from_mode(0o755)))
        .and_then(|()| fs::rename(&new, &path))
        .with_context(|| {
            let _ = fs::remove_file(&new);
            format!("failed to write {}", path.display())
        })
}

/// Windows can't start a script without a shell, so this puts the program itself there.
///
/// The Luau LSP extension wants a file with the exact name from its settings, `evi`.
/// Windows then starts the `evi.exe` next to it. The `evi` file notes which program that
/// is.
#[cfg(any(windows, test))]
fn link_program(dir: &Path, exe: &Path) -> Result<()> {
    let metadata = fs::metadata(exe)?;
    let note = format!(
        "Written by evi. evi.exe is the evi that was used last:\n{}\n{} bytes, {:?}\n",
        exe.display(),
        metadata.len(),
        metadata.modified()?
    );
    let note_path = dir.join("evi");
    let program = dir.join("evi.exe");
    if program.is_file() && fs::read_to_string(&note_path).is_ok_and(|current| current == note) {
        return Ok(());
    }

    fs::create_dir_all(dir).with_context(|| format!("failed to create {}", dir.display()))?;
    // Programs that an editor was still running the last time.
    for entry in fs::read_dir(dir)?.flatten() {
        if entry.path().extension().is_some_and(|ext| ext == "old") {
            let _ = fs::remove_file(entry.path());
        }
    }

    let new = dir.join(format!("evi-{}.new", std::process::id()));
    // A hard link takes no space, but can't go to another drive.
    fs::hard_link(exe, &new)
        .or_else(|_| fs::copy(exe, &new).map(drop))
        .and_then(|()| {
            // A running program can be renamed, but not replaced or removed.
            if program.exists() {
                let old = new.with_extension("old");
                fs::rename(&program, &old)?;
                let _ = fs::remove_file(&old);
            }
            fs::rename(&new, &program)
        })
        .and_then(|()| fs::write(&note_path, note))
        .with_context(|| {
            let _ = fs::remove_file(&new);
            format!("failed to write {}", program.display())
        })
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;

    fn temp_dir(name: &str) -> PathBuf {
        let dir = env::temp_dir().join(format!("evi-launcher-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[cfg(unix)]
    #[test]
    fn script_starts_the_last_evi() {
        use std::os::unix::fs::PermissionsExt;
        use std::process::Command;

        let root = temp_dir("script");
        let program = |folder: &str| {
            let path = root.join(folder).join("evi");
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(&path, format!("#!/bin/sh\necho \"{folder}:$1:$2\"\n")).unwrap();
            fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
            path
        };
        let home = root.join("home/.evi");
        let run = |path: &Path| {
            let output = Command::new("/bin/sh")
                .arg(home.join("evi"))
                .args(["lsp", "a b"])
                .env("PATH", path)
                .output()
                .unwrap();
            (
                output.status.code(),
                String::from_utf8(output.stdout).unwrap(),
            )
        };
        let nowhere = root.join("nowhere");

        write_script(&home, &program("one")).unwrap();
        assert_eq!(run(&nowhere), (Some(0), "one:lsp:a b\n".into()));

        let quoted = program("it's $two");
        write_script(&home, &quoted).unwrap();
        assert!(run(&nowhere).1.starts_with("it's "));

        // An uninstalled version falls back to PATH, but never to the launcher itself.
        fs::remove_file(&quoted).unwrap();
        assert_eq!(run(&root.join("one")), (Some(0), "one:lsp:a b\n".into()));
        assert_eq!(run(&nowhere).0, Some(127));
        assert_eq!(run(&home).0, Some(127));

        assert_eq!(fs::read_dir(&home).unwrap().count(), 1);
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn linked_program_follows_the_last_evi() {
        let root = temp_dir("link");
        let home = root.join(".evi");
        for version in ["one", "two two"] {
            let exe = root.join(format!("{version}.exe"));
            fs::write(&exe, version).unwrap();
            for _ in 0..2 {
                link_program(&home, &exe).unwrap();
                assert_eq!(fs::read_to_string(home.join("evi.exe")).unwrap(), version);
            }
        }
        assert!(home.join("evi").is_file());
        assert_eq!(fs::read_dir(&home).unwrap().count(), 2);
        fs::remove_dir_all(&root).unwrap();
    }
}
