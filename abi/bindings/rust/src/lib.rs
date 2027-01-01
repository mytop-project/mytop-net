//! mytop-net's shares and the local Tailscale node, called in the shared library libonii-net
//! (mytop-project/tracker#1035, section 7) instead of compiled into each program. [`Remote`], [`RemotePath`],
//! [`Entry`] and [`Error`] keep net-remote's names and shapes, so a program moves by changing its imports;
//! [`Share`] is any share the library opens.
//!
//! Call [`check_version`] once at start: it says whether the installed library is new enough for this wrapper,
//! so the program can tell the person to update instead of failing later.

use std::ffi::{c_void, CString};
use std::fmt;
use std::io::{self, Read, Write};
use std::path::Path;
use std::ptr::{null_mut, NonNull};

use onii_net_sys as sys;
use serde_json::{json, Value};

/// The oldest library this wrapper works with, as `major << 16 | minor << 8 | patch`.
pub const REQUIRED_VERSION: u32 = 0x00_02_07; // 0.2.7

/// The installed library's version, as `(major, minor, patch)`.
pub fn library_version() -> (u8, u8, u8) {
    let v = unsafe { sys::onii_net_version() };
    ((v >> 16) as u8, (v >> 8) as u8, v as u8)
}

/// Whether the installed library is new enough for this wrapper; on `Err`, the installed version.
pub fn check_version() -> std::result::Result<(), (u8, u8, u8)> {
    if unsafe { sys::onii_net_version() } >= REQUIRED_VERSION {
        Ok(())
    } else {
        Err(library_version())
    }
}

/// The message a program shows instead of starting when the installed library is too old (tracker #1035, 7.4),
/// or None when it is new enough.
pub fn library_problem(program: &str) -> Option<String> {
    check_version().err().map(|(a, b, c)| {
        format!(
            "{program} needs the Onii Rainbow network library {}.{} or newer, and {a}.{b}.{c} is installed. Update Onii Rainbow libraries.",
            REQUIRED_VERSION >> 16,
            (REQUIRED_VERSION >> 8) & 0xff
        )
    })
}

/// What went wrong with a share.
#[derive(Debug)]
#[non_exhaustive]
pub enum Error {
    /// The file or folder is not there.
    NotFound(String),
    /// The share answered and refused the sign-in.
    SignInRefused,
    /// The share answered and refused this operation (permissions, a full disk, a locked file).
    Refused(String),
    /// The share did not answer: offline, a wrong address, or a timeout.
    Unreachable(String),
    /// Plain http was asked for without the person allowing it.
    NotEncrypted,
    /// The server's key is not one the person has accepted yet; the text holds its fingerprint.
    HostKeyUnknown(String),
    /// The server's key is not the one the person accepted; the text holds both fingerprints.
    HostKeyChanged(String),
    /// A path was not a plain path inside the share.
    BadPath(String),
    /// The share answered with something this client cannot read.
    Protocol(String),
    /// This build of the library has no such kind of share.
    Unsupported(String),
    /// A share's config was missing something or was not JSON; the text says what.
    Argument(String),
    /// The library failed inside; the call had no effect.
    Internal,
    Io(io::Error),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::NotFound(m)
            | Error::Refused(m)
            | Error::Unreachable(m)
            | Error::HostKeyUnknown(m)
            | Error::HostKeyChanged(m)
            | Error::BadPath(m)
            | Error::Protocol(m)
            | Error::Unsupported(m)
            | Error::Argument(m) => f.write_str(m),
            Error::SignInRefused => f.write_str("the share refused the sign-in"),
            Error::NotEncrypted => {
                f.write_str("the share's address is not encrypted (http); use https, or allow unencrypted for this share")
            }
            Error::Internal => f.write_str("the network library failed"),
            Error::Io(e) => write!(f, "{e}"),
        }
    }
}

impl std::error::Error for Error {}

impl From<io::Error> for Error {
    fn from(e: io::Error) -> Self {
        Error::Io(e)
    }
}

impl From<Error> for io::Error {
    fn from(e: Error) -> Self {
        match e {
            Error::Io(e) => e,
            Error::NotFound(_) => io::Error::new(io::ErrorKind::NotFound, e),
            Error::SignInRefused | Error::Refused(_) => io::Error::new(io::ErrorKind::PermissionDenied, e),
            Error::Unreachable(_) => io::Error::new(io::ErrorKind::TimedOut, e),
            other => io::Error::other(other),
        }
    }
}

