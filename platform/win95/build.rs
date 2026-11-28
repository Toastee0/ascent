// Linker (lld-link via rust-lld) arguments that make the PE loadable by Windows 95 OSR2.
fn main() {
    let dir = std::env::var("CARGO_MANIFEST_DIR").unwrap().replace('\\', "/");
    for a in [
        "/ENTRY:ascent_start",          // our own entry point; no C runtime
        "/SUBSYSTEM:WINDOWS,4.0",       // MajorSubsystemVersion 4 (Win95/NT4); >4 is refused by Win95
        "/OSVERSION:4.0",               // MajorOperatingSystemVersion 4
        "/NODEFAULTLIB",                // never pull in libcmt/msvcrt/kernel32.lib
        "/SAFESEH:NO",                  // no load config / SafeSEH table
        "/BASE:0x400000",               // classic EXE base
        "/FIXED:NO",                    // keep .reloc (harmless on 95, safer for tools)
        "/DYNAMICBASE:NO",              // DllCharacteristics = 0 like a 1996 binary
        "/NXCOMPAT:NO",
        "/LARGEADDRESSAWARE:NO",
        "/HIGHENTROPYVA:NO",
        "/TSAWARE:NO",                  // lld sets TERMINAL_SERVER_AWARE by default
        "/DEBUG:NONE",                  // no PDB, no debug directory (overrides rustc's /DEBUG)
        "/FILEALIGN:512",               // FileAlignment 0x200 (95 needs >= 512)
        "/MANIFEST:NO",
        "/Brepro",                      // reproducible: timestamp = content hash
        "/STACK:0x100000,0x10000",      // 1 MB reserve, 64 KB commit
    ] {
        println!("cargo:rustc-link-arg-bins={a}");
    }
    println!("cargo:rustc-link-arg-bins=/MAP:{dir}/target/ascent95.map");
    println!("cargo:rerun-if-changed=build.rs");
}
