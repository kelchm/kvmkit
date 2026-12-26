use std::env;
use std::fs;
use std::path::{Path, PathBuf};

fn copy_dir_recursive(src: &Path, dst: &Path) -> std::io::Result<()> {
    fs::create_dir_all(dst)?;
    let mut entries: Vec<_> = fs::read_dir(src)?.collect::<Result<_, _>>()?;
    entries.sort_by_key(|e| e.file_name());
    for entry in entries {
        let path = entry.path();
        let file_type = entry.file_type()?;
        let target = dst.join(entry.file_name());
        if file_type.is_dir() {
            copy_dir_recursive(&path, &target)?;
        } else if file_type.is_file() {
            fs::copy(&path, &target)?;
        }
    }
    Ok(())
}

fn emit_rerun_recursive(dir: &Path) {
    println!("cargo:rerun-if-changed={}", dir.display());
    if let Ok(entries) = fs::read_dir(dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                emit_rerun_recursive(&path);
            } else {
                println!("cargo:rerun-if-changed={}", path.display());
            }
        }
    }
}

fn main() {
    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));
    let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR"));
    let web_dist = manifest_dir.join("../../../web/dist");
    let staged = out_dir.join("webui");

    println!("cargo:rerun-if-changed={}", web_dist.display());
    println!(
        "cargo:rerun-if-changed={}",
        web_dist.join("index.html").display()
    );

    if staged.exists() {
        let _ = fs::remove_dir_all(&staged);
    }
    fs::create_dir_all(&staged).expect("create staged webui dir");

    if web_dist.join("index.html").is_file() {
        emit_rerun_recursive(&web_dist);
        copy_dir_recursive(&web_dist, &staged).expect("copy web/dist into OUT_DIR/webui");
    } else {
        fs::write(
            staged.join("index.html"),
            r#"<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>kvmkit</title>
</head>
<body>
<main>
<h1>kvmkit</h1>
<p>Web console assets have not been built into this binary yet. Build <code>web/</code> with <code>pnpm build</code> and rebuild <code>kvmkitd</code>.</p>
</main>
</body>
</html>
"#,
        )
        .expect("write placeholder index.html");
    }
}