pub type Result<T> = std::result::Result<T, Error>;

fn error(code: i64, message: String) -> Error {
    match code as i32 {
        sys::ONII_NET_ERR_NOT_FOUND => Error::NotFound(message),
        sys::ONII_NET_ERR_SIGN_IN => Error::SignInRefused,
        sys::ONII_NET_ERR_REFUSED => Error::Refused(message),
        sys::ONII_NET_ERR_UNREACHABLE => Error::Unreachable(message),
        sys::ONII_NET_ERR_NOT_ENCRYPTED => Error::NotEncrypted,
        sys::ONII_NET_ERR_HOST_KEY_UNKNOWN => Error::HostKeyUnknown(message),
        sys::ONII_NET_ERR_HOST_KEY_CHANGED => Error::HostKeyChanged(message),
        sys::ONII_NET_ERR_BAD_PATH => Error::BadPath(message),
        sys::ONII_NET_ERR_UNSUPPORTED => Error::Unsupported(message),
        sys::ONII_NET_ERR_ARGUMENT => Error::Argument(message),
        sys::ONII_NET_ERR_INTERNAL => Error::Internal,
        sys::ONII_NET_ERR_IO => Error::Io(io::Error::other(message)),
        _ => Error::Protocol(message),
    }
}

/// A checked path inside a share: `""` is its root.
#[derive(Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct RemotePath(String);

impl RemotePath {
    /// The share's root.
    pub fn root() -> RemotePath {
        RemotePath(String::new())
    }

    /// [`path`] when it is a plain path inside the share. A leading or trailing `/` is allowed and dropped.
    pub fn new(path: &str) -> Result<RemotePath> {
        let trimmed = path.trim_matches('/');
        if trimmed.is_empty() {
            return Ok(RemotePath::root());
        }
        let bad = trimmed.contains('\\') || trimmed.contains('\0') || trimmed.split('/').any(|s| s.is_empty() || s == "." || s == "..");
        if bad {
            return Err(Error::BadPath(format!("{path} is not a path inside the share")));
        }
        Ok(RemotePath(trimmed.to_string()))
    }

    /// This path with one more segment, which must be a plain name.
    pub fn join(&self, name: &str) -> Result<RemotePath> {
        if name.is_empty() || name.contains('/') {
            return Err(Error::BadPath(format!("{name} is not a path inside the share")));
        }
        RemotePath::new(&if self.0.is_empty() { name.to_string() } else { format!("{}/{name}", self.0) })
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub fn is_root(&self) -> bool {
        self.0.is_empty()
    }

    /// The folder this path is in, or None for the root.
    pub fn parent(&self) -> Option<RemotePath> {
        if self.0.is_empty() {
            return None;
        }
        Some(RemotePath(self.0.rsplit_once('/').map(|(p, _)| p.to_string()).unwrap_or_default()))
    }

    /// The last segment, or `""` for the root.
    pub fn name(&self) -> &str {
        self.0.rsplit('/').next().unwrap_or("")
    }

    /// Each segment in order.
    pub fn segments(&self) -> impl Iterator<Item = &str> {
        self.0.split('/').filter(|s| !s.is_empty())
    }

    fn c(&self) -> CString {
        CString::new(self.0.as_str()).expect("a checked path has no NUL")
    }
}

impl fmt::Display for RemotePath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "/{}", self.0)
    }
}

impl fmt::Debug for RemotePath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "RemotePath({:?})", self.0)
    }
}

/// One file or folder in a share.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Entry {
    pub name: String,
    pub is_dir: bool,
    /// 0 for a folder.
    pub size: u64,
    /// The modification time, in ms since the Unix epoch; 0 when the share does not say.
    pub mtime_ms: i64,
}

impl Entry {
    pub fn new(name: impl Into<String>, is_dir: bool, size: u64, mtime_ms: i64) -> Entry {
        Entry { name: name.into(), is_dir, size, mtime_ms }
    }

    fn from_json(v: &Value) -> Option<Entry> {
        Some(Entry::new(v.get("name")?.as_str()?, v.get("is_dir")?.as_bool()?, v.get("size")?.as_u64()?, v.get("mtime_ms")?.as_i64()?))
    }
}

/// Whether [`name`] is a file [`Remote::write_from`] is still writing.
pub fn is_temporary(name: &str) -> bool {
    name.starts_with('.') && name.ends_with(".part")
}

