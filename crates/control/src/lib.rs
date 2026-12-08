//! Each local connection carries one newline-delimited JSON request and reply.
//! All recording decisions run on the desktop UI thread.
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use std::{io, path::PathBuf, sync::mpsc, time::Duration};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::sync::oneshot;

#[cfg(unix)]
mod unix;
#[cfg(windows)]
mod windows;

const MAX_FRAME: u64 = 1024 * 1024;
const OPEN_TIMEOUT: Duration = Duration::from_secs(2);
const CLOSED_APP: &str =
    "Cannot connect to ScreenCraft. Open the desktop app and select \"Allow agent recording\" on the recorder bar.";

#[derive(Debug, Deserialize, Serialize)]
#[serde(tag = "command", rename_all = "snake_case", deny_unknown_fields)]
pub enum Request {
    Start,
    Status,
    Stop { recording_id: String },
}

#[derive(Clone, Debug, Serialize)]
pub struct Snapshot {
    pub state: &'static str,
    pub recording_id: Option<String>,
    pub duration_ms: u64,
    pub project_path: Option<PathBuf>,
    pub screen_path: Option<PathBuf>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Reply {
    Ok(Snapshot),
    Error(String),
}

pub type Responder = oneshot::Sender<Reply>;
pub type Command = (Request, Responder);

pub struct Listener {
    pub commands: mpsc::Receiver<Command>,
    shutdown: Option<oneshot::Sender<()>>,
    thread: Option<std::thread::JoinHandle<io::Result<()>>>,
}

impl Listener {
    pub fn spawn(wake_ui: impl Fn() + Send + Sync + 'static) -> io::Result<Self> {
        let (send, commands) = mpsc::channel();
        let (shutdown, done) = oneshot::channel();
        let (ready, started) = mpsc::sync_channel(1);
        let dispatch: Dispatch = std::sync::Arc::new(move |command| {
            send.send(command)
                .map_err(|_| io::Error::other("ScreenCraft closed"))?;
            wake_ui();
            Ok(())
        });
        let thread = std::thread::Builder::new()
            .name("screencraft-control".into())
            .spawn(move || {
                let run = || -> io::Result<()> {
                    let runtime = tokio::runtime::Builder::new_current_thread()
                        .enable_all()
                        .build()?;
                    runtime.block_on(async {
                        let ready = move || {
                            let _ = ready.send(());
                        };
                        #[cfg(windows)]
                        let accept = windows::listen(dispatch, ready);
                        #[cfg(unix)]
                        let accept = unix::listen(dispatch, ready);
                        tokio::select! { result = accept => result, _ = done => Ok(()) }
                    })
                };
                let result = run();
                if let Err(e) = &result {
                    eprintln!("ScreenCraft local recording control unavailable: {e}");
                }
                result
            })?;
        if started.recv().is_err() {
            return Err(match thread.join() {
                Ok(Err(error)) => error,
                _ => io::Error::other("ScreenCraft control listener exited during startup"),
            });
        }
        Ok(Self {
            commands,
            shutdown: Some(shutdown),
            thread: Some(thread),
        })
    }
}

impl Drop for Listener {
    fn drop(&mut self) {
        // Wait for the worker to drop its runtime, including outstanding connections.
        // This releases the endpoint before a replacement listener is started.
        self.shutdown.take();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

type Dispatch = std::sync::Arc<dyn Fn(Command) -> io::Result<()> + Send + Sync>;

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum ClientReply<T> {
    Ok(T),
    Error(String),
}

/// Submit a request to the same-user desktop app. Dropping this future closes its connection.
/// A pending response may take as long as it takes the desktop app to save the recording.
pub async fn request<T: DeserializeOwned>(request: &Request) -> io::Result<T> {
    #[cfg(windows)]
    let stream = windows::connect();
    #[cfg(unix)]
    let stream = unix::connect();
    let mut stream = tokio::time::timeout(OPEN_TIMEOUT, stream)
        .await
        .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, CLOSED_APP))??;
    let frame = encode_frame(request)?;
    tokio::time::timeout(OPEN_TIMEOUT, stream.write_all(&frame))
        .await
        .map_err(|_| {
            io::Error::new(
                io::ErrorKind::TimedOut,
                "ScreenCraft did not accept the request",
            )
        })??;
    let data = read_frame(&mut BufReader::new(stream.take(MAX_FRAME + 1))).await?;
    match serde_json::from_slice::<ClientReply<T>>(&data)? {
        ClientReply::Ok(data) => Ok(data),
        ClientReply::Error(error) => Err(io::Error::other(error)),
    }
}

fn encode_frame(value: &impl Serialize) -> io::Result<Vec<u8>> {
    let mut data = serde_json::to_vec(value)?;
    data.push(b'\n');
    if data.len() as u64 > MAX_FRAME {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "ScreenCraft control frame is too large",
        ));
    }
    Ok(data)
}

async fn read_frame(reader: &mut (impl tokio::io::AsyncBufRead + Unpin)) -> io::Result<Vec<u8>> {
    let mut line = Vec::new();
    reader.read_until(b'\n', &mut line).await?;
    if line.len() as u64 > MAX_FRAME {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "ScreenCraft control frame is too large",
        ));
    }
    if !line.ends_with(b"\n") {
        return Err(io::Error::new(
            io::ErrorKind::UnexpectedEof,
            "ScreenCraft closed the connection before sending a complete message",
        ));
    }
    Ok(line)
}

async fn serve(mut stream: impl AsyncRead + AsyncWrite + Unpin, dispatch: Dispatch) {
    let mut reader = BufReader::new((&mut stream).take(MAX_FRAME + 1));
    let Ok(Ok(line)) = tokio::time::timeout(Duration::from_secs(5), read_frame(&mut reader)).await
    else {
        return;
    };
    let reply = match serde_json::from_slice::<Request>(&line) {
        Ok(request) => {
            let (send, receive) = oneshot::channel();
            tokio::select! {
                biased;
                // This connection carries just one request. EOF drops the queued responder.
                _ = reader.read_u8() => return,
                reply = async {
                    dispatch((request, send)).ok()?;
                    receive.await.ok()
                } => match reply {
                    Some(answer) => answer,
                    None => return,
                },
            }
        }
        Err(e) => Reply::Error(format!("Invalid recording request: {e}")),
    };
    if let Ok(bytes) = encode_frame(&reply) {
        let _ = tokio::time::timeout(OPEN_TIMEOUT, stream.write_all(&bytes)).await;
    }
}
