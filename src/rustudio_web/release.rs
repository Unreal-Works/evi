//! Gets the release of Rustudio web that evi is made for. It is a program of its own
//! under the GPL, so evi downloads it from Rustudio and doesn't come with it.

use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, Result, bail};
use flate2::read::GzDecoder;
use sha2::{Digest, Sha256};

use crate::launch;

/// page.js relies on how this version works inside. Before moving to another one, run
/// `cargo test rustudio_web -- --ignored` and try it in a browser.
pub const VERSION: &str = "0.11.4";
const SHA256: &str = "9ee1e9a5f08ecee748e3a156741041d8fd6bb33b6554349ebb7f310676083d43";
const TIMEOUT: Duration = Duration::from_secs(10 * 60);

fn url() -> String {
    format!(
        "https://github.com/rustudio-org/rustudio/releases/download/v{VERSION}/rustudio-web.tar.gz"
    )
}

/// The folder with the files of Rustudio web. The first time, this downloads them.
pub async fn get() -> Result<PathBuf> {
    // With the checksum, so that a folder never has something else than evi expects.
    let folder = launch::cache_dir()
        .join("rustudio-web")
        .join(format!("{VERSION}-{}", &SHA256[..8]));
    if folder.is_dir() {
        return Ok(folder);
    }
    tracing::info!("downloading Rustudio web {VERSION} (73 MB), only this time");
    let archive = download().await?;
    let target = folder.clone();
    tokio::task::spawn_blocking(move || install(&archive, SHA256, &target)).await??;
    Ok(folder)
}

async fn download() -> Result<Vec<u8>> {
    let url = url();
    let response = reqwest::Client::builder()
        .timeout(TIMEOUT)
        .build()?
        .get(&url)
        .send()
        .await
        .and_then(reqwest::Response::error_for_status)
        .with_context(|| format!("failed to download {url}"))?;
    let bytes = response
        .bytes()
        .await
        .with_context(|| format!("failed to download {url}"))?;
    Ok(bytes.into())
}

/// Unpack the files that a browser needs. The folder is only there once it is complete.
fn install(archive: &[u8], sha256: &str, folder: &Path) -> Result<()> {
    let actual: String = Sha256::digest(archive)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    if actual != sha256 {
        bail!("the download isn't Rustudio web {VERSION}: its checksum is {actual}, not {sha256}");
    }

    let parent = folder.parent().context("the cache has no folder")?;
    fs::create_dir_all(parent)?;
    let partial = tempfile::tempdir_in(parent)?;
    for entry in tar::Archive::new(GzDecoder::new(archive)).entries()? {
        let mut entry = entry?;
        let path = entry.path()?.into_owned();
        let Some(name) = wanted(&path) else {
            continue;
        };
        let mut contents = Vec::new();
        entry.read_to_end(&mut contents)?;
        fs::write(partial.path().join(name), contents)?;
    }
    let partial = partial.keep();
    if let Err(err) = fs::rename(&partial, folder) {
        let _ = fs::remove_dir_all(&partial);
        // Another evi can have been faster.
        if !folder.is_dir() {
            return Err(err).with_context(|| format!("failed to write {}", folder.display()));
        }
    }
    Ok(())
}

/// The name of a file in the archive if evi serves it. Browsers get the WebAssembly
/// compressed, which spares 72 MB.
fn wanted(path: &Path) -> Option<&str> {
    let name = path.file_name()?.to_str()?;
    let folder = path.parent()?;
    let is_wanted = (folder == Path::new("rustudio-web/dist") && !name.ends_with(".wasm"))
        || path == Path::new("rustudio-web/LICENSE");
    is_wanted.then_some(name)
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use flate2::Compression;
    use flate2::write::GzEncoder;

    fn archive(files: &[(&str, &str)]) -> (Vec<u8>, String) {
        let mut tar = tar::Builder::new(GzEncoder::new(Vec::new(), Compression::fast()));
        for (path, contents) in files {
            let mut header = tar::Header::new_gnu();
            header.set_size(contents.len() as u64);
            header.set_mode(0o644);
            tar.append_data(&mut header, path, contents.as_bytes())
                .expect("append");
        }
        let bytes = tar.into_inner().and_then(GzEncoder::finish).expect("tar");
        let hash = Sha256::digest(&bytes);
        let hash = hash.iter().map(|byte| format!("{byte:02x}")).collect();
        (bytes, hash)
    }

    #[test]
    fn unpacks_what_browsers_need() {
        let root = tempfile::tempdir().expect("temp dir");
        let folder = root.path().join("cache/web");
        let (archive, hash) = archive(&[
            ("rustudio-web/LICENSE", "GPL"),
            ("rustudio-web/start.sh", "exit 1"),
            ("rustudio-web/dist/index.html", "<html>"),
            ("rustudio-web/dist/a.wasm", "big"),
            ("rustudio-web/dist/a.wasm.br", "small"),
            ("rustudio-web/dist/deeper/b.js", "no"),
        ]);

        let err = install(&archive, SHA256, &folder).expect_err("other checksum");
        assert!(err.to_string().contains("checksum"), "{err}");
        assert!(!folder.exists());

        install(&archive, &hash, &folder).expect("install");
        // Another evi that did the same is fine.
        install(&archive, &hash, &folder).expect("install again");
        let mut names: Vec<_> = fs::read_dir(&folder)
            .expect("folder")
            .map(|entry| {
                entry
                    .expect("entry")
                    .file_name()
                    .into_string()
                    .expect("name")
            })
            .collect();
        names.sort();
        assert_eq!(names, ["LICENSE", "a.wasm.br", "index.html"]);
        assert_eq!(
            fs::read_dir(root.path().join("cache"))
                .expect("cache")
                .count(),
            1
        );
    }
}
