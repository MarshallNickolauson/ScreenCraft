use super::{serve, Dispatch, CLOSED_APP};
use std::ffi::{c_void, CStr, CString};
use std::io;
use std::mem::size_of;
use std::os::windows::io::{AsRawHandle, FromRawHandle, IntoRawHandle, OwnedHandle};
use std::ptr::{null, null_mut};
use std::time::Duration;
use tokio::net::windows::named_pipe::{NamedPipeClient, NamedPipeServer, ServerOptions};
use windows_sys::Win32::Foundation::{
    LocalFree, ERROR_FILE_NOT_FOUND, ERROR_INSUFFICIENT_BUFFER, ERROR_PIPE_BUSY, GENERIC_READ,
    GENERIC_WRITE, INVALID_HANDLE_VALUE,
};
use windows_sys::Win32::Security::Authorization::{
    ConvertSidToStringSidA, ConvertStringSecurityDescriptorToSecurityDescriptorA, GetSecurityInfo,
    SDDL_REVISION_1, SE_FILE_OBJECT,
};
use windows_sys::Win32::Security::{
    GetTokenInformation, TokenSessionId, TokenUser, OWNER_SECURITY_INFORMATION,
    SECURITY_ATTRIBUTES, TOKEN_QUERY, TOKEN_USER,
};
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, FILE_FLAG_OVERLAPPED, OPEN_EXISTING, READ_CONTROL, SECURITY_IDENTIFICATION,
    SECURITY_SQOS_PRESENT,
};
use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

struct LocalAllocation(*mut c_void);

impl Drop for LocalAllocation {
    fn drop(&mut self) {
        unsafe {
            LocalFree(self.0);
        }
    }
}

fn checked(ok: i32) -> io::Result<()> {
    if ok == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

fn identity() -> io::Result<(String, u32)> {
    unsafe {
        let mut token = null_mut();
        checked(OpenProcessToken(
            GetCurrentProcess(),
            TOKEN_QUERY,
            &mut token,
        ))?;
        let token = OwnedHandle::from_raw_handle(token);
        let mut size = 0;
        GetTokenInformation(token.as_raw_handle(), TokenUser, null_mut(), 0, &mut size);
        let error = io::Error::last_os_error();
        if error.raw_os_error() != Some(ERROR_INSUFFICIENT_BUFFER as i32) {
            return Err(error);
        }
        // TOKEN_USER contains pointers; the variable-length backing buffer must be aligned.
        let mut user = vec![0usize; (size as usize).div_ceil(size_of::<usize>())];
        checked(GetTokenInformation(
            token.as_raw_handle(),
            TokenUser,
            user.as_mut_ptr().cast(),
            size,
            &mut size,
        ))?;
        let sid = (*user.as_ptr().cast::<TOKEN_USER>()).User.Sid;
        let mut text = null_mut();
        checked(ConvertSidToStringSidA(sid, &mut text))?;
        let _owned_sid = LocalAllocation(text.cast());
        let sid = CStr::from_ptr(text.cast()).to_string_lossy().into_owned();
        let mut session = 0u32;
        checked(GetTokenInformation(
            token.as_raw_handle(),
            TokenSessionId,
            (&raw mut session).cast(),
            size_of::<u32>() as u32,
            &mut size,
        ))?;
        Ok((sid, session))
    }
}

struct Endpoint {
    name: String,
    descriptor: LocalAllocation,
}

impl Endpoint {
    fn new() -> io::Result<Self> {
        let (sid, session) = identity()?;
        // Explicit owner and protected DACL. No inherited groups or remote clients.
        let sddl = CString::new(format!("O:{sid}D:P(A;;GA;;;{sid})")).unwrap();
        let mut descriptor = null_mut();
        unsafe {
            checked(ConvertStringSecurityDescriptorToSecurityDescriptorA(
                sddl.as_ptr().cast(),
                SDDL_REVISION_1,
                &mut descriptor,
                null_mut(),
            ))?;
        }
        Ok(Self {
            name: pipe_name(&sid, session),
            descriptor: LocalAllocation(descriptor),
        })
    }

    fn create(&self, first: bool) -> io::Result<NamedPipeServer> {
        let mut attrs = SECURITY_ATTRIBUTES {
            nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: self.descriptor.0,
            bInheritHandle: 0,
        };
        unsafe {
            ServerOptions::new()
                .first_pipe_instance(first)
                .reject_remote_clients(true)
                .create_with_security_attributes_raw(&self.name, (&raw mut attrs).cast())
        }
    }
}

fn pipe_name(sid: &str, session: u32) -> String {
    format!(r"\\.\pipe\ScreenCraft-control-{sid}-{session}")
}

fn open_verified_pipe(name: &[u16], user_sid: &str) -> io::Result<NamedPipeClient> {
    unsafe {
        let pipe = CreateFileW(
            name.as_ptr(),
            GENERIC_READ | GENERIC_WRITE | READ_CONTROL,
            0,
            null(),
            OPEN_EXISTING,
            FILE_FLAG_OVERLAPPED | SECURITY_SQOS_PRESENT | SECURITY_IDENTIFICATION,
            null_mut(),
        );
        if pipe == INVALID_HANDLE_VALUE {
            return Err(io::Error::last_os_error());
        }
        let pipe = OwnedHandle::from_raw_handle(pipe);
        let mut owner = null_mut();
        let mut descriptor = null_mut();
        let result = GetSecurityInfo(
            pipe.as_raw_handle(),
            SE_FILE_OBJECT,
            OWNER_SECURITY_INFORMATION,
            &mut owner,
            null_mut(),
            null_mut(),
            null_mut(),
            &mut descriptor,
        );
        let _owned_descriptor = LocalAllocation(descriptor);
        if result != 0 {
            return Err(io::Error::from_raw_os_error(result as i32));
        }
        let mut text = null_mut();
        checked(ConvertSidToStringSidA(owner, &mut text))?;
        let _owned_sid = LocalAllocation(text.cast());
        if CStr::from_ptr(text.cast()).to_bytes() != user_sid.as_bytes() {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "The ScreenCraft control pipe is not owned by this user",
            ));
        }
        NamedPipeClient::from_raw_handle(pipe.into_raw_handle())
    }
}

