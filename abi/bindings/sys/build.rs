//! Links the shared library libonii-net (mytop-project/tracker#1035, 7.2), never a static copy.
//!
//! The library comes from the system (the libonii-net package installs it with its development link
//! libonii-net.so), or from the folder named by ONII_NET_LIB_DIR, laid out the same way. On Windows it is
//! onii_net.dll with its import library, and on Android libonii_net.so.
fn main() {
    println!("cargo:rerun-if-env-changed=ONII_NET_LIB_DIR");
    if let Ok(dir) = std::env::var("ONII_NET_LIB_DIR") {
        println!("cargo:rustc-link-search=native={dir}");
    }
    match std::env::var("CARGO_CFG_TARGET_OS").unwrap_or_default().as_str() {
        "windows" => println!("cargo:rustc-link-lib=dylib=onii_net.dll"),
        "android" => println!("cargo:rustc-link-lib=dylib=onii_net"),
        _ => println!("cargo:rustc-link-lib=dylib=onii-net"),
    }
}