/// A share: the same operations whatever is behind it.
pub trait Remote: Send + Sync {
    /// The entries of folder [`dir`].
    fn list(&self, dir: &RemotePath) -> Result<Vec<Entry>>;
    /// [`path`]'s entry, or None when it is not there.
    fn stat(&self, path: &RemotePath) -> Result<Option<Entry>>;
    /// Copies [`path`]'s contents into [`sink`]; returns the bytes copied.
    fn read_into(&self, path: &RemotePath, sink: &mut dyn Write) -> Result<u64>;
    /// Up to [`len`] bytes of [`path`] from [`offset`]; fewer at the end of the file.
    fn read_range(&self, path: &RemotePath, offset: u64, len: u64) -> Result<Vec<u8>>;
    /// Writes [`path`] from [`source`]; the file appears in one step when complete.
    fn write_from(&self, path: &RemotePath, source: &mut dyn Read) -> Result<u64>;
    /// Renames [`from`] to [`to`].
    fn rename(&self, from: &RemotePath, to: &RemotePath) -> Result<()>;
    /// Removes one file.
    fn remove(&self, path: &RemotePath) -> Result<()>;
    /// Makes [`dir`] and the folders above it; nothing for those already there.
    fn make_dirs(&self, dir: &RemotePath) -> Result<()>;

    /// [`path`]'s whole contents.
    fn read(&self, path: &RemotePath) -> Result<Vec<u8>> {
        let mut out = Vec::new();
        self.read_into(path, &mut out)?;
        Ok(out)
    }

    /// Writes [`bytes`] to [`path`] in one step ([`Remote::write_from`]).
    fn write(&self, path: &RemotePath, bytes: &[u8]) -> Result<()> {
        self.write_from(path, &mut &bytes[..]).map(|_| ())
    }
}

/// A share the library opened.
pub struct Share(NonNull<sys::OniiNetRemote>);

// The library serializes what a share needs; every call takes it by const pointer.
unsafe impl Send for Share {}
unsafe impl Sync for Share {}

fn read_buffer(mut call: impl FnMut(*mut u8, usize) -> i64) -> std::result::Result<Vec<u8>, i64> {
    let n = call(null_mut(), 0);
    if n < 0 {
        return Err(n);
    }
    let mut out = vec![0u8; n as usize];
    let m = call(out.as_mut_ptr(), out.len());
    if m < 0 {
        return Err(m);
    }
    out.truncate(m as usize);
    Ok(out)
}

impl Share {
    /// Opens a share from its config: a JSON object whose `kind` is `local`, `webdav`, `sftp`, `s3` or `smb`,
    /// with that backend's fields (times as `timeout_ms`). The person's sign-in goes in it; the library keeps it
    /// only while the share is open.
    pub fn open(config: &Value) -> Result<Share> {
        let config = CString::new(config.to_string()).map_err(|_| Error::Protocol("a config with a NUL".into()))?;
        let mut out = null_mut();
        let mut message = vec![0u8; 512];
        let rc = unsafe { sys::onii_net_remote_open(config.as_ptr(), &mut out, message.as_mut_ptr(), message.len()) };
        if rc != sys::ONII_NET_OK {
            let end = message.iter().position(|&b| b == 0).unwrap_or(message.len());
            return Err(error(i64::from(rc), String::from_utf8_lossy(&message[..end]).into_owned()));
        }
        NonNull::new(out).map(Share).ok_or(Error::Internal)
    }

    /// A folder on this computer, as a share.
    pub fn local(root: impl AsRef<Path>) -> Result<Share> {
        Share::open(&json!({ "kind": "local", "root": root.as_ref() }))
    }

    fn fail(&self, code: i64) -> Error {
        let message = read_buffer(|o, n| unsafe { sys::onii_net_remote_error(self.0.as_ptr(), o, n) }).unwrap_or_default();
        error(code, String::from_utf8_lossy(&message).into_owned())
    }

    fn json(&self, call: impl FnMut(*mut u8, usize) -> i64) -> Result<Value> {
        let bytes = read_buffer(call).map_err(|c| self.fail(c))?;
        serde_json::from_slice(&bytes).map_err(|e| Error::Protocol(e.to_string()))
    }

    fn done(&self, rc: i32) -> Result<()> {
        if rc == sys::ONII_NET_OK {
            Ok(())
        } else {
            Err(self.fail(i64::from(rc)))
        }
    }
}

