use std::fs::File;
use std::io::{self, Read, Write};
use std::mem::{size_of, zeroed};
use std::os::windows::io::{AsRawHandle, FromRawHandle, RawHandle};
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicBool, Ordering};

use windows_sys::Win32::Foundation::{
    CloseHandle, DuplicateHandle, GetLastError, LocalFree, DUPLICATE_SAME_ACCESS,
    ERROR_IO_PENDING, ERROR_PIPE_BUSY, ERROR_PIPE_CONNECTED, HANDLE, INVALID_HANDLE_VALUE,
    WAIT_OBJECT_0, WAIT_TIMEOUT,
};
use windows_sys::Win32::Security::Authorization::{
    ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
};
use windows_sys::Win32::Security::{PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES};
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, FlushFileBuffers, ReadFile, WriteFile, FILE_FLAG_FIRST_PIPE_INSTANCE,
    FILE_FLAG_OVERLAPPED, FILE_GENERIC_READ, FILE_GENERIC_WRITE, OPEN_EXISTING, PIPE_ACCESS_DUPLEX,
};
use windows_sys::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, PeekNamedPipe, WaitNamedPipeW,
    PIPE_READMODE_BYTE, PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE, PIPE_UNLIMITED_INSTANCES,
    PIPE_WAIT,
};
use windows_sys::Win32::System::Threading::{
    CreateEventW, GetCurrentProcess, WaitForSingleObject,
};
use windows_sys::Win32::System::IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED};

/// Explicit Named Pipe DACL allowing SYSTEM full access and Built-in Administrators /
/// Authenticated Users read/write/attributes/synchronize (`0x0012019B`), strictly excluding
/// `FILE_CREATE_PIPE_INSTANCE` (`0x0004`), `WRITE_DAC`, and `WRITE_OWNER`.
pub const PIPE_DACL_SDDL: &str =
    "D:(A;;GA;;;SY)(A;;GA;;;OW)(A;;0x0012019B;;;BA)(A;;0x0012019B;;;AU)";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AcceptOutcome {
    Connected,
    Stopped,
}

pub struct PipeSecurityDescriptor(PSECURITY_DESCRIPTOR);

impl PipeSecurityDescriptor {
    pub fn from_sddl(sddl: &str) -> io::Result<Self> {
        let wide: Vec<u16> = sddl.encode_utf16().chain(std::iter::once(0)).collect();
        let mut sd: PSECURITY_DESCRIPTOR = null_mut();
        let ok = unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                wide.as_ptr(),
                SDDL_REVISION_1,
                &mut sd,
                null_mut(),
            )
        };
        if ok == 0 || sd.is_null() {
            return Err(io::Error::last_os_error());
        }
        Ok(Self(sd))
    }

    pub fn as_ptr(&self) -> PSECURITY_DESCRIPTOR {
        self.0
    }
}

impl Drop for PipeSecurityDescriptor {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { LocalFree(self.0) };
        }
    }
}

/// Owned Windows Named Pipe handle implementing `Read` and `Write`.
/// Server instances use `FILE_FLAG_OVERLAPPED` so accept wakes cleanly on shutdown and
/// concurrent reader/writer threads do not deadlock on the same pipe handle.
pub struct WinPipeStream {
    file: File,
    is_server: bool,
    overlapped: bool,
    disconnect_on_drop: bool,
}

impl WinPipeStream {
    pub fn create_server(pipe_name: &str) -> io::Result<Self> {
        Self::create_server_inner(pipe_name, false)
    }

    pub fn create_first_server(pipe_name: &str) -> io::Result<Self> {
        Self::create_server_inner(pipe_name, true)
    }

    fn create_server_inner(pipe_name: &str, first_instance: bool) -> io::Result<Self> {
        let wide: Vec<u16> = pipe_name.encode_utf16().chain(std::iter::once(0)).collect();
        let sd = PipeSecurityDescriptor::from_sddl(PIPE_DACL_SDDL)?;
        let sa = SECURITY_ATTRIBUTES {
            nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: sd.as_ptr(),
            bInheritHandle: 0,
        };
        let open_mode = PIPE_ACCESS_DUPLEX
            | FILE_FLAG_OVERLAPPED
            | if first_instance {
                FILE_FLAG_FIRST_PIPE_INSTANCE
            } else {
                0
            };
        let handle = unsafe {
            CreateNamedPipeW(
                wide.as_ptr(),
                open_mode,
                PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
                PIPE_UNLIMITED_INSTANCES,
                65536,
                65536,
                0,
                &sa,
            )
        };
        if handle == INVALID_HANDLE_VALUE || handle.is_null() {
            return Err(io::Error::last_os_error());
        }
        let file = unsafe { File::from_raw_handle(handle as RawHandle) };
        Ok(Self {
            file,
            is_server: true,
            overlapped: true,
            disconnect_on_drop: true,
        })
    }

