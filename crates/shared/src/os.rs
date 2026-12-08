use std::io;

/// Snapshot of a running OS process with optional PE VersionInfo and command line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProcessInfo {
    pub pid: u32,
    pub parent_pid: u32,
    pub creation_time_100ns: u64,
    pub exe_name: String,
    pub full_path: String,
    pub cmdline: Option<String>,
    pub original_filename: Option<String>,
    pub product_name: Option<String>,
}

/// Snapshot of a top-level visible OS window.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WindowInfo {
    pub hwnd: isize,
    pub pid: u32,
    pub title: String,
}

/// Abstracts process enumeration, image path, PE metadata, and command-line inspection.
pub trait ProcessEnumerator: Send + Sync {
    fn enumerate_processes(&self) -> io::Result<Vec<ProcessInfo>>;
}

/// Abstracts top-level window enumeration.
pub trait WindowEnumerator: Send + Sync {
    fn enumerate_windows(&self) -> io::Result<Vec<WindowInfo>>;
}

/// Abstracts process termination and window closing.
pub trait ProcessTerminator: Send + Sync {
    fn terminate_process(&self, pid: u32) -> io::Result<()>;
    fn close_window(&self, hwnd: isize) -> io::Result<()>;
}

/// Abstracts Windows DPAPI (`CryptProtectData` / `CryptUnprotectData`) for state HMAC keys.
pub trait DataProtector: Send + Sync {
    fn protect(&self, plaintext: &[u8]) -> io::Result<Vec<u8>>;
    fn unprotect(&self, ciphertext: &[u8]) -> io::Result<Vec<u8>>;
}
