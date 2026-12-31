//! libonii-net: mytop-net's shares (`net-remote`) and the local Tailscale node (`net-tailscale`) behind a C
//! interface, so one installed copy serves every program (mytop-project/tracker#1035, step 3; the owner,
//! 2026-12-31: "I definitely wanna do dynamic linking from now on", "One C interface").
//!
//! Conventions, the same as libonii-windowcast's:
//! - Functions return `ONII_NET_OK` (0) or a negative `ONII_NET_ERR_*` code; those that produce a length return
//!   it, or a negative code.
//! - Variable-length results are written into a caller's buffer: call with a null buffer to learn the length,
//!   then with a buffer of that size. Text is UTF-8; JSON is written without a trailing NUL.
//! - Handles are opaque and freed with their own `_free`; null is accepted there.
//! - A panic inside the library is caught and reported as `ONII_NET_ERR_INTERNAL`.
//! - The person's sign-in arrives in a share's config and stays in the open handle: the library never logs,
//!   writes or returns it.

use std::ffi::{c_char, c_void, CStr};
use std::io::{self, Read, Write};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::Mutex;
use std::time::Duration;

use net_remote::{Entry, Error, LocalFolder, Remote, RemotePath, S3Config, WebDavConfig, S3};
use serde_json::{json, Value};

/// Success.
pub const ONII_NET_OK: i32 = 0;
/// A required pointer was null, a string was not UTF-8, or a config was not valid JSON for its kind.
pub const ONII_NET_ERR_ARGUMENT: i32 = -1;
/// The file or folder is not on the share.
pub const ONII_NET_ERR_NOT_FOUND: i32 = -2;
/// The share refused the sign-in.
pub const ONII_NET_ERR_SIGN_IN: i32 = -3;
/// The share refused this operation (permissions, a full disk, a locked file).
pub const ONII_NET_ERR_REFUSED: i32 = -4;
/// The share did not answer: offline, a wrong address, or a timeout.
pub const ONII_NET_ERR_UNREACHABLE: i32 = -5;
/// Plain http was asked for without the person allowing it.
pub const ONII_NET_ERR_NOT_ENCRYPTED: i32 = -6;
/// The server's key is not one the person has accepted yet; the error text holds its fingerprint.
pub const ONII_NET_ERR_HOST_KEY_UNKNOWN: i32 = -7;
/// The server's key is not the one the person accepted; the error text holds both fingerprints.
pub const ONII_NET_ERR_HOST_KEY_CHANGED: i32 = -8;
/// A path was not a plain path inside the share.
pub const ONII_NET_ERR_BAD_PATH: i32 = -9;
/// The share answered with something this client cannot read.
pub const ONII_NET_ERR_PROTOCOL: i32 = -10;
/// Reading or writing failed, on the share or in the caller's callback.
pub const ONII_NET_ERR_IO: i32 = -11;
/// This build has no such backend (SFTP or SMB left out, or SMB on Windows, where a share is a folder).
pub const ONII_NET_ERR_UNSUPPORTED: i32 = -12;
/// The library panicked; the call had no effect.
pub const ONII_NET_ERR_INTERNAL: i32 = -13;

/// Takes up to `len` bytes of a file being read from the share. Returns 0 to go on, anything else to stop.
pub type OniiNetSink = Option<unsafe extern "C" fn(ctx: *mut c_void, data: *const u8, len: usize) -> i32>;
/// Fills up to `cap` bytes of a file being written to the share. Returns how many (0 at the end), or a
/// negative number to stop.
pub type OniiNetSource = Option<unsafe extern "C" fn(ctx: *mut c_void, buf: *mut u8, cap: usize) -> i64>;

/// An open share.
pub struct OniiNetRemote {
    remote: Box<dyn Remote>,
    last_error: Mutex<String>,
}

fn guard(f: impl FnOnce() -> i32) -> i32 {
    catch_unwind(AssertUnwindSafe(f)).unwrap_or(ONII_NET_ERR_INTERNAL)
}

