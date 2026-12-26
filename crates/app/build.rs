include!("../engine/built.rs");

fn main() {
    println!("cargo:rerun-if-changed=../../ui/app");
    println!("cargo:rerun-if-changed=../engine/built.rs");
    println!("cargo:rerun-if-env-changed=TAURI_CONFIG");
    // The properties of the program in Windows show the day of the build, too. Version numbers may have such an addition after a "+".
    let [y, m, d] = built();
    // Nothing else runs in here yet.
    unsafe { std::env::set_var("TAURI_CONFIG", format!(r#"{{"version":"{}+{y:04}-{m:02}-{d:02}"}}"#, env!("CARGO_PKG_VERSION"))) };
    tauri_build::build()
}
