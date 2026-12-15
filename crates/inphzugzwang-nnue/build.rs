//! Joins the bundled network, which is kept in two parts because GitHub refuses files
//! over 100 MB, into one file in `OUT_DIR` for `include_bytes!`.

use std::{env, fs, path::Path};

const NAME: &str = "nn-f12a5c2e781c.nnue";
const SIZE: u64 = 138_360_528;

fn main() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("net");
    let out = Path::new(&env::var("OUT_DIR").expect("OUT_DIR is set")).join(NAME);
    let mut joined = Vec::with_capacity(SIZE as usize);
    for part in 0..2 {
        let path = dir.join(format!("{NAME}.part{part}"));
        println!("cargo:rerun-if-changed={}", path.display());
        let bytes = fs::read(&path).unwrap_or_else(|error| {
            panic!("cannot read {}: {error}", path.display());
        });
        joined.extend_from_slice(&bytes);
    }
    assert_eq!(
        joined.len() as u64,
        SIZE,
        "the parts of {NAME} do not add up to the whole network"
    );
    // Rewriting an unchanged file would rebuild everything that includes it.
    if fs::read(&out).ok().as_deref() != Some(&joined[..]) {
        fs::write(&out, &joined).expect("write the joined network");
    }
}