fn guard_len(f: impl FnOnce() -> i64) -> i64 {
    catch_unwind(AssertUnwindSafe(f)).unwrap_or(i64::from(ONII_NET_ERR_INTERNAL))
}

fn code(e: &Error) -> i32 {
    match e {
        Error::NotFound(_) => ONII_NET_ERR_NOT_FOUND,
        Error::SignInRefused => ONII_NET_ERR_SIGN_IN,
        Error::Refused(_) => ONII_NET_ERR_REFUSED,
        Error::Unreachable(_) => ONII_NET_ERR_UNREACHABLE,
        Error::NotEncrypted => ONII_NET_ERR_NOT_ENCRYPTED,
        Error::HostKeyUnknown(_) => ONII_NET_ERR_HOST_KEY_UNKNOWN,
        Error::HostKeyChanged { .. } => ONII_NET_ERR_HOST_KEY_CHANGED,
        Error::BadPath(_) => ONII_NET_ERR_BAD_PATH,
        Error::Protocol(_) => ONII_NET_ERR_PROTOCOL,
        Error::Io(_) => ONII_NET_ERR_IO,
        _ => ONII_NET_ERR_PROTOCOL,
    }
}

unsafe fn text<'a>(p: *const c_char) -> Option<&'a str> {
    if p.is_null() {
        return None;
    }
    CStr::from_ptr(p).to_str().ok()
}

unsafe fn write_out(bytes: &[u8], out: *mut u8, cap: usize) -> i64 {
    if !out.is_null() && bytes.len() <= cap {
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), out, bytes.len());
    }
    bytes.len() as i64
}

impl OniiNetRemote {
    fn fail(&self, e: Error) -> i32 {
        let c = code(&e);
        *self.last_error.lock().unwrap_or_else(|p| p.into_inner()) = e.to_string();
        c
    }

    unsafe fn path(&self, p: *const c_char) -> Result<RemotePath, i32> {
        let s = text(p).ok_or(ONII_NET_ERR_ARGUMENT)?;
        RemotePath::new(s).map_err(|e| self.fail(e))
    }
}

fn s(v: &Value, key: &str) -> Option<String> {
    v.get(key).and_then(Value::as_str).map(str::to_owned)
}

fn b(v: &Value, key: &str) -> Option<bool> {
    v.get(key).and_then(Value::as_bool)
}

fn timeout(v: &Value) -> Option<Duration> {
    v.get("timeout_ms").and_then(Value::as_u64).map(Duration::from_millis)
}

/// Opens a backend from its JSON config; `Err` carries a code and a message.
fn open(config: &Value) -> Result<Box<dyn Remote>, (i32, String)> {
    let arg = |what: &str| (ONII_NET_ERR_ARGUMENT, format!("the share's config needs {what}"));
    let opened = |r: Result<Box<dyn Remote>, Error>| r.map_err(|e| (code(&e), e.to_string()));
    match config.get("kind").and_then(Value::as_str) {
        Some("local") => Ok(Box::new(LocalFolder::new(s(config, "root").ok_or_else(|| arg("root"))?))),
        Some("webdav") => {
            let mut c = WebDavConfig::new(s(config, "url").ok_or_else(|| arg("url"))?);
            c.user = s(config, "user");
            c.password = s(config, "password");
            c.allow_plain_http = b(config, "allow_plain_http").unwrap_or(false);
            if let Some(t) = timeout(config) {
                c.timeout = t;
            }
            opened(net_remote::WebDav::new(c).map(|r| Box::new(r) as Box<dyn Remote>))
        }
        Some("s3") => {
            let mut c = S3Config::new(
                s(config, "endpoint").ok_or_else(|| arg("endpoint"))?,
                s(config, "bucket").ok_or_else(|| arg("bucket"))?,
                s(config, "access_key").ok_or_else(|| arg("access_key"))?,
                s(config, "secret_key").ok_or_else(|| arg("secret_key"))?,
            );
            if let Some(r) = s(config, "region") {
                c.region = r;
            }
            if let Some(f) = s(config, "folder") {
                c.folder = f;
            }
            if let Some(p) = b(config, "path_style") {
                c.path_style = p;
            }
            c.allow_plain_http = b(config, "allow_plain_http").unwrap_or(false);
            if let Some(t) = timeout(config) {
                c.timeout = t;
            }
            opened(S3::new(c).map(|r| Box::new(r) as Box<dyn Remote>))
        }
        Some("sftp") => open_sftp(config),
        Some("smb") => open_smb(config),
        Some(other) => Err((ONII_NET_ERR_UNSUPPORTED, format!("no share kind {other}"))),
        None => Err(arg("a kind")),
    }
}

