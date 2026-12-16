use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::time::Duration;

use crate::wire::{Request, Response};

#[derive(Debug, thiserror::Error)]
pub enum ClientError {
    #[error("cannot connect to the sh1ft socket: {0}")]
    Connect(#[source] std::io::Error),
    #[error("the sh1ft app did not answer in time")]
    Timeout,
    #[error("socket I/O failed: {0}")]
    Io(#[source] std::io::Error),
    #[error("the sh1ft app closed the connection without answering")]
    Closed,
    #[error("invalid JSON on the wire: {0}")]
    Json(#[from] serde_json::Error),
}

fn io_error(error: std::io::Error) -> ClientError {
    match error.kind() {
        std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut => ClientError::Timeout,
        _ => ClientError::Io(error),
    }
}

/// Sends one request line and reads one response line.
///
/// `timeout` bounds each read and write on the socket.
pub fn call(socket: &Path, request: &Request, timeout: Duration) -> Result<Response, ClientError> {
    let mut stream = UnixStream::connect(socket).map_err(ClientError::Connect)?;
    stream
        .set_read_timeout(Some(timeout))
        .map_err(ClientError::Io)?;
    stream
        .set_write_timeout(Some(timeout))
        .map_err(ClientError::Io)?;

    let mut line = serde_json::to_vec(request)?;
    line.push(b'\n');
    stream.write_all(&line).map_err(io_error)?;
    stream.flush().map_err(io_error)?;

    let mut reply = String::new();
    let read = BufReader::new(stream)
        .read_line(&mut reply)
        .map_err(io_error)?;
    if read == 0 {
        return Err(ClientError::Closed);
    }
    Ok(serde_json::from_str(&reply)?)
}

#[cfg(test)]
mod tests {
    use std::os::unix::net::UnixListener;
    use std::thread;

    use super::*;
    use crate::wire::{Call, PROTOCOL_VERSION};

    fn hello() -> Request {
        Request {
            version: PROTOCOL_VERSION,
            token: "t".into(),
            call: Call::Hello,
        }
    }

    #[test]
    fn call_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("api.sock");
        let listener = UnixListener::bind(&path).unwrap();
        let server = thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            let mut line = String::new();
            BufReader::new(&stream).read_line(&mut line).unwrap();
            let request: Request = serde_json::from_str(&line).unwrap();
            assert_eq!(request.call, Call::Hello);
            let response = Response {
                result: Some(serde_json::json!({"version": 1, "terminal": "x"})),
                error: None,
            };
            let mut out = serde_json::to_vec(&response).unwrap();
            out.push(b'\n');
            (&stream).write_all(&out).unwrap();
        });

        let response = call(&path, &hello(), Duration::from_secs(5)).unwrap();
        server.join().unwrap();
        assert_eq!(response.result.unwrap()["terminal"], "x");
        assert!(response.error.is_none());
    }

    #[test]
    fn call_times_out_on_silent_server() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("api.sock");
        let listener = UnixListener::bind(&path).unwrap();
        let server = thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            thread::sleep(Duration::from_millis(500));
            drop(stream);
        });
        let result = call(&path, &hello(), Duration::from_millis(100));
        server.join().unwrap();
        assert!(matches!(result, Err(ClientError::Timeout)));
    }

    #[test]
    fn call_reports_missing_socket() {
        let dir = tempfile::tempdir().unwrap();
        let result = call(&dir.path().join("none"), &hello(), Duration::from_secs(1));
        assert!(matches!(result, Err(ClientError::Connect(_))));
    }
}
