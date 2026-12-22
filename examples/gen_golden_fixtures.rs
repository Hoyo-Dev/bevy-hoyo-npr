//! Regenerates the deterministic synthetic golden fixture in
//! `assets/fixtures/golden/` (static character plus the FND-05 rigged/morph
//! `rigged_morph.gltf` + `rigged_morph.bin`). Run with:
//!
//! ```powershell
//! cargo run --example gen_golden_fixtures
//! ```

#[path = "../tests/common/golden_gen/mod.rs"]
mod golden_gen;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let root = golden_gen::golden_root();
    golden_gen::write_all_to(&root)?;
    let files = golden_gen::generate_all();
    let total_bytes: usize = files.values().map(Vec::len).sum();
    println!(
        "wrote {} files ({} bytes) to {}",
        files.len(),
        total_bytes,
        root.display()
    );
    Ok(())
}
