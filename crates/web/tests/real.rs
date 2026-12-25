//! A small look at the real Hugging Face, for finding out when something changes there. Nothing is saved anywhere:
//!   cargo test -p openlto-web --test real -- --ignored --nocapture

use openlto_engine::web::{Sum, Web, SITE};
use openlto_web::Internet;

#[test]
#[ignore = "asks the real Hugging Face"]
fn the_real_one() {
    let net = Internet::new();
    let found = net.search("SmolLM2-135M", false).unwrap();
    println!("found {}: {:?}", found.len(), found.iter().take(3).map(|f| (&f.name, f.downloads, f.gated)).collect::<Vec<_>>());
    let path = format!("{SITE}HuggingFaceTB/SmolLM2-135M");
    println!("branches {:?}", net.branches(&path).unwrap());
    let l = net.list(&path, &|| false).unwrap();
    println!("{} files at {}", l.files.len(), l.commit);
    let get = |name: &str, from: u64, much: usize| {
        let f = l.files.iter().find(|f| f.path == name).unwrap();
        let mut all = vec![];
        net.read(f, from, much.min(f.size as usize), &mut all, &|_| false).unwrap();
        (f.clone(), all)
    };
    let (f, all) = get("config.json", 0, usize::MAX);
    use sha1::Digest as _;
    let sum: String = sha1::Sha1::digest([format!("blob {}\0", all.len()).as_bytes(), &all].concat()).iter().map(|b| format!("{b:02x}")).collect();
    assert_eq!(f.sum, Sum::Git(sum));
    let (f, all) = get("model.safetensors", 0, 100_000);
    println!("{} {} {:?}", f.path, f.size, f.sum);
    assert_eq!(all.len(), 100_000);
    // Two pieces that overlap say the same.
    assert_eq!(get("model.safetensors", 50_000, 100_000).1[..50_000], all[50_000..]);
    println!("a model that needs permission: {}", net.list(&format!("{SITE}meta-llama/Llama-3.1-8B"), &|| false).unwrap_err());
    println!("one that isn't there: {}", net.list(&format!("{SITE}HuggingFaceTB/nothing-like-this"), &|| false).unwrap_err());
    println!("a dataset: {:?}", net.list(&format!("{SITE}datasets/rajpurkar/squad"), &|| false).unwrap().files.iter().map(|f| (&f.path, f.size)).collect::<Vec<_>>());
    let (f, page) = net.look("https://www.rust-lang.org/", Sum::Unknown).map_or_else(|e| panic!("{e}"), |x| x);
    println!("a page: {} {} {page}", f.path, f.size);
}
