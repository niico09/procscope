//! Local Unix-socket control protocol for live `run` and `attach` sessions.
//!
//! Runtime paths are managed by `control::runtime`. Each socket name includes
//! a stable database identifier, so concurrent sessions using different `--db`
//! files never collide. The protocol exchanges one JSON line per request and
//! reply; SQLite writes are offloaded from Tokio workers.

mod runtime;

use std::ffi::OsString;
use std::fs;
use std::io::ErrorKind;
use std::os::unix::fs::{FileTypeExt, MetadataExt};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{anyhow, bail, Context, Result};
use procscope_core::model::{EventKind, NewEvent};
use procscope_core::store::Store;
use runtime::{
    database_id, ensure_runtime_dir, prepare_socket_path, publish_current_links,
    remove_current_link, resolve_mark_socket, runtime_dir,
};
use serde::Deserialize;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::Semaphore;
use tokio::task::JoinHandle;

use crate::storage;

/// Maximum accepted control request line length, excluding the trailing LF.
const MAX_REQUEST_BYTES: usize = 16 * 1024;
/// Maximum number of control connections being handled concurrently.
const MAX_CONNECTIONS: usize = 32;
/// Maximum lifetime of one control connection, including idle time.
const CONNECTION_TIMEOUT: Duration = Duration::from_secs(30);

/// Live control socket owned by a running `run`/`attach` process.
///
/// Dropping the guard aborts the accept loop and removes the run socket plus
/// the current-run symlinks when they still point at this run (including
/// Ctrl-C paths, because the sampler loop returns normally after handling
/// the signal).
pub struct ControlSocket {
    socket_path: PathBuf,
    socket_dev: u64,
    socket_ino: u64,
    socket_name: OsString,
    current_paths: Vec<PathBuf>,
    task: JoinHandle<()>,
}

impl ControlSocket {
    /// Bind the run socket, publish current-run links and start serving marks.
    pub async fn start(
        run_id: i64,
        start: Instant,
        store: Arc<Store>,
        db_path: &Path,
    ) -> Result<Self> {
        let dir = runtime_dir();
        ensure_runtime_dir(&dir)?;
        let db_id = database_id(db_path)?;
        let socket_file = format!("{run_id}-{db_id}.sock");
        let socket_path = dir.join(&socket_file);

        prepare_socket_path(&socket_path)?;
        let listener = UnixListener::bind(&socket_path)
            .with_context(|| format!("failed to bind control socket {}", socket_path.display()))?;
        let meta = fs::symlink_metadata(&socket_path).with_context(|| {
            format!("failed to inspect control socket {}", socket_path.display())
        })?;
        let socket_dev = meta.dev();
        let socket_ino = meta.ino();
        let socket_name = OsString::from(&socket_file);

        let tag = run_id.to_string();
        let current_paths = match publish_current_links(&dir, &socket_file, &db_id, &tag) {
            Ok(paths) => paths,
            Err(error) => {
                let _ = fs::remove_file(&socket_path);
                return Err(error);
            }
        };

        let task = tokio::spawn(serve(listener, run_id, start, store));
        Ok(Self {
            socket_path,
            socket_dev,
            socket_ino,
            socket_name,
            current_paths,
            task,
        })
    }
}

impl Drop for ControlSocket {
    fn drop(&mut self) {
        self.task.abort();
        if let Ok(meta) = fs::symlink_metadata(&self.socket_path) {
            if meta.file_type().is_socket()
                && meta.dev() == self.socket_dev
                && meta.ino() == self.socket_ino
            {
                let _ = fs::remove_file(&self.socket_path);
            }
        }
        for link in &self.current_paths {
            remove_current_link(link, &self.socket_name);
        }
    }
}

