// Hands the target triple of this build to the program (std has no way to read it).
fn main() {
    println!("cargo:rustc-env=SPIKE_TARGET={}", std::env::var("TARGET").unwrap());
    println!("cargo:rerun-if-changed=build.rs");
}
