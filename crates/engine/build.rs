include!("built.rs");

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=built.rs");
    let [y, m, d] = built();
    let month = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"][m as usize - 1];
    println!("cargo:rustc-env=OPENLTO_BUILT_ON={month} {d}, {y}");
}