#[cfg(feature = "sftp")]
fn open_sftp(config: &Value) -> Result<Box<dyn Remote>, (i32, String)> {
    let host = s(config, "host").ok_or((ONII_NET_ERR_ARGUMENT, "the share's config needs host".to_owned()))?;
    let user = s(config, "user").ok_or((ONII_NET_ERR_ARGUMENT, "the share's config needs user".to_owned()))?;
    let mut c = net_remote::SftpConfig::new(host, user);
    if let Some(p) = config.get("port").and_then(Value::as_u64) {
        c.port = u16::try_from(p).map_err(|_| (ONII_NET_ERR_ARGUMENT, "port is out of range".to_owned()))?;
    }
    c.password = s(config, "password");
    c.private_key = s(config, "private_key");
    c.key_passphrase = s(config, "key_passphrase");
    if let Some(f) = s(config, "folder") {
        c.folder = f;
    }
    c.host_key = s(config, "host_key");
    if let Some(t) = timeout(config) {
        c.timeout = t;
    }
    net_remote::Sftp::connect(c).map(|r| Box::new(r) as Box<dyn Remote>).map_err(|e| (code(&e), e.to_string()))
}

#[cfg(not(feature = "sftp"))]
fn open_sftp(_: &Value) -> Result<Box<dyn Remote>, (i32, String)> {
    Err((ONII_NET_ERR_UNSUPPORTED, "this build has no SFTP".to_owned()))
}

#[cfg(all(feature = "smb", unix))]
fn open_smb(config: &Value) -> Result<Box<dyn Remote>, (i32, String)> {
    let need = |k: &str| s(config, k).ok_or((ONII_NET_ERR_ARGUMENT, format!("the share's config needs {k}")));
    let mut c = net_remote::SmbConfig::new(need("server")?, need("share")?, need("user")?, need("password")?);
    c.domain = s(config, "domain");
    if let Some(f) = s(config, "folder") {
        c.folder = f;
    }
    c.require_encryption = b(config, "require_encryption").unwrap_or(false);
    if let Some(t) = timeout(config) {
        c.timeout = t;
    }
    net_remote::Smb::connect(c).map(|r| Box::new(r) as Box<dyn Remote>).map_err(|e| (code(&e), e.to_string()))
}

#[cfg(not(all(feature = "smb", unix)))]
fn open_smb(_: &Value) -> Result<Box<dyn Remote>, (i32, String)> {
    Err((ONII_NET_ERR_UNSUPPORTED, "this build has no SMB; on Windows open \\\\server\\share as a local folder".to_owned()))
}

/// The library's version as `major << 16 | minor << 8 | patch`, so a program can check at start that the
/// installed library is new enough for what it calls.
#[no_mangle]
pub extern "C" fn onii_net_version() -> u32 {
    let v = env!("CARGO_PKG_VERSION");
    let mut parts = v.split('.').map(|p| p.parse::<u32>().unwrap_or(0));
    let (major, minor, patch) = (parts.next().unwrap_or(0), parts.next().unwrap_or(0), parts.next().unwrap_or(0));
    major << 16 | minor << 8 | patch
}

