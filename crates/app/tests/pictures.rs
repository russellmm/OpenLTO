//! The second OpenLTO, which makes previews without administrator rights.
#![cfg(windows)]

use openlto_service::pictures;
use std::path::Path;

#[test]
fn another_process_makes_the_picture() {
    let program = Path::new(env!("CARGO_BIN_EXE_openlto-window"));
    let picture = Path::new(env!("CARGO_MANIFEST_DIR")).join("icons/icon.png");
    let made = pictures::make_elsewhere(program, &picture).unwrap().expect("a picture");
    assert!(made.len() > 500 && made.starts_with(&[0xFF, 0xD8]));
    // Whether this test has them or not, the other one doesn't.
    assert!(!pictures::is_raised_elsewhere(program).unwrap());
    // Something that isn't a picture has none, and doesn't bring it down.
    assert!(pictures::make_elsewhere(program, &Path::new(env!("CARGO_MANIFEST_DIR")).join("Cargo.toml")).unwrap().is_none());
}
