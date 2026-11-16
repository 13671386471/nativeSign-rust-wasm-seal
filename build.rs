use std::{env, fs, path::Path, path::PathBuf};

fn main() {
    println!("cargo:rerun-if-changed=certs/trust");
    let manifest = env::var("CARGO_MANIFEST_DIR").unwrap();
    let dir = Path::new(&manifest).join("certs").join("trust");

    let mut files: Vec<PathBuf> = Vec::new();
    if let Ok(rd) = fs::read_dir(&dir) {
        for e in rd.flatten() {
            let p = e.path();
            if !p.is_file() {
                continue;
            }
            if let Some(ext) = p.extension().and_then(|s| s.to_str()) {
                let e = ext.to_ascii_lowercase();
                if matches!(e.as_str(), "cer" | "crt" | "der" | "pem") {
                    files.push(p);
                }
            }
        }
    }
    files.sort();

    let mut code = String::from("static EMBEDDED_ANCHORS: &[(&str, &[u8])] = &[\n");
    for p in &files {
        let name = p.file_name().unwrap().to_string_lossy().replace('"', "");
        let path = p.to_string_lossy().replace('\\', "/").replace('"', "");
        code.push_str(&format!("    (\"{}\", include_bytes!(\"{}\")),\n", name, path));
    }
    code.push_str("];\n");

    let out = Path::new(&env::var("OUT_DIR").unwrap()).join("trust_anchors.rs");
    fs::write(out, code).unwrap();
}