/// Opens a share from its config, a JSON object whose `kind` is `local`, `webdav`, `sftp`, `s3` or `smb`, with
/// that backend's fields (net-remote's `*Config`; times as `timeout_ms`). When opening fails, `*out` is null and,
/// when `error` is not null, the reason is written there as with [`onii_net_remote_error`].
///
/// # Safety
/// `config` is a NUL-terminated UTF-8 string; `out` is valid for one pointer; `error` is valid for `error_cap`
/// bytes or null.
#[no_mangle]
pub unsafe extern "C" fn onii_net_remote_open(
    config: *const c_char,
    out: *mut *mut OniiNetRemote,
    error: *mut u8,
    error_cap: usize,
) -> i32 {
    guard(|| {
        if out.is_null() {
            return ONII_NET_ERR_ARGUMENT;
        }
        *out = std::ptr::null_mut();
        let Some(config) = text(config) else { return ONII_NET_ERR_ARGUMENT };
        let result = serde_json::from_str::<Value>(config)
            .map_err(|_| (ONII_NET_ERR_ARGUMENT, "the share's config is not JSON".to_owned()))
            .and_then(|v| open(&v));
        match result {
            Ok(remote) => {
                *out = Box::into_raw(Box::new(OniiNetRemote { remote, last_error: Mutex::new(String::new()) }));
                ONII_NET_OK
            }
            Err((c, message)) => {
                write_out(message.as_bytes(), error, error_cap);
                c
            }
        }
    })
}

/// Closes a share.
///
/// # Safety
/// `remote` came from [`onii_net_remote_open`] and is not used again; null is fine.
#[no_mangle]
pub unsafe extern "C" fn onii_net_remote_free(remote: *mut OniiNetRemote) {
    if !remote.is_null() {
        drop(Box::from_raw(remote));
    }
}

/// The text of the last error on `remote` (a host key's fingerprint is in it): written into `out` when it fits
/// in `cap` bytes; returns its length.
///
/// # Safety
/// `remote` is valid; `out` is valid for `cap` bytes, or null to ask the length.
#[no_mangle]
pub unsafe extern "C" fn onii_net_remote_error(remote: *const OniiNetRemote, out: *mut u8, cap: usize) -> i64 {
    guard_len(|| match remote.as_ref() {
        Some(r) => write_out(r.last_error.lock().unwrap_or_else(|p| p.into_inner()).as_bytes(), out, cap),
        None => i64::from(ONII_NET_ERR_ARGUMENT),
    })
}

fn entry_json(e: &Entry) -> Value {
    json!({ "name": e.name, "is_dir": e.is_dir, "size": e.size, "mtime_ms": e.mtime_ms })
}

/// The folder `dir`'s entries as a JSON array of `{"name", "is_dir", "size", "mtime_ms"}`: written into `out` when
/// it fits in `cap` bytes; returns its length. Each call asks the share again.
///
/// # Safety
/// `remote` is valid; `dir` is a NUL-terminated UTF-8 path; `out` is valid for `cap` bytes, or null to ask the
/// length.
#[no_mangle]
pub unsafe extern "C" fn onii_net_remote_list(remote: *const OniiNetRemote, dir: *const c_char, out: *mut u8, cap: usize) -> i64 {
    guard_len(|| {
        let Some(r) = remote.as_ref() else { return i64::from(ONII_NET_ERR_ARGUMENT) };
        let dir = match r.path(dir) {
            Ok(d) => d,
            Err(c) => return i64::from(c),
        };
        match r.remote.list(&dir) {
            Ok(entries) => {
                let v = Value::Array(entries.iter().map(entry_json).collect());
                write_out(v.to_string().as_bytes(), out, cap)
            }
            Err(e) => i64::from(r.fail(e)),
        }
    })
}

/// `path`'s entry as JSON (`{"name", "is_dir", "size", "mtime_ms"}`), or `null` when it is not there: written
/// into `out` when it fits in `cap` bytes; returns its length.
///
/// # Safety
/// As [`onii_net_remote_list`].
#[no_mangle]
pub unsafe extern "C" fn onii_net_remote_stat(remote: *const OniiNetRemote, path: *const c_char, out: *mut u8, cap: usize) -> i64 {
    guard_len(|| {
        let Some(r) = remote.as_ref() else { return i64::from(ONII_NET_ERR_ARGUMENT) };
        let path = match r.path(path) {
            Ok(p) => p,
            Err(c) => return i64::from(c),
        };
        match r.remote.stat(&path) {
            Ok(found) => write_out(found.as_ref().map_or(Value::Null, entry_json).to_string().as_bytes(), out, cap),
            Err(e) => i64::from(r.fail(e)),
        }
    })
}