impl Drop for Share {
    fn drop(&mut self) {
        unsafe { sys::onii_net_remote_free(self.0.as_ptr()) }
    }
}

struct SinkCtx<'a> {
    sink: &'a mut dyn Write,
    failed: Option<io::Error>,
}

unsafe extern "C" fn to_sink(ctx: *mut c_void, data: *const u8, len: usize) -> i32 {
    let ctx = &mut *(ctx as *mut SinkCtx);
    match ctx.sink.write_all(std::slice::from_raw_parts(data, len)) {
        Ok(()) => 0,
        Err(e) => {
            ctx.failed = Some(e);
            1
        }
    }
}

struct SourceCtx<'a> {
    source: &'a mut dyn Read,
    failed: Option<io::Error>,
}

unsafe extern "C" fn from_source(ctx: *mut c_void, buf: *mut u8, cap: usize) -> i64 {
    let ctx = &mut *(ctx as *mut SourceCtx);
    match ctx.source.read(std::slice::from_raw_parts_mut(buf, cap)) {
        Ok(n) => n as i64,
        Err(e) => {
            ctx.failed = Some(e);
            -1
        }
    }
}

impl Remote for Share {
    fn list(&self, dir: &RemotePath) -> Result<Vec<Entry>> {
        let dir = dir.c();
        let v = self.json(|o, n| unsafe { sys::onii_net_remote_list(self.0.as_ptr(), dir.as_ptr(), o, n) })?;
        let items = v.as_array().ok_or_else(|| Error::Protocol("a listing that is not a list".into()))?;
        items.iter().map(|e| Entry::from_json(e).ok_or_else(|| Error::Protocol("an entry the library wrote wrongly".into()))).collect()
    }

    fn stat(&self, path: &RemotePath) -> Result<Option<Entry>> {
        let path = path.c();
        let v = self.json(|o, n| unsafe { sys::onii_net_remote_stat(self.0.as_ptr(), path.as_ptr(), o, n) })?;
        if v.is_null() {
            return Ok(None);
        }
        Entry::from_json(&v).map(Some).ok_or_else(|| Error::Protocol("an entry the library wrote wrongly".into()))
    }

    fn read_into(&self, path: &RemotePath, sink: &mut dyn Write) -> Result<u64> {
        let path = path.c();
        let mut ctx = SinkCtx { sink, failed: None };
        let n = unsafe {
            sys::onii_net_remote_read_into(self.0.as_ptr(), path.as_ptr(), Some(to_sink), &mut ctx as *mut SinkCtx as *mut c_void)
        };
        if let Some(e) = ctx.failed {
            return Err(Error::Io(e));
        }
        if n < 0 {
            Err(self.fail(n))
        } else {
            Ok(n as u64)
        }
    }

    fn read_range(&self, path: &RemotePath, offset: u64, len: u64) -> Result<Vec<u8>> {
        let path = path.c();
        let mut out = vec![0u8; usize::try_from(len).map_err(|_| Error::Protocol("a range too long for this computer".into()))?];
        let n = unsafe { sys::onii_net_remote_read_range(self.0.as_ptr(), path.as_ptr(), offset, len, out.as_mut_ptr()) };
        if n < 0 {
            return Err(self.fail(n));
        }
        out.truncate(n as usize);
        Ok(out)
    }

    fn write_from(&self, path: &RemotePath, source: &mut dyn Read) -> Result<u64> {
        let path = path.c();
        let mut ctx = SourceCtx { source, failed: None };
        let n = unsafe {
            sys::onii_net_remote_write_from(self.0.as_ptr(), path.as_ptr(), Some(from_source), &mut ctx as *mut SourceCtx as *mut c_void)
        };
        if let Some(e) = ctx.failed {
            return Err(Error::Io(e));
        }
        if n < 0 {
            Err(self.fail(n))
        } else {
            Ok(n as u64)
        }
    }

    fn rename(&self, from: &RemotePath, to: &RemotePath) -> Result<()> {
        let (from, to) = (from.c(), to.c());
        self.done(unsafe { sys::onii_net_remote_rename(self.0.as_ptr(), from.as_ptr(), to.as_ptr()) })
    }

    fn remove(&self, path: &RemotePath) -> Result<()> {
        let path = path.c();
        self.done(unsafe { sys::onii_net_remote_remove(self.0.as_ptr(), path.as_ptr()) })
    }

