//! Compiles every font found in `assets/fonts` into the program.

use std::path::Path;

fn main() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/fonts");
    println!("cargo:rerun-if-changed={}", dir.display());

    let mut fonts: Vec<_> = std::fs::read_dir(&dir)
        .into_iter()
        .flatten()
        .filter_map(|entry| Some(entry.ok()?.path()))
        .filter(|path| {
            path.extension()
                .and_then(|e| e.to_str())
                .is_some_and(|e| ["otf", "ttf", "ttc"].contains(&e.to_ascii_lowercase().as_str()))
        })
        .collect();
    fonts.sort();

    let mut code = String::from("pub static FONTS: &[&[u8]] = &[\n");
    for path in fonts {
        let path = path.canonicalize().expect("font path");
        code.push_str(&format!("    include_bytes!({path:?}),\n"));
    }
    code.push_str("];\n");

    let out = std::env::var("OUT_DIR").expect("OUT_DIR");
    std::fs::write(Path::new(&out).join("fonts.rs"), code).expect("write fonts.rs");
}