struct Sink {
    f: unsafe extern "C" fn(*mut c_void, *const u8, usize) -> i32,
    ctx: *mut c_void,
}

impl Write for Sink {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        match unsafe { (self.f)(self.ctx, buf.as_ptr(), buf.len()) } {
            0 => Ok(buf.len()),
            _ => Err(io::Error::other("the caller stopped the read")),
        }
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

struct Source {
    f: unsafe extern "C" fn(*mut c_void, *mut u8, usize) -> i64,
    ctx: *mut c_void,
}

impl Read for Source {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = unsafe { (self.f)(self.ctx, buf.as_mut_ptr(), buf.len()) };
        if n < 0 || n as usize > buf.len() {
            return Err(io::Error::other("the caller stopped the write"));
        }
        Ok(n as usize)
    }
}

/// Reads all of `path`, handing it to `sink` in pieces. Returns the bytes read.
///
/// # Safety
/// `remote` is valid; `path` is a NUL-terminated UTF-8 path; `sink` is called on this thread with `ctx`.
#[no_mangle]
pub unsafe extern "C" fn onii_net_remote_read_into(
    remote: *const OniiNetRemote,
    path: *const c_char,
    sink: OniiNetSink,
    ctx: *mut c_void,
) -> i64 {
    guard_len(|| {
        let (Some(r), Some(f)) = (remote.as_ref(), sink) else { return i64::from(ONII_NET_ERR_ARGUMENT) };
        let path = match r.path(path) {
            Ok(p) => p,
            Err(c) => return i64::from(c),
        };
        match r.remote.read_into(&path, &mut Sink { f, ctx }) {
            Ok(n) => n as i64,
            Err(e) => i64::from(r.fail(e)),
        }
    })
}

/// Reads up to `len` bytes of `path` from `offset` into `out` (valid for `len` bytes). Returns the bytes read;
/// fewer than `len` at the end of the file.
///
/// # Safety
/// `remote` is valid; `path` is a NUL-terminated UTF-8 path; `out` is valid for `len` bytes.
#[no_mangle]
pub unsafe extern "C" fn onii_net_remote_read_range(
    remote: *const OniiNetRemote,
    path: *const c_char,
    offset: u64,
    len: u64,
    out: *mut u8,
) -> i64 {
    guard_len(|| {
        let Some(r) = remote.as_ref() else { return i64::from(ONII_NET_ERR_ARGUMENT) };
        if out.is_null() && len > 0 {
            return i64::from(ONII_NET_ERR_ARGUMENT);
        }
        let path = match r.path(path) {
            Ok(p) => p,
            Err(c) => return i64::from(c),
        };
        match r.remote.read_range(&path, offset, len) {
            Ok(bytes) => {
                let n = bytes.len().min(len as usize);
                if n > 0 {
                    std::ptr::copy_nonoverlapping(bytes.as_ptr(), out, n);
                }
                n as i64
            }
            Err(e) => i64::from(r.fail(e)),
        }
    })
}

/// Writes `path` from what `source` gives until it returns 0. The file appears in one step when it is
/// complete; an interrupted write leaves no partial file. Returns the bytes written.
///
/// # Safety
/// `remote` is valid; `path` is a NUL-terminated UTF-8 path; `source` is called on this thread with `ctx`.
#[no_mangle]
pub unsafe extern "C" fn onii_net_remote_write_from(
    remote: *const OniiNetRemote,
    path: *const c_char,
    source: OniiNetSource,
    ctx: *mut c_void,
) -> i64 {
    guard_len(|| {
        let (Some(r), Some(f)) = (remote.as_ref(), source) else { return i64::from(ONII_NET_ERR_ARGUMENT) };
        let path = match r.path(path) {
            Ok(p) => p,
            Err(c) => return i64::from(c),
        };
        match r.remote.write_from(&path, &mut Source { f, ctx }) {
            Ok(n) => n as i64,
            Err(e) => i64::from(r.fail(e)),
        }
    })
}

