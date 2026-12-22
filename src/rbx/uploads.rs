//! Uploads assets and notes their IDs in evi.lock.

use std::collections::VecDeque;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use anyhow::{Context, Result};
use tokio::task::JoinSet;

use super::api::{Client, Failure, NewAsset, Progress};
use super::path;
use crate::assets::upload::Upload;
use crate::config::Creator;
use crate::lock::{LOCK_FILE, Lock};
use crate::testing::style::Style;

/// Roblox allows 120 uploads a minute, and each takes a few seconds.
const UPLOADS_AT_ONCE: usize = 6;
/// Stop when this many uploads failed and none worked.
const HOPELESS_AFTER: usize = 3;

/// Everything the uploads share.
struct Uploader {
    client: Arc<Client>,
    creator: Creator,
    lock: Mutex<Lock>,
    waiting: Mutex<VecDeque<Upload>>,
    /// Finish what has started, but don't start anything else.
    stop: AtomicBool,
    interrupted: AtomicBool,
}

enum Outcome {
    Uploaded {
        id: u64,
        rejected: bool,
    },
    /// Roblox needs longer than evi waits for it.
    Unfinished,
    Failed(Failure),
}

/// How the uploads went. Every one of them has already been reported.
#[derive(Default)]
pub struct Summary {
    pub done: usize,
    pub left: usize,
    /// Why nothing more can work right now.
    pub fatal: Option<String>,
    /// Someone pressed Ctrl+C.
    pub interrupted: bool,
}

pub async fn upload_all(
    client: Arc<Client>,
    creator: Creator,
    uploads: Vec<Upload>,
) -> Result<Summary> {
    let total = uploads.len();
    let uploader = Arc::new(Uploader {
        client,
        creator,
        lock: Mutex::new(Lock::load(Path::new(LOCK_FILE))?),
        waiting: Mutex::new(uploads.into()),
        stop: AtomicBool::new(false),
        interrupted: AtomicBool::new(false),
    });
    let ctrl_c = tokio::spawn({
        let uploader = uploader.clone();
        async move {
            if tokio::signal::ctrl_c().await.is_ok() {
                uploader.stop.store(true, Ordering::Relaxed);
                uploader.interrupted.store(true, Ordering::Relaxed);
                println!(
                    "Stopping after the uploads that have started. Press Ctrl+C again to quit."
                );
                if tokio::signal::ctrl_c().await.is_ok() {
                    std::process::exit(130);
                }
            }
        }
    });

    let mut running = JoinSet::new();
    let (mut done, mut failed, mut unfinished) = (0, 0, 0);
    let mut fatal = None;
    let style = Style::stdout();
    loop {
        while running.len() < UPLOADS_AT_ONCE && !uploader.stop.load(Ordering::Relaxed) {
            let Some(upload) = uploader.waiting.lock().unwrap().pop_front() else {
                break;
            };
            let uploader = uploader.clone();
            running.spawn(async move {
                let outcome = uploader.upload(&upload).await;
                (upload, outcome)
            });
        }
        let Some(finished) = running.join_next().await else {
            break;
        };
        let (upload, outcome) = finished.context("an upload crashed")?;
        let path = path(&upload.path);
        match outcome? {
            Outcome::Uploaded { id, rejected } => {
                done += 1;
                println!(
                    "  {} {} {}",
                    style.green("✓"),
                    style.path(&path),
                    style.dim(id)
                );
                if rejected {
                    println!(
                        "    {}",
                        style.yellow("Roblox's moderation rejected it, so players won't get it")
                    );
                }
            }
            Outcome::Unfinished => {
                unfinished += 1;
                println!(
                    "  {} {} {}",
                    style.yellow("…"),
                    style.path(&path),
                    style.dim("Roblox is still processing it")
                );
            }
            Outcome::Failed(Failure::Everything(message) | Failure::Key(message)) => {
                failed += 1;
                uploader.stop.store(true, Ordering::Relaxed);
                fatal.get_or_insert(message);
            }
            Outcome::Failed(failure) => {
                failed += 1;
                println!("  {} {} {failure}", style.red("✗"), style.path(&path));
                if done == 0 && failed >= HOPELESS_AFTER {
                    uploader.stop.store(true, Ordering::Relaxed);
                }
            }
        }
    }
    ctrl_c.abort();
    if unfinished > 0 {
        println!("Sync again in a while to get the IDs that are missing.");
    }
    Ok(Summary {
        done,
        left: total - done,
        fatal,
        interrupted: uploader.interrupted.load(Ordering::Relaxed),
    })
}

impl Uploader {
    /// Upload one file and remember its ID right away, so that stopping evi
    /// never loses one.
    async fn upload(&self, upload: &Upload) -> Result<Outcome> {
        let hash = &upload.hash;
        let started = {
            let lock = self.lock.lock().unwrap();
            lock.operation(self.creator, hash).map(str::to_string)
        };
        let mut progress = started.map(Progress::Processing);
        loop {
            let current = match progress.take() {
                Some(progress) => progress,
                None => {
                    let file_name = upload.path.file_name().unwrap_or_default();
                    let asset = NewAsset {
                        name: &file_name.to_string_lossy(),
                        kind: upload.kind.asset_type(),
                        mime: upload.kind.file_type(),
                        data: &upload.data,
                        creator: self.creator,
                        is_open: false,
                    };
                    match self.client.create_asset(&asset).await {
                        Ok(progress) => progress,
                        Err(failure) => return Ok(Outcome::Failed(failure)),
                    }
                }
            };
            let operation = match current {
                Progress::Done { id, rejected } => {
                    self.remember(|lock| lock.insert_asset(self.creator, hash.clone(), id))?;
                    return Ok(Outcome::Uploaded { id, rejected });
                }
                Progress::Refused(reason) => {
                    self.remember(|lock| lock.set_operation(self.creator, hash, None))?;
                    return Ok(Outcome::Failed(Failure::Request(None, reason)));
                }
                Progress::Processing(operation) => operation,
            };

            self.remember(|lock| lock.set_operation(self.creator, hash, Some(&operation)))?;
            match self.client.finish_asset(&operation).await {
                Ok(Some(Progress::Processing(_))) => return Ok(Outcome::Unfinished),
                Ok(Some(finished)) => progress = Some(finished),
                // Roblox has forgotten an upload from an earlier run.
                Ok(None) => {
                    self.remember(|lock| lock.set_operation(self.creator, hash, None))?;
                }
                Err(failure) => return Ok(Outcome::Failed(failure)),
            }
        }
    }

    fn remember(&self, change: impl FnOnce(&mut Lock)) -> Result<()> {
        let mut lock = self.lock.lock().unwrap();
        change(&mut lock);
        lock.save(Path::new(LOCK_FILE))
    }
}
