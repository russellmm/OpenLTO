fn main() {
    println!("cargo:rerun-if-changed=../../ui/app");
    tauri_build::build()
}