    /// Waits for a client connection, polling `stop_flag` every 200 ms.
    /// Treats `ConnectNamedPipe == 0` with `ERROR_PIPE_CONNECTED (535)` as success.
    pub fn accept_until(&self, stop_flag: &AtomicBool) -> io::Result<AcceptOutcome> {
        let handle = self.raw_handle();
        let event = unsafe { CreateEventW(null(), 1, 0, null()) };
        if event.is_null() {
            return Err(io::Error::last_os_error());
        }

        let mut ov: OVERLAPPED = unsafe { zeroed() };
        ov.hEvent = event;

        let ok = unsafe { ConnectNamedPipe(handle, &mut ov) };
        if ok != 0 {
            unsafe { CloseHandle(event) };
            return Ok(AcceptOutcome::Connected);
        }

        let err = unsafe { GetLastError() };
        if err == ERROR_PIPE_CONNECTED {
            unsafe { CloseHandle(event) };
            return Ok(AcceptOutcome::Connected);
        }
        if err != ERROR_IO_PENDING {
            unsafe { CloseHandle(event) };
            return Err(io::Error::from_raw_os_error(err as i32));
        }

        loop {
            let wait = unsafe { WaitForSingleObject(event, 200) };
            if wait == WAIT_OBJECT_0 {
                let mut transferred: u32 = 0;
                let res = unsafe { GetOverlappedResult(handle, &ov, &mut transferred, 0) };
                let res_err = unsafe { GetLastError() };
                unsafe { CloseHandle(event) };
                if res != 0 || res_err == ERROR_PIPE_CONNECTED {
                    return Ok(AcceptOutcome::Connected);
                }
                return Err(io::Error::from_raw_os_error(res_err as i32));
            }
            if wait == WAIT_TIMEOUT {
                if stop_flag.load(Ordering::Acquire) {
                    unsafe {
                        CancelIoEx(handle, &ov);
                        let mut transferred: u32 = 0;
                        GetOverlappedResult(handle, &ov, &mut transferred, 1);
                        CloseHandle(event);
                    }
                    return Ok(AcceptOutcome::Stopped);
                }
                continue;
            }
            let wait_err = io::Error::last_os_error();
            unsafe {
                CancelIoEx(handle, &ov);
                let mut transferred: u32 = 0;
                GetOverlappedResult(handle, &ov, &mut transferred, 1);
                CloseHandle(event);
            }
            return Err(wait_err);
        }
    }

    pub fn accept(&self) -> io::Result<()> {
        let never_stop = AtomicBool::new(false);
        match self.accept_until(&never_stop)? {
            AcceptOutcome::Connected => Ok(()),
            AcceptOutcome::Stopped => Err(io::Error::new(io::ErrorKind::Interrupted, "stopped")),
        }
    }

    /// Blocks until the client has read all pending bytes from the pipe buffer.
    pub fn flush_buffers(&self) {
        unsafe {
            FlushFileBuffers(self.raw_handle());
        }
    }

    /// Returns the number of bytes currently available to read without blocking.
    pub fn peek_available(&self) -> io::Result<u32> {
        let mut avail: u32 = 0;
        let ok = unsafe {
            PeekNamedPipe(
                self.raw_handle(),
                null_mut(),
                0,
                null_mut(),
                &mut avail,
                null_mut(),
            )
        };
        if ok == 0 {
            Err(io::Error::last_os_error())
        } else {
            Ok(avail)
        }
    }

    pub fn disconnect(&self) {
        if self.is_server {
            unsafe { DisconnectNamedPipe(self.raw_handle()) };
        }
    }

    pub fn raw_handle(&self) -> HANDLE {
        self.file.as_raw_handle() as HANDLE
    }

    /// Clones an overlapped writer handle for `BlockerHB` without calling `DisconnectNamedPipe`
    /// when the writer half drops.
    pub fn try_clone_writer(&self) -> io::Result<WinPipeStream> {
        let mut dup: HANDLE = null_mut();
        let cur = unsafe { GetCurrentProcess() };
        let ok = unsafe {
            DuplicateHandle(
                cur,
                self.raw_handle(),
                cur,
                &mut dup,
                0,
                0,
                DUPLICATE_SAME_ACCESS,
            )
        };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        let file = unsafe { File::from_raw_handle(dup as RawHandle) };
        Ok(WinPipeStream {
            file,
            is_server: true,
            overlapped: self.overlapped,
            disconnect_on_drop: false,
        })
    }

    pub fn connect_client(pipe_name: &str) -> io::Result<Self> {
        Self::connect_client_inner(pipe_name, false)
    }

