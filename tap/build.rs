fn main() {
    let dir = std::env::var("CARGO_MANIFEST_DIR").unwrap();
    println!("cargo:rustc-cdylib-link-arg=/DEF:{dir}\\exports.def");
    println!("cargo:rerun-if-changed=exports.def");
}