/// Renames `from` to `to` on the share.
///
/// # Safety
/// `remote` is valid; `from` and `to` are NUL-terminated UTF-8 paths.
#[no_mangle]
pub unsafe extern "C" fn onii_net_remote_rename(remote: *const OniiNetRemote, from: *const c_char, to: *const c_char) -> i32 {
    guard(|| {
        let Some(r) = remote.as_ref() else { return ONII_NET_ERR_ARGUMENT };
        let (from, to) = match (r.path(from), r.path(to)) {
            (Ok(f), Ok(t)) => (f, t),
            (Err(c), _) | (_, Err(c)) => return c,
        };
        r.remote.rename(&from, &to).map_or_else(|e| r.fail(e), |()| ONII_NET_OK)
    })
}

/// Removes one file.
///
/// # Safety
/// `remote` is valid; `path` is a NUL-terminated UTF-8 path.
#[no_mangle]
pub unsafe extern "C" fn onii_net_remote_remove(remote: *const OniiNetRemote, path: *const c_char) -> i32 {
    guard(|| {
        let Some(r) = remote.as_ref() else { return ONII_NET_ERR_ARGUMENT };
        match r.path(path) {
            Ok(p) => r.remote.remove(&p).map_or_else(|e| r.fail(e), |()| ONII_NET_OK),
            Err(c) => c,
        }
    })
}

/// Makes `dir` and any folders above it that are missing.
///
/// # Safety
/// `remote` is valid; `dir` is a NUL-terminated UTF-8 path.
#[no_mangle]
pub unsafe extern "C" fn onii_net_remote_make_dirs(remote: *const OniiNetRemote, dir: *const c_char) -> i32 {
    guard(|| {
        let Some(r) = remote.as_ref() else { return ONII_NET_ERR_ARGUMENT };
        match r.path(dir) {
            Ok(p) => r.remote.make_dirs(&p).map_or_else(|e| r.fail(e), |()| ONII_NET_OK),
            Err(c) => c,
        }
    })
}

fn peer_json(p: &net_tailscale::Peer) -> Value {
    json!({ "host_name": p.host_name, "dns_name": p.dns_name, "os": p.os, "addresses": p.addresses, "online": p.online })
}

