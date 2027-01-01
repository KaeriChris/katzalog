//! Bindet die Texterkennung aus Debian ein (Paket `libtesseract-dev`).

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rustc-link-lib=dylib=tesseract");
}
