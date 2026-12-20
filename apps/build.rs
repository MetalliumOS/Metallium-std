// Each program carries its name (-soname), as the system's own programs do.
fn main() {
    for e in std::fs::read_dir("src/bin").expect("src/bin").flatten() {
        if let Some(n) = e.file_name().to_str().and_then(|n| n.strip_suffix(".rs")) {
            println!("cargo:rustc-link-arg-bin={n}=-soname={n}");
        }
    }
    println!("cargo:rerun-if-changed=src/bin");
}
