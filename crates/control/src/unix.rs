use super::{serve, Dispatch, CLOSED_APP};
use std::fs::{self, DirBuilder, File};
use std::io;
use std::os::unix::fs::{DirBuilderExt, FileTypeExt, MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use tokio::net::{UnixListener, UnixStream};

// Hold the lock through unlink so an exiting instance cannot remove its successor's socket.
struct Endpoint {
    path: PathBuf,
    _lock: File,
}

impl Drop for Endpoint {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

fn bind(dir: &Path) -> io::Result<(UnixListener, Endpoint)> {
    match DirBuilder::new().mode(0o700).create(dir) {
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
        other => other?,
    }
    check_directory(dir)?;
    let lock = File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(dir.join("control.lock"))?;
    lock.try_lock().map_err(io::Error::from)?;
    let path = dir.join("control.sock");
    match fs::symlink_metadata(&path) {
        Ok(m) if m.file_type().is_socket() => fs::remove_file(&path)?,
        Ok(_) => {
            return Err(io::Error::other(
                "control.sock already exists and is not a socket",
            ))
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    let listener = UnixListener::bind(&path)?;
    Ok((listener, Endpoint { path, _lock: lock }))
}

fn check_directory(dir: &Path) -> io::Result<()> {
    let meta = fs::symlink_metadata(dir)?;
    if !meta.is_dir()
        || meta.uid() != unsafe { libc::geteuid() }
        || meta.permissions().mode() & 0o777 != 0o700
    {
        return Err(io::Error::other(format!(
            "{} must be a private directory (mode 0700)",
            dir.display()
        )));
    }
    Ok(())
}

fn directory() -> io::Result<PathBuf> {
    dirs::home_dir()
        .map(|home| home.join(".screencraft"))
        .ok_or_else(|| io::Error::other("Home directory unavailable"))
}

fn connect_error(error: io::Error) -> io::Error {
    match error.kind() {
        io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused => {
            io::Error::new(error.kind(), CLOSED_APP)
        }
        _ => io::Error::new(
            error.kind(),
            format!("Cannot access the ScreenCraft control socket: {error}"),
        ),
    }
}

pub(super) async fn connect() -> io::Result<UnixStream> {
    let dir = directory()?;
    check_directory(&dir).map_err(connect_error)?;
    let path = dir.join("control.sock");
    let meta = fs::symlink_metadata(&path).map_err(connect_error)?;
    let uid = unsafe { libc::geteuid() };
    if !meta.file_type().is_socket() || meta.uid() != uid {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "The ScreenCraft control socket must be owned by this user",
        ));
    }
    let stream = UnixStream::connect(path).await.map_err(connect_error)?;
    if stream.peer_cred()?.uid() != uid {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "The ScreenCraft control socket peer belongs to another user",
        ));
    }
    Ok(stream)
}

pub(super) async fn listen(dispatch: Dispatch, ready: impl FnOnce()) -> io::Result<()> {
    let (listener, _endpoint) = bind(&directory()?)?;
    ready();
    loop {
        let (stream, _) = listener.accept().await?;
        tokio::spawn(serve(stream, dispatch.clone()));
    }
}
