//! Gives the UI a deeper stack than the 1 MB the linker does. A row of the feed is built tens of view levels down,
//! and unoptimized each of them takes kilobytes: a debug build ran out of the stack at the first chat shown and the
//! window stayed at "Connecting". Pages of it that nothing reaches take no memory.

fn main() {
    println!("cargo::rerun-if-changed=build.rs");
    if std::env::var("CARGO_CFG_TARGET_ARCH").as_deref() == Ok("wasm32") {
        println!("cargo::rustc-link-arg-bins=-zstack-size=8388608");
    }
}