async fn serve(listener: UnixListener, run_id: i64, start: Instant, store: Arc<Store>) {
    let permits = Arc::new(Semaphore::new(MAX_CONNECTIONS));
    loop {
        let permit = match Arc::clone(&permits).acquire_owned().await {
            Ok(permit) => permit,
            Err(_) => break,
        };
        match listener.accept().await {
            Ok((stream, _)) => {
                let store = Arc::clone(&store);
                tokio::spawn(async move {
                    let _permit = permit;
                    let result = tokio::time::timeout(
                        CONNECTION_TIMEOUT,
                        handle_connection(stream, run_id, start, store),
                    )
                    .await
                    .unwrap_or_else(|_| {
                        Err(std::io::Error::new(
                            ErrorKind::TimedOut,
                            "control socket connection timed out",
                        ))
                    });
                    if let Err(error) = result {
                        tracing::warn!(%error, run_id, "control socket connection failed");
                    }
                });
            }
            Err(error) => {
                tracing::warn!(%error, run_id, "control socket accept failed");
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        }
    }
}

#[derive(Debug, Deserialize)]
struct ControlRequest {
    #[serde(rename = "type")]
    kind: String,
    text: Option<String>,
}

async fn write_reply(
    writer: &mut tokio::net::unix::OwnedWriteHalf,
    reply: &serde_json::Value,
) -> std::io::Result<()> {
    let mut payload = serde_json::to_vec(reply)
        .unwrap_or_else(|_| br#"{"ok":false,"error":"failed to encode reply"}"#.to_vec());
    payload.push(b'\n');
    writer.write_all(&payload).await?;
    writer.flush().await
}

async fn handle_connection(
    stream: UnixStream,
    run_id: i64,
    start: Instant,
    store: Arc<Store>,
) -> std::io::Result<()> {
    let (reader, mut writer) = stream.into_split();
    let mut reader = BufReader::new(reader);
    loop {
        let line = match read_limited_line(&mut reader, MAX_REQUEST_BYTES).await {
            Ok(Some(line)) => line,
            Ok(None) => break,
            Err(error) if error.kind() == ErrorKind::InvalidData => {
                let reply = serde_json::json!({
                    "ok": false,
                    "error": error.to_string(),
                });
                write_reply(&mut writer, &reply).await?;
                break;
            }
            Err(error) => return Err(error),
        };
        let reply = handle_request(line.trim(), run_id, start, Arc::clone(&store)).await;
        write_reply(&mut writer, &reply).await?;
    }
    Ok(())
}

async fn read_limited_line<R: tokio::io::AsyncBufRead + Unpin>(
    reader: &mut R,
    limit: usize,
) -> std::io::Result<Option<String>> {
    let mut line = Vec::new();
    loop {
        let available = reader.fill_buf().await?;
        if available.is_empty() {
            if line.is_empty() {
                return Ok(None);
            }
            return Ok(Some(String::from_utf8_lossy(&line).into_owned()));
        }
        let newline = available.iter().position(|byte| *byte == b'\n');
        let take = newline.unwrap_or(available.len());
        if line.len() + take > limit {
            return Err(std::io::Error::new(
                ErrorKind::InvalidData,
                format!("control request line exceeds {limit} bytes"),
            ));
        }
        line.extend_from_slice(&available[..take]);
        reader.consume(take + usize::from(newline.is_some()));
        if newline.is_some() {
            if line.last() == Some(&b'\r') {
                line.pop();
            }
            return Ok(Some(String::from_utf8_lossy(&line).into_owned()));
        }
    }
}

async fn handle_request(
    line: &str,
    run_id: i64,
    start: Instant,
    store: Arc<Store>,
) -> serde_json::Value {
    let request: ControlRequest = match serde_json::from_str(line) {
        Ok(request) => request,
        Err(error) => {
            return serde_json::json!({
                "ok": false,
                "error": format!("invalid control request: {error}"),
            });
        }
    };
    if request.kind != "mark" {
        return serde_json::json!({
            "ok": false,
            "error": format!("unsupported control request type: {}", request.kind),
        });
    }
    let Some(text) = request.text else {
        return serde_json::json!({
            "ok": false,
            "error": "mark request is missing text",
        });
    };
    let t_ms = u64::try_from(start.elapsed().as_millis()).unwrap_or(u64::MAX);
    let event = NewEvent::new(EventKind::Mark, t_ms, text);
    match tokio::task::spawn_blocking(move || store.insert_events(run_id, &[event])).await {
        Ok(Ok(_)) => serde_json::json!({ "ok": true, "t_ms": t_ms }),
        Ok(Err(error)) => serde_json::json!({
            "ok": false,
            "error": format!("failed to store mark: {error}"),
        }),
        Err(error) => serde_json::json!({
            "ok": false,
            "error": format!("failed to store mark: {error}"),
        }),
    }
}

/// Send a mark over the control socket and return the stored `t_ms`.
pub async fn send_mark(run_id: Option<i64>, text: &str, db: Option<&Path>) -> Result<u64> {
    let db_path = storage::resolve_path(db)?;
    let db_id = database_id(&db_path)?;
    let dir = runtime_dir();
    let path = resolve_mark_socket(&dir, &db_id, db.is_some(), run_id)?;
    let no_live = match run_id {
        Some(id) => format!("no live run for id {id} (socket {})", path.display()),
        None => format!("no live run available (socket {})", path.display()),
    };
    let mut stream = UnixStream::connect(&path)
        .await
        .map_err(|error| anyhow!("{no_live}: {error}"))?;
    let mut request = serde_json::to_string(&serde_json::json!({
        "type": "mark",
        "text": text,
    }))?;
    request.push('\n');
    stream
        .write_all(request.as_bytes())
        .await
        .context("failed to send mark request to control socket")?;
    stream.flush().await?;

    let mut reader = BufReader::new(stream);
    let mut response = String::new();
    let read = reader
        .read_line(&mut response)
        .await
        .context("failed to read control socket reply")?;
    if read == 0 {
        bail!("control socket closed without a reply ({no_live})");
    }
    let reply: serde_json::Value = serde_json::from_str(response.trim())
        .with_context(|| format!("invalid control socket reply: {:?}", response.trim()))?;
    if reply.get("ok").and_then(serde_json::Value::as_bool) == Some(true) {
        let t_ms = reply
            .get("t_ms")
            .and_then(serde_json::Value::as_u64)
            .ok_or_else(|| anyhow!("control socket reply is missing t_ms"))?;
        return Ok(t_ms);
    }
    let error = reply
        .get("error")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("unknown control error");
    bail!("mark rejected: {error}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use procscope_core::model::{RunMeta, RunMode};
    use tempfile::tempdir;

    #[tokio::test]
    async fn control_lines_are_bounded_and_parsed_per_line() {
        let data = b"{\"type\":\"mark\"}\nnext\n";
        let mut reader = BufReader::new(&data[..]);
        assert_eq!(
            read_limited_line(&mut reader, 64).await.unwrap().as_deref(),
            Some("{\"type\":\"mark\"}")
        );
        assert_eq!(
            read_limited_line(&mut reader, 64).await.unwrap().as_deref(),
            Some("next")
        );
        assert!(read_limited_line(&mut reader, 64).await.unwrap().is_none());

        let long = [b'a'; 32];
        let mut long_reader = BufReader::new(&long[..]);
        let error = read_limited_line(&mut long_reader, 16).await.unwrap_err();
        assert_eq!(error.kind(), ErrorKind::InvalidData);
    }

    #[tokio::test]
    async fn oversized_request_is_rejected_without_storing_an_event() {
        let dir = tempdir().unwrap();
        let store = Arc::new(Store::open(dir.path().join("sessions.db")).unwrap());
        let run_id = store
            .create_run(&RunMeta {
                id: None,
                app: "fixture".to_string(),
                command: vec!["fixture".to_string()],
                tag: None,
                git_branch: None,
                git_commit: None,
                mode: RunMode::Run,
                interval_ms: 250,
                started_at_ms: 0,
                ended_at_ms: None,
                exit_code: None,
            })
            .unwrap();
        let (client, server) = UnixStream::pair().unwrap();
        let handler = tokio::spawn(handle_connection(
            server,
            run_id,
            Instant::now(),
            Arc::clone(&store),
        ));
        let (reader, mut writer) = client.into_split();
        writer
            .write_all(&vec![b'x'; MAX_REQUEST_BYTES + 1])
            .await
            .unwrap();
        writer.write_all(b"\n").await.unwrap();
        let mut response = String::new();
        BufReader::new(reader)
            .read_line(&mut response)
            .await
            .unwrap();
        let reply: serde_json::Value = serde_json::from_str(&response).unwrap();
        assert_eq!(reply["ok"], false);
        assert!(reply["error"].as_str().unwrap().contains("exceeds"));
        handler.await.unwrap().unwrap();
        assert!(store.events(run_id, &[]).unwrap().is_empty());
    }
}