pub(super) async fn connect() -> io::Result<NamedPipeClient> {
    let (sid, session) = identity()?;
    let name: Vec<_> = pipe_name(&sid, session).encode_utf16().chain([0]).collect();
    loop {
        match open_verified_pipe(&name, &sid) {
            Ok(pipe) => return Ok(pipe),
            Err(error) if error.raw_os_error() == Some(ERROR_PIPE_BUSY as i32) => {
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
            Err(error) if error.raw_os_error() == Some(ERROR_FILE_NOT_FOUND as i32) => {
                return Err(io::Error::new(error.kind(), CLOSED_APP));
            }
            Err(error) => {
                return Err(io::Error::new(
                    error.kind(),
                    format!("Cannot access the ScreenCraft control pipe: {error}"),
                ))
            }
        }
    }
}

pub(super) async fn listen(dispatch: Dispatch, ready: impl FnOnce()) -> io::Result<()> {
    let endpoint = Endpoint::new()?;
    let mut pipe = endpoint.create(true)?;
    ready();
    loop {
        pipe.connect().await?;
        // Keep ownership of the name even between short-lived client connections.
        let next = endpoint.create(false)?;
        tokio::spawn(serve(pipe, dispatch.clone()));
        pipe = next;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Reply, Request};
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

    #[test]
    fn dropping_the_listener_runtime_releases_the_pipe() {
        let mut endpoint = Endpoint::new().unwrap();
        endpoint
            .name
            .push_str(&format!("-reopen-test-{}", std::process::id()));
        for _ in 0..5 {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap();
            runtime.block_on(async {
                let pipe = endpoint.create(true).unwrap();
                let connecting =
                    tokio::time::timeout(Duration::from_millis(1), pipe.connect()).await;
                assert!(connecting.is_err());
            });
        }
    }

    #[tokio::test]
    async fn client_checks_the_named_pipe_owner() {
        let mut endpoint = Endpoint::new().unwrap();
        endpoint
            .name
            .push_str(&format!("-test-{}", std::process::id()));
        let server = endpoint.create(true).unwrap();
        let name: Vec<_> = endpoint.name.encode_utf16().chain([0]).collect();
        let (sid, _) = identity().unwrap();

        let mut client = open_verified_pipe(&name, &sid).unwrap();
        server.connect().await.unwrap();
        let dispatch: Dispatch = std::sync::Arc::new(|(request, responder)| {
            assert!(matches!(request, Request::Status));
            responder
                .send(Reply::Error("fixture response".into()))
                .unwrap();
            Ok(())
        });
        let server = tokio::spawn(serve(server, dispatch));
        client
            .write_all(b"{\"command\":\"status\"}\n")
            .await
            .unwrap();
        let mut reply = String::new();
        let mut client = BufReader::new(client);
        tokio::time::timeout(Duration::from_secs(3), client.read_line(&mut reply))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(reply, "{\"error\":\"fixture response\"}\n");
        server.await.unwrap();

        endpoint.name.push_str("-owner-mismatch");
        let _server = endpoint.create(true).unwrap();
        let name: Vec<_> = endpoint.name.encode_utf16().chain([0]).collect();
        let result = open_verified_pipe(&name, "S-1-0-0");
        assert_eq!(result.unwrap_err().kind(), io::ErrorKind::PermissionDenied);
    }
}
