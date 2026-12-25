#![allow(clippy::disallowed_methods, reason = "build script")]
#![allow(
    clippy::disallowed_macros,
    reason = "[silent:build-script] cargo reads these lines as directives"
)]
#[path = "../scripts/version_stamp.rs"]
mod version_stamp;

fn main() {
    version_stamp::stamp();

    // Windows gives the main thread 1 MiB; the recursive front end needs the
    // 8 MiB every other platform's main thread has.
    if std::env::var("CARGO_CFG_TARGET_ENV").is_ok_and(|e| e == "msvc") {
        println!("cargo:rustc-link-arg-bins=/STACK:8388608");
    }

    let out = std::path::PathBuf::from(std::env::var("OUT_DIR").expect("cargo sets OUT_DIR"));
    std::fs::write(
        out.join("prelude_baked.bin"),
        ral_core::shell::boot::bake_prelude(),
    )
    .expect("failed to write prelude_baked.bin");
}
