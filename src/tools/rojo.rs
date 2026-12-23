use std::fs;
use std::net::{IpAddr, Ipv4Addr};
use std::path::Path;
use std::sync::Arc;

use anyhow::{Context, Result};
use librojo::cli::Options;
use librojo::memofs::Vfs;
use librojo::{EviHook, LiveServer, ServeSession, TreeHook};

use crate::config::ToolEntry;

const DEFAULT_BIND_ADDRESS: Ipv4Addr = Ipv4Addr::new(127, 0, 0, 1);

fn ensure_parent_dir(path: &Path) -> Result<()> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() && !parent.exists() {
            fs::create_dir_all(parent)
                .with_context(|| format!("failed to create {}", parent.display()))?;
        }
    }
    Ok(())
}

pub fn run_raw(entry: &ToolEntry, extra_args: &[String]) -> Result<()> {
    let mut args = vec!["rojo".to_string()];
    args.extend_from_slice(&entry.args);
    args.extend_from_slice(extra_args);
    Options::run_from_args(args)
}

pub fn build(
    entry: &ToolEntry,
    project: &Path,
    output: &Path,
    extra_args: &[String],
    tree_hook: Option<TreeHook>,
) -> Result<()> {
    ensure_parent_dir(output)?;
    let mut args = vec!["rojo".to_string()];
    args.extend_from_slice(&entry.args);
    args.extend([
        "build".to_string(),
        project.display().to_string(),
        "-o".to_string(),
        output.display().to_string(),
    ]);
    args.extend_from_slice(extra_args);
    Options::run_from_args_with_hook(args, tree_hook)
}

pub fn sourcemap(
    entry: &ToolEntry,
    project: &Path,
    output: &Path,
    watch: bool,
    extra_args: &[String],
) -> Result<()> {
    ensure_parent_dir(output)?;
    let mut args = vec![
        "sourcemap".to_string(),
        project.display().to_string(),
        "-o".to_string(),
        output.display().to_string(),
    ];
    if watch {
        args.push("--watch".to_string());
    }
    args.extend_from_slice(extra_args);
    run_raw(entry, &args)
}

pub fn syncback(
    entry: &ToolEntry,
    project: &Path,
    input: &Path,
    dry_run: bool,
    extra_args: &[String],
) -> Result<()> {
    let mut args = vec![
        "syncback".to_string(),
        project.display().to_string(),
        "--input".to_string(),
        input.display().to_string(),
    ];
    if dry_run {
        args.push("--dry-run".to_string());
    }
    args.extend_from_slice(extra_args);
    run_raw(entry, &args)
}

pub fn plugin(entry: &ToolEntry, extra_args: &[String]) -> Result<()> {
    let mut args = vec!["plugin".to_string()];
    args.extend_from_slice(extra_args);
    run_raw(entry, &args)
}

/// Start Rojo's live sync server directly in-process with evi's custom routes mounted.
pub fn serve_in_process(
    project: &Path,
    host: IpAddr,
    port: u16,
    evi_hook: EviHook,
    tree_hook: Option<TreeHook>,
    on_listening: impl FnOnce(),
) -> Result<()> {
    let project_path = if project.is_absolute() {
        project.to_path_buf()
    } else {
        std::env::current_dir()?.join(project)
    };

    let vfs = Vfs::new_default()?;
    let session = Arc::new(ServeSession::new_with_hook(vfs, project_path, tree_hook)?);
    let allowed_hosts = session.serve_allowed_hosts().to_vec();
    let bind_ip = if host == IpAddr::V4(Ipv4Addr::UNSPECIFIED) {
        session
            .serve_address()
            .unwrap_or(IpAddr::V4(DEFAULT_BIND_ADDRESS))
    } else {
        host
    };

    let server = LiveServer::new(session).with_evi_hook(evi_hook);
    server.start((bind_ip, port).into(), allowed_hosts, on_listening)
}
