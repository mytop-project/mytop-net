//! Raw bindings to libonii-net's C interface, matching abi/onii-net.h (the checked-in ABI spec,
//! mytop-project/tracker#1035, 7.2). Each function's contract is the header's comment for it; the safe wrapper
//! is onii-net-rs. The abi workflow checks these names against abi/onii-net.symbols.
#![no_std]

use core::ffi::{c_char, c_void};

pub const ONII_NET_OK: i32 = 0;
pub const ONII_NET_ERR_ARGUMENT: i32 = -1;
pub const ONII_NET_ERR_NOT_FOUND: i32 = -2;
pub const ONII_NET_ERR_SIGN_IN: i32 = -3;
pub const ONII_NET_ERR_REFUSED: i32 = -4;
pub const ONII_NET_ERR_UNREACHABLE: i32 = -5;
pub const ONII_NET_ERR_NOT_ENCRYPTED: i32 = -6;
pub const ONII_NET_ERR_HOST_KEY_UNKNOWN: i32 = -7;
pub const ONII_NET_ERR_HOST_KEY_CHANGED: i32 = -8;
pub const ONII_NET_ERR_BAD_PATH: i32 = -9;
pub const ONII_NET_ERR_PROTOCOL: i32 = -10;
pub const ONII_NET_ERR_IO: i32 = -11;
pub const ONII_NET_ERR_UNSUPPORTED: i32 = -12;
pub const ONII_NET_ERR_INTERNAL: i32 = -13;

/// An open share.
#[repr(C)]
pub struct OniiNetRemote {
    _private: [u8; 0],
}

pub type OniiNetSink = Option<unsafe extern "C" fn(ctx: *mut c_void, data: *const u8, len: usize) -> i32>;
pub type OniiNetSource = Option<unsafe extern "C" fn(ctx: *mut c_void, buf: *mut u8, cap: usize) -> i64>;

extern "C" {
    pub fn onii_net_version() -> u32;
    pub fn onii_net_remote_open(config: *const c_char, out: *mut *mut OniiNetRemote, error: *mut u8, error_cap: usize) -> i32;
    pub fn onii_net_remote_free(remote: *mut OniiNetRemote);
    pub fn onii_net_remote_error(remote: *const OniiNetRemote, out: *mut u8, cap: usize) -> i64;
    pub fn onii_net_remote_list(remote: *const OniiNetRemote, dir: *const c_char, out: *mut u8, cap: usize) -> i64;
    pub fn onii_net_remote_stat(remote: *const OniiNetRemote, path: *const c_char, out: *mut u8, cap: usize) -> i64;
    pub fn onii_net_remote_read_into(remote: *const OniiNetRemote, path: *const c_char, sink: OniiNetSink, ctx: *mut c_void) -> i64;
    pub fn onii_net_remote_read_range(remote: *const OniiNetRemote, path: *const c_char, offset: u64, len: u64, out: *mut u8) -> i64;
    pub fn onii_net_remote_write_from(remote: *const OniiNetRemote, path: *const c_char, source: OniiNetSource, ctx: *mut c_void) -> i64;
    pub fn onii_net_remote_rename(remote: *const OniiNetRemote, from: *const c_char, to: *const c_char) -> i32;
    pub fn onii_net_remote_remove(remote: *const OniiNetRemote, path: *const c_char) -> i32;
    pub fn onii_net_remote_make_dirs(remote: *const OniiNetRemote, dir: *const c_char) -> i32;
    pub fn onii_net_tailscale_status(out: *mut u8, cap: usize) -> i64;
}