    /// Connects as an overlapped client so concurrent reader/writer threads can share
    /// the pipe handle (via `try_clone_writer`) without serializing on Windows' sync file lock.
    pub fn connect_client_overlapped(pipe_name: &str) -> io::Result<Self> {
        Self::connect_client_inner(pipe_name, true)
    }

    fn connect_client_inner(pipe_name: &str, overlapped: bool) -> io::Result<Self> {
        let wide: Vec<u16> = pipe_name.encode_utf16().chain(std::iter::once(0)).collect();
        let flags = if overlapped { FILE_FLAG_OVERLAPPED } else { 0 };
        let mut last_err: u32 = ERROR_PIPE_BUSY;
        for _ in 0..10 {
            let handle = unsafe {
                CreateFileW(
                    wide.as_ptr(),
                    FILE_GENERIC_READ | FILE_GENERIC_WRITE,
                    0,
                    null(),
                    OPEN_EXISTING,
                    flags,
                    null_mut(),
                )
            };
            if handle != INVALID_HANDLE_VALUE && !handle.is_null() {
                let file = unsafe { File::from_raw_handle(handle as RawHandle) };
                return Ok(Self {
                    file,
                    is_server: false,
                    overlapped,
                    disconnect_on_drop: false,
                });
            }
            let err = unsafe { GetLastError() };
            last_err = err;
            if err == ERROR_PIPE_BUSY {
                unsafe { WaitNamedPipeW(wide.as_ptr(), 500) };
                continue;
            }
            return Err(io::Error::from_raw_os_error(err as i32));
        }
        Err(io::Error::from_raw_os_error(last_err as i32))
    }
}

fn read_overlapped(handle: HANDLE, buf: &mut [u8]) -> io::Result<usize> {
    let event = unsafe { CreateEventW(null(), 1, 0, null()) };
    if event.is_null() {
        return Err(io::Error::last_os_error());
    }
    let mut ov: OVERLAPPED = unsafe { zeroed() };
    ov.hEvent = event;

    let mut bytes_read: u32 = 0;
    let ok = unsafe {
        ReadFile(
            handle,
            buf.as_mut_ptr(),
            buf.len().min(u32::MAX as usize) as u32,
            &mut bytes_read,
            &mut ov,
        )
    };
    if ok != 0 {
        unsafe { CloseHandle(event) };
        return Ok(bytes_read as usize);
    }
    let err = unsafe { GetLastError() };
    if err != ERROR_IO_PENDING {
        unsafe { CloseHandle(event) };
        return Err(io::Error::from_raw_os_error(err as i32));
    }

    let ok_res = unsafe { GetOverlappedResult(handle, &ov, &mut bytes_read, 1) };
    let res_err = io::Error::last_os_error();
    unsafe { CloseHandle(event) };
    if ok_res != 0 {
        Ok(bytes_read as usize)
    } else {
        Err(res_err)
    }
}

fn write_overlapped(handle: HANDLE, buf: &[u8]) -> io::Result<usize> {
    let event = unsafe { CreateEventW(null(), 1, 0, null()) };
    if event.is_null() {
        return Err(io::Error::last_os_error());
    }
    let mut ov: OVERLAPPED = unsafe { zeroed() };
    ov.hEvent = event;

    let mut bytes_written: u32 = 0;
    let ok = unsafe {
        WriteFile(
            handle,
            buf.as_ptr(),
            buf.len().min(u32::MAX as usize) as u32,
            &mut bytes_written,
            &mut ov,
        )
    };
    if ok != 0 {
        unsafe { CloseHandle(event) };
        return Ok(bytes_written as usize);
    }
    let err = unsafe { GetLastError() };
    if err != ERROR_IO_PENDING {
        unsafe { CloseHandle(event) };
        return Err(io::Error::from_raw_os_error(err as i32));
    }

    let ok_res = unsafe { GetOverlappedResult(handle, &ov, &mut bytes_written, 1) };
    let res_err = io::Error::last_os_error();
    unsafe { CloseHandle(event) };
    if ok_res != 0 {
        Ok(bytes_written as usize)
    } else {
        Err(res_err)
    }
}

impl Read for WinPipeStream {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.overlapped {
            read_overlapped(self.raw_handle(), buf)
        } else {
            self.file.read(buf)
        }
    }
}

impl Write for WinPipeStream {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if self.overlapped {
            write_overlapped(self.raw_handle(), buf)
        } else {
            self.file.write(buf)
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Drop for WinPipeStream {
    fn drop(&mut self) {
        if self.is_server && self.disconnect_on_drop {
            self.disconnect();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pipe_sddl_parses_for_localsystem_admin_and_auth_users() {
        assert!(PipeSecurityDescriptor::from_sddl(PIPE_DACL_SDDL).is_ok());
        assert!(PipeSecurityDescriptor::from_sddl("INVALID_SDDL").is_err());
    }
}
