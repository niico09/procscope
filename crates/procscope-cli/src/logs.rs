//! Timestamped stdout/stderr capture with passthrough to the terminal.

use std::io::{self, BufRead, BufReader, Read, Write};
use std::sync::mpsc::Sender;
use std::time::Instant;

use procscope_core::model::{LogLine, LogStream};

/// Message sent from a pipe reader thread to the sampling loop.
#[derive(Debug)]
pub enum LogMessage {
    /// One captured line.
    Line(LogLine),
    /// The reader reached end of file.
    Done,
}

/// Spawn a thread that reads `reader` line by line, echoes each line to the
/// matching terminal stream and sends timestamped lines to `tx`.
pub fn spawn_reader<R>(
    reader: R,
    stream: LogStream,
    start: Instant,
    tx: Sender<LogMessage>,
) -> std::thread::JoinHandle<()>
where
    R: Read + Send + 'static,
{
    std::thread::spawn(move || {
        let mut reader = BufReader::new(reader);
        let mut buffer = Vec::new();
        loop {
            buffer.clear();
            match reader.read_until(b'\n', &mut buffer) {
                Ok(0) => break,
                Ok(_) => {
                    let t_ms = u64::try_from(start.elapsed().as_millis()).unwrap_or(u64::MAX);
                    passthrough(stream, &buffer);
                    let mut text = buffer.as_slice();
                    if let Some(stripped) = text.strip_suffix(b"\n") {
                        text = stripped;
                    }
                    if let Some(stripped) = text.strip_suffix(b"\r") {
                        text = stripped;
                    }
                    let line = String::from_utf8_lossy(text).into_owned();
                    let _ = tx.send(LogMessage::Line(LogLine {
                        t_ms,
                        stream,
                        pid: None,
                        line,
                    }));
                }
                Err(_) => break,
            }
        }
        let _ = tx.send(LogMessage::Done);
    })
}

fn passthrough(stream: LogStream, bytes: &[u8]) {
    match stream {
        LogStream::Stdout => {
            let mut out = io::stdout().lock();
            let _ = out.write_all(bytes);
            let _ = out.flush();
        }
        LogStream::Stderr => {
            let mut err = io::stderr().lock();
            let _ = err.write_all(bytes);
            let _ = err.flush();
        }
    }
}
