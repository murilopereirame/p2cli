//! A safe wrapper around p2f-lib (see p2f-lib/include/p2f.h).

use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::fmt;
use std::os::unix::ffi::OsStrExt;
use std::path::Path;
use std::ptr;

mod ffi {
    use super::*;

    #[repr(C)]
    pub struct Client {
        _private: [u8; 0],
    }

    #[repr(C)]
    pub struct Entry {
        pub name: *mut c_char,
        pub is_dir: c_int,
        pub size: i64,
    }

    #[repr(C)]
    pub struct Progress {
        pub bytes_done: u64,
        pub bytes_total: u64,
        pub files_done: c_int,
        pub files_total: c_int,
        pub current: *const c_char,
        pub preparing: c_int,
        pub prepare_done: u64,
        pub prepare_total: u64,
        pub repair_phase: c_int,
        pub repair_done: u32,
        pub repair_total: u32,
    }

    pub type ProgressFn = extern "C" fn(*const Progress, *mut c_void) -> c_int;

    #[repr(C)]
    pub struct DownloadOpts {
        pub on_progress: Option<ProgressFn>,
        pub user: *mut c_void,
        pub verify: c_int,
        pub idle_timeout_ms: c_int,
        pub prepare_timeout_ms: c_int,
        pub no_repair: c_int,
        pub connections: c_int,
    }

    unsafe extern "C" {
        pub fn p2f_version() -> *const c_char;
        pub fn p2f_is_retryable(err: c_int) -> c_int;
        pub fn p2f_client_new(
            out: *mut *mut Client,
            base_url: *const c_char,
            token: *const c_char,
            timeout_ms: c_int,
        ) -> c_int;
        pub fn p2f_client_free(c: *mut Client);
        pub fn p2f_client_set_ca_file(c: *mut Client, pem_path: *const c_char) -> c_int;
        pub fn p2f_set_dns_server(server: *const c_char) -> c_int;
        pub fn p2f_last_error(c: *const Client) -> *const c_char;
        pub fn p2f_last_status(c: *const Client) -> c_int;
        pub fn p2f_list(
            c: *mut Client,
            path: *const c_char,
            entries: *mut *mut Entry,
            count: *mut usize,
        ) -> c_int;
        pub fn p2f_entries_free(entries: *mut Entry, count: usize);
        pub fn p2f_download_path(
            c: *mut Client,
            remote: *const c_char,
            local_dir: *const c_char,
            opts: *const DownloadOpts,
            out_local: *mut c_char,
            out_local_len: usize,
        ) -> c_int;
    }
}

const OK: c_int = 0;
const ERR_ARG: c_int = -1;
const ERR_HTTP: c_int = -3;
const ERR_ABORT: c_int = -7;
const ERR_NOTFOUND: c_int = -11;

const REPAIR_VERIFYING: c_int = 1;
const REPAIR_FETCHING: c_int = 2;

#[derive(Debug, Clone)]
pub struct Error {
    code: c_int,
    /// The HTTP status, or 0 when the failure was not an HTTP answer.
    pub status: i32,
    message: String,
}

impl Error {
    fn arg(message: impl Into<String>) -> Self {
        Error { code: ERR_ARG, status: 0, message: message.into() }
    }

    /// The progress callback asked to stop.
    pub fn is_abort(&self) -> bool {
        self.code == ERR_ABORT
    }

    /// The path does not exist, or is a file where a folder was expected.
    pub fn is_not_a_folder(&self) -> bool {
        self.code == ERR_NOTFOUND || (self.code == ERR_HTTP && (self.status == 400 || self.status == 404))
    }

    /// Another try can continue the download. On top of the library's own
    /// rule, a busy or restarting server (408, 429, 5xx) is worth a retry.
    pub fn is_retryable(&self) -> bool {
        // SAFETY: a pure function.
        let library_says = unsafe { ffi::p2f_is_retryable(self.code) } != 0;
        library_says || (self.code == ERR_HTTP && (matches!(self.status, 408 | 429) || self.status >= 500))
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for Error {}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub name: String,
    pub is_dir: bool,
    pub size: u64,
}

/// What the library is doing with the current file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Progress {
    /// The server reads and hashes the file before it can send it (bytes).
    Preparing {
        done: u64,
        total: u64,
    },
    /// Bytes on disk, counting those from an earlier try.
    Downloading {
        done: u64,
    },
    /// Checking the pieces of the local copy.
    Verifying {
        done: u64,
        total: u64,
    },
    /// Fetching damaged pieces again.
    Repairing {
        done: u64,
        total: u64,
    },
    Finished,
}

#[derive(Debug, Clone, Copy)]
pub struct DownloadOptions {
    pub verify: bool,
    pub repair: bool,
    /// Drop a stream that sends nothing for this long.
    pub idle_timeout_ms: i32,
    /// How many fetch one file at the same time.
    pub connections: u32,
}

pub struct Client {
    raw: *mut ffi::Client,
}

impl Client {
    pub fn new(url: &str, token: &str) -> Result<Self, Error> {
        let url_c = c_string(url, "the URL")?;
        let token_c = c_string(token, "the token")?;
        let mut raw = ptr::null_mut();
        // SAFETY: valid strings and a valid out pointer; the library copies both.
        let rc = unsafe { ffi::p2f_client_new(&mut raw, url_c.as_ptr(), token_c.as_ptr(), 0) };
        if rc != OK {
            return Err(Error::arg(format!(
                "'{url}' is not a valid server URL (expected http://host:port or https://host)"
            )));
        }
        Ok(Client { raw })
    }

