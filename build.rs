#![forbid(unsafe_code)]

fn main() {
    // Native linker arguments from a dependency's build script do not
    // propagate to the final executable.
    if cfg!(feature = "vision") && std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos") {
        println!("cargo:rustc-link-arg=-Wl,-rpath,/usr/lib/swift");
        for framework in ["Translation", "NaturalLanguage", "_Translation_SwiftUI"] {
            println!("cargo:rustc-link-arg=-Wl,-weak_framework,{framework}");
        }
    }
}