/// The local Tailscale node as JSON: `{"present": false}` when tailscaled is not running, otherwise
/// `{"present": true, "state", "me", "peers"}` with each peer's `host_name`, `dns_name`, `os`, `addresses` and
/// `online`. Written into `out` when it fits in `cap` bytes; returns its length.
///
/// # Safety
/// `out` is valid for `cap` bytes, or null to ask the length.
#[no_mangle]
pub unsafe extern "C" fn onii_net_tailscale_status(out: *mut u8, cap: usize) -> i64 {
    guard_len(|| match net_tailscale::status() {
        Ok(net_tailscale::Tailnet::Absent) => write_out(json!({ "present": false }).to_string().as_bytes(), out, cap),
        Ok(net_tailscale::Tailnet::Present { state, me, peers }) => {
            let v = json!({
                "present": true,
                "state": state,
                "me": me.as_ref().map(peer_json),
                "peers": peers.iter().map(peer_json).collect::<Vec<_>>(),
            });
            write_out(v.to_string().as_bytes(), out, cap)
        }
        Err(_) => i64::from(ONII_NET_ERR_IO),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::CString;

    fn open_local(root: &std::path::Path) -> *mut OniiNetRemote {
        let config = CString::new(json!({ "kind": "local", "root": root }).to_string()).unwrap();
        let mut remote = std::ptr::null_mut();
        assert_eq!(unsafe { onii_net_remote_open(config.as_ptr(), &mut remote, std::ptr::null_mut(), 0) }, ONII_NET_OK);
        remote
    }

    unsafe extern "C" fn collect(ctx: *mut c_void, data: *const u8, len: usize) -> i32 {
        (*(ctx as *mut Vec<u8>)).extend_from_slice(std::slice::from_raw_parts(data, len));
        0
    }

    unsafe extern "C" fn give(ctx: *mut c_void, buf: *mut u8, cap: usize) -> i64 {
        let left = &mut *(ctx as *mut &[u8]);
        let n = left.len().min(cap);
        std::ptr::copy_nonoverlapping(left.as_ptr(), buf, n);
        *left = &left[n..];
        n as i64
    }

    fn read_buffer(f: impl Fn(*mut u8, usize) -> i64) -> Vec<u8> {
        let n = f(std::ptr::null_mut(), 0);
        assert!(n >= 0, "{n}");
        let mut out = vec![0u8; n as usize];
        assert_eq!(f(out.as_mut_ptr(), out.len()), n);
        out
    }

    #[test]
    fn a_local_share_writes_lists_reads_renames_and_removes() {
        let dir = std::env::temp_dir().join(format!("onii-net-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let r = open_local(&dir);
        let c = |s: &str| CString::new(s).unwrap();
        unsafe {
            assert_eq!(onii_net_remote_make_dirs(r, c("a/b").as_ptr()), ONII_NET_OK);
            let mut data: &[u8] = b"hello share";
            assert_eq!(onii_net_remote_write_from(r, c("a/b/f.txt").as_ptr(), Some(give), &mut data as *mut &[u8] as *mut c_void), 11);
            let listing = read_buffer(|o, n| onii_net_remote_list(r, c("a/b").as_ptr(), o, n));
            let v: Value = serde_json::from_slice(&listing).unwrap();
            assert_eq!(v[0]["name"], "f.txt");
            assert_eq!(v[0]["size"], 11);
            let mut got = Vec::new();
            assert_eq!(onii_net_remote_read_into(r, c("a/b/f.txt").as_ptr(), Some(collect), &mut got as *mut Vec<u8> as *mut c_void), 11);
            assert_eq!(got, b"hello share");
            let mut part = [0u8; 5];
            assert_eq!(onii_net_remote_read_range(r, c("a/b/f.txt").as_ptr(), 6, 5, part.as_mut_ptr()), 5);
            assert_eq!(&part, b"share");
            assert_eq!(onii_net_remote_rename(r, c("a/b/f.txt").as_ptr(), c("a/g.txt").as_ptr()), ONII_NET_OK);
            let stat = read_buffer(|o, n| onii_net_remote_stat(r, c("a/b/f.txt").as_ptr(), o, n));
            assert_eq!(stat, b"null");
            assert_eq!(onii_net_remote_remove(r, c("a/g.txt").as_ptr()), ONII_NET_OK);
            let missing = onii_net_remote_read_into(r, c("a/g.txt").as_ptr(), Some(collect), &mut got as *mut Vec<u8> as *mut c_void);
            assert_eq!(missing, i64::from(ONII_NET_ERR_NOT_FOUND));
            assert!(!read_buffer(|o, n| onii_net_remote_error(r, o, n)).is_empty());
            assert_eq!(onii_net_remote_make_dirs(r, c("../out").as_ptr()), ONII_NET_ERR_BAD_PATH);
            onii_net_remote_free(r);
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_bad_config_says_why() {
        let config = CString::new(r#"{"kind": "webdav"}"#).unwrap();
        let mut remote = std::ptr::null_mut();
        let mut error = [0u8; 128];
        let rc = unsafe { onii_net_remote_open(config.as_ptr(), &mut remote, error.as_mut_ptr(), error.len()) };
        assert_eq!(rc, ONII_NET_ERR_ARGUMENT);
        assert!(remote.is_null());
        assert!(String::from_utf8_lossy(&error).contains("url"));
        assert_eq!(onii_net_version() >> 16, env!("CARGO_PKG_VERSION_MAJOR").parse::<u32>().unwrap());
    }

    #[test]
    fn tailscale_status_is_json() {
        let out = read_buffer(|o, n| unsafe { onii_net_tailscale_status(o, n) });
        let v: Value = serde_json::from_slice(&out).unwrap();
        assert!(v["present"].is_boolean());
    }
}