    /// Trust the certificates in this PEM file instead of the built-in list.
    pub fn set_ca_file(&mut self, path: &Path) -> Result<(), Error> {
        let path = c_path(path)?;
        // SAFETY: self.raw is live; the library copies the path.
        let rc = unsafe { ffi::p2f_client_set_ca_file(self.raw, path.as_ptr()) };
        self.check(rc)
    }

    /// List a folder; "" is the shared root.
    pub fn list(&mut self, path: &str) -> Result<Vec<Entry>, Error> {
        let path = c_string(path, "the path")?;
        let mut raw = ptr::null_mut();
        let mut count = 0usize;
        // SAFETY: self.raw is live and the out pointers are valid.
        let rc = unsafe { ffi::p2f_list(self.raw, path.as_ptr(), &mut raw, &mut count) };
        self.check(rc)?;
        // SAFETY: on success the library returns `count` entries at `raw`,
        // each with a NUL-terminated name. They are copied, then freed once.
        let entries = unsafe {
            let entries = (0..count)
                .map(|i| {
                    let entry = &*raw.add(i);
                    Entry {
                        name: CStr::from_ptr(entry.name).to_string_lossy().into_owned(),
                        is_dir: entry.is_dir != 0,
                        size: entry.size.max(0) as u64,
                    }
                })
                .collect();
            ffi::p2f_entries_free(raw, count);
            entries
        };
        Ok(entries)
    }

    /// Download one remote file into `local_dir`, keeping its name. Continues
    /// from the bytes already there. `on_progress` returns false to stop.
    pub fn download_file(
        &mut self,
        remote: &str,
        local_dir: &Path,
        options: DownloadOptions,
        mut on_progress: impl FnMut(Progress) -> bool,
    ) -> Result<(), Error> {
        let remote = c_string(remote, "the path")?;
        let local_dir = c_path(local_dir)?;
        let mut callback: &mut dyn FnMut(Progress) -> bool = &mut on_progress;
        let opts = ffi::DownloadOpts {
            on_progress: Some(progress_trampoline),
            user: (&raw mut callback).cast(),
            verify: options.verify.into(),
            idle_timeout_ms: options.idle_timeout_ms,
            prepare_timeout_ms: 0,
            no_repair: (!options.repair).into(),
            connections: options.connections as c_int,
        };
        // SAFETY: every pointer outlives the call, and the library calls
        // on_progress only during it, on this thread.
        let rc = unsafe {
            ffi::p2f_download_path(self.raw, remote.as_ptr(), local_dir.as_ptr(), &opts, ptr::null_mut(), 0)
        };
        self.check(rc)
    }

    fn check(&self, code: c_int) -> Result<(), Error> {
        if code == OK {
            return Ok(());
        }
        // SAFETY: self.raw is live; the message is copied before any other call.
        let (message, status) = unsafe {
            (
                CStr::from_ptr(ffi::p2f_last_error(self.raw)).to_string_lossy().into_owned(),
                ffi::p2f_last_status(self.raw),
            )
        };
        let message = if message.is_empty() { format!("p2f-lib error {code}") } else { message };
        Err(Error { code, status, message })
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        // SAFETY: self.raw came from p2f_client_new and is freed once.
        unsafe { ffi::p2f_client_free(self.raw) }
    }
}

extern "C" fn progress_trampoline(p: *const ffi::Progress, user: *mut c_void) -> c_int {
    // SAFETY: the library passes a valid struct and the `user` pointer that
    // download_file set, which points to a live `&mut dyn FnMut`.
    let (p, callback) = unsafe { (&*p, &mut *user.cast::<&mut dyn FnMut(Progress) -> bool>()) };
    let event = match p.repair_phase {
        REPAIR_VERIFYING => Progress::Verifying { done: p.repair_done.into(), total: p.repair_total.into() },
        REPAIR_FETCHING => Progress::Repairing { done: p.repair_done.into(), total: p.repair_total.into() },
        _ if p.preparing != 0 => Progress::Preparing { done: p.prepare_done, total: p.prepare_total },
        _ if p.files_done > 0 => Progress::Finished,
        // Before the first file starts there is nothing to show yet.
        _ if p.current.is_null() => Progress::Preparing { done: 0, total: 0 },
        _ => Progress::Downloading { done: p.bytes_done },
    };
    if callback(event) { 0 } else { 1 }
}

/// Use this DNS server ("1.1.1.1" or "10.0.0.1:53") for all clients.
pub fn set_dns_server(server: &str) -> Result<(), Error> {
    let server_c = c_string(server, "the DNS server")?;
    // SAFETY: a valid string; the library copies it.
    match unsafe { ffi::p2f_set_dns_server(server_c.as_ptr()) } {
        OK => Ok(()),
        _ => Err(Error::arg(format!(
            "'{server}' is not a valid DNS server (expected an IPv4 address, optionally with :port)"
        ))),
    }
}

pub fn library_version() -> String {
    // SAFETY: returns a static string.
    unsafe { CStr::from_ptr(ffi::p2f_version()) }.to_string_lossy().into_owned()
}

fn c_string(s: &str, what: &str) -> Result<CString, Error> {
    CString::new(s).map_err(|_| Error::arg(format!("{what} contains a NUL byte")))
}

fn c_path(path: &Path) -> Result<CString, Error> {
    CString::new(path.as_os_str().as_bytes()).map_err(|_| Error::arg("the local path contains a NUL byte"))
}
