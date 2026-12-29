//! What OpenLTO does before its window opens, and nothing else, for trying out the installer: see tools/check-setup.sh.
//! It writes down how it was started, in a file that's named in `say.txt` next to it.
#[cfg(windows)]
#[path = "../src/setup.rs"]
#[allow(dead_code)]
mod setup;

#[cfg(windows)]
fn main() {
    use std::io::Write as _;
    let me = std::env::current_exe().unwrap();
    let args: Vec<String> = std::env::args().skip(1).collect();
    let rights = openlto_service::admin::is_administrator();
    let mut more = String::new();
    if let Some(on) = args.iter().find_map(|a| a.strip_prefix("--at-sign-in=")) {
        more = format!(" sign-in {on}: {:?}, now {:?}", setup::at_sign_in(on == "on"), setup::at_sign_in_now());
    }
    let next = if more.is_empty() { format!("{:?}", setup::begin()) } else { String::new() };
    if let Ok(to) = std::fs::read_to_string(me.with_file_name("say.txt")) {
        let mut to = std::fs::OpenOptions::new().append(true).create(true).open(to.trim()).unwrap();
        writeln!(to, "args {args:?} administrator {rights} {next}{more}").unwrap();
    }
}

#[cfg(not(windows))]
fn main() {}
