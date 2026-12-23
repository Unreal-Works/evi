//! The luau-lsp behind the proxy, which can be swapped for a new one while the
//! editor stays connected.

use std::io::{self, BufRead, BufReader, BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc;
use std::thread;

use anyhow::{Context, Result};
use serde_json::Value;

use crate::lsp::Event;

/// How to start luau-lsp.
pub struct ServerCommand {
    pub exe: PathBuf,
    pub args: Vec<String>,
}

pub struct Server {
    child: Child,
    input: BufWriter<ChildStdin>,
    /// Tells the messages of this server from those of the ones before it.
    pub generation: u64,
}

impl Server {
    pub fn start(
        command: &ServerCommand,
        luaurc: Option<&Path>,
        generation: u64,
        events: &mpsc::Sender<Event>,
    ) -> Result<Self> {
        let mut args = ["tool", "luau-lsp", "lsp"].map(str::to_string).to_vec();
        if let Some(luaurc) = luaurc {
            args.push(format!("--base-luaurc={}", luaurc.display()));
        }
        args.extend_from_slice(&command.args);

        let mut child = Command::new(&command.exe)
            .args(&args)
            .env(crate::launcher::SKIP_ENV, "1")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .with_context(|| format!("failed to spawn {}", command.exe.display()))?;
        let input = child.stdin.take().context("missing child stdin")?;
        let output = child.stdout.take().context("missing child stdout")?;
        spawn_reader(
            output,
            events.clone(),
            move |message| Event::FromServer(generation, message),
            Event::ServerClosed(generation),
        );
        Ok(Self {
            child,
            input: BufWriter::new(input),
            generation,
        })
    }

    pub fn send(&mut self, message: &Value) -> Result<()> {
        write_message(&mut self.input, message)
    }

    /// Stop right away, without waiting for what it is working on.
    pub fn kill(mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }

    /// Let it finish once there is nothing more to read.
    pub fn close(self) {
        let Self {
            mut child, input, ..
        } = self;
        drop(input);
        let _ = child.wait();
    }
}

pub fn spawn_reader(
    reader: impl Read + Send + 'static,
    events: mpsc::Sender<Event>,
    on_message: impl Fn(Value) -> Event + Send + 'static,
    on_end: Event,
) {
    thread::spawn(move || {
        let mut reader = BufReader::new(reader);
        while let Ok(Some(message)) = read_message(&mut reader) {
            if events.send(on_message(message)).is_err() {
                break;
            }
        }
        let _ = events.send(on_end);
    });
}

fn read_message(reader: &mut impl BufRead) -> io::Result<Option<Value>> {
    let mut content_length: Option<usize> = None;
    let mut line = String::new();

    loop {
        line.clear();
        let bytes = reader.read_line(&mut line)?;
        if bytes == 0 {
            return Ok(None);
        }
        let trimmed = line.trim_end_matches(['\r', '\n']);
        if trimmed.is_empty() {
            break;
        }
        if let Some((name, value)) = trimmed.split_once(':') {
            if name.trim().eq_ignore_ascii_case("content-length") {
                content_length = value.trim().parse::<usize>().ok();
            }
        }
    }

    let Some(length) = content_length else {
        return Ok(None);
    };

    let mut body = vec![0u8; length];
    reader.read_exact(&mut body)?;
    let value = serde_json::from_slice(&body)
        .map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err))?;
    Ok(Some(value))
}

pub fn write_message(writer: &mut impl Write, message: &Value) -> Result<()> {
    let body = serde_json::to_vec(message)?;
    write!(writer, "Content-Length: {}\r\n\r\n", body.len())?;
    writer.write_all(&body)?;
    writer.flush()?;
    Ok(())
}