    fn make_dirs(&self, dir: &RemotePath) -> Result<()> {
        let dir = dir.c();
        self.done(unsafe { sys::onii_net_remote_make_dirs(self.0.as_ptr(), dir.as_ptr()) })
    }
}

/// The local Tailscale node (net-tailscale's shapes).
pub mod tailscale {
    use super::*;

    /// One node of the tailnet.
    #[derive(Debug, Clone, PartialEq, Eq)]
    pub struct Peer {
        pub host_name: String,
        /// The MagicDNS name, without its final dot.
        pub dns_name: String,
        pub os: String,
        /// Its Tailscale addresses, IPv4 first, then IPv6.
        pub addresses: Vec<String>,
        pub online: bool,
    }

    /// The tailnet as this computer's node sees it.
    #[derive(Debug, Clone, PartialEq, Eq)]
    pub enum Tailnet {
        /// No tailscaled here.
        Absent,
        /// tailscaled runs; `state` is its `BackendState`.
        Present { state: String, me: Option<Peer>, peers: Vec<Peer> },
    }

    impl Tailnet {
        pub fn running(&self) -> bool {
            matches!(self, Tailnet::Present { state, .. } if state == "Running")
        }
    }

    fn peer(v: &Value) -> Option<Peer> {
        Some(Peer {
            host_name: v.get("host_name")?.as_str()?.to_owned(),
            dns_name: v.get("dns_name")?.as_str()?.to_owned(),
            os: v.get("os")?.as_str()?.to_owned(),
            addresses: v.get("addresses")?.as_array()?.iter().filter_map(|a| a.as_str().map(str::to_owned)).collect(),
            online: v.get("online")?.as_bool()?,
        })
    }

    /// The local node's view of the tailnet.
    pub fn status() -> Result<Tailnet> {
        let bytes = read_buffer(|o, n| unsafe { sys::onii_net_tailscale_status(o, n) })
            .map_err(|c| error(c, "couldn't read the local Tailscale node".into()))?;
        let v: Value = serde_json::from_slice(&bytes).map_err(|e| Error::Protocol(e.to_string()))?;
        if v.get("present").and_then(Value::as_bool) != Some(true) {
            return Ok(Tailnet::Absent);
        }
        Ok(Tailnet::Present {
            state: v.get("state").and_then(Value::as_str).unwrap_or_default().to_owned(),
            me: v.get("me").and_then(peer),
            peers: v.get("peers").and_then(Value::as_array).map(|p| p.iter().filter_map(peer).collect()).unwrap_or_default(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_is_new_enough() {
        assert_eq!(check_version(), Ok(()));
        assert!(library_problem("Test").is_none());
    }

    #[test]
    fn a_local_share_through_the_library() {
        let dir = std::env::temp_dir().join(format!("onii-net-rs-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let share = Share::local(&dir).unwrap();
        let p = |s: &str| RemotePath::new(s).unwrap();
        share.make_dirs(&p("a/b")).unwrap();
        share.write(&p("a/b/f.txt"), b"hello share").unwrap();
        let list = share.list(&p("a/b")).unwrap();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].name, "f.txt");
        assert_eq!(list[0].size, 11);
        assert_eq!(share.read(&p("a/b/f.txt")).unwrap(), b"hello share");
        assert_eq!(share.read_range(&p("a/b/f.txt"), 6, 100).unwrap(), b"share");
        share.rename(&p("a/b/f.txt"), &p("a/g.txt")).unwrap();
        assert!(share.stat(&p("a/b/f.txt")).unwrap().is_none());
        assert!(share.stat(&p("a/g.txt")).unwrap().is_some_and(|e| !e.is_dir));
        share.remove(&p("a/g.txt")).unwrap();
        assert!(matches!(share.read(&p("a/g.txt")), Err(Error::NotFound(_))));
        assert!(RemotePath::new("../out").is_err());
        drop(share);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_config_the_library_refuses_says_why() {
        match Share::open(&json!({ "kind": "webdav" })) {
            Err(Error::Argument(m)) => assert!(m.contains("url"), "{m}"),
            Err(e) => panic!("unexpected error: {e:?}"),
            Ok(_) => panic!("a WebDAV share without an address opened"),
        }
        assert!(matches!(Share::open(&json!({ "kind": "gopher" })), Err(Error::Unsupported(_))));
    }

    #[test]
    fn tailscale_status_reads() {
        let _ = tailscale::status().unwrap();
    }
}
