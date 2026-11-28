// Passes the linker script and --emit-relocs (needed by elf2le to generate LE fixups).
fn main() {
    let dir = std::env::var("CARGO_MANIFEST_DIR").unwrap().replace('\\', "/");
    println!("cargo:rustc-link-arg=-T{dir}/link.ld");
    println!("cargo:rustc-link-arg=--emit-relocs");
    println!("cargo:rustc-link-arg=--no-pie");
    println!("cargo:rustc-link-arg=-Map={dir}/target/ascent.map");
    println!("cargo:rerun-if-changed=link.ld");
    println!("cargo:rerun-if-changed=build.rs");
}
