use std::path::Path;
use std::{env, fs};

fn main() {
    let root = env::var("CARGO_MANIFEST_DIR").unwrap();
    let bundles = Path::new(&root).join("../../dist/plugins");
    println!("cargo:rerun-if-changed={}", bundles.display());
    let mut files: Vec<_> = fs::read_dir(&bundles)
        .unwrap_or_else(|_| panic!("dist/plugins is missing, run `pnpm install` and `pnpm run bundle` in plugins/"))
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.extension().is_some_and(|extension| extension == "js"))
        .collect();
    files.sort();
    let mut out = String::from("static BUILTIN: &[(&str, &str)] = &[\n");
    for path in files {
        println!("cargo:rerun-if-changed={}", path.display());
        let path = fs::canonicalize(&path).unwrap();
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        out.push_str(&format!(
            "    ({name:?}, include_str!({:?})),\n",
            path.to_string_lossy()
        ));
    }
    out.push_str("];\n");
    fs::write(Path::new(&env::var("OUT_DIR").unwrap()).join("builtin.rs"), out).unwrap();

    // Strip blank lines, indentation, and full-line comments from prelude.js to shrink binary size & JS parse time.
    let prelude_path = Path::new(&root).join("src/bridge/prelude.js");
    println!("cargo:rerun-if-changed={}", prelude_path.display());
    let prelude_src = fs::read_to_string(&prelude_path).expect("read src/bridge/prelude.js");
    let mut prelude_min = String::with_capacity(prelude_src.len());
    for line in prelude_src.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with("//") {
            continue;
        }
        prelude_min.push_str(trimmed);
        prelude_min.push('\n');
    }
    fs::write(
        Path::new(&env::var("OUT_DIR").unwrap()).join("prelude.min.js"),
        prelude_min,
    )
    .unwrap();

    let git = Path::new(&root).join("../../.git");
    for path in ["HEAD", "refs/heads", "packed-refs"] {
        println!("cargo:rerun-if-changed={}", git.join(path).display());
    }
    let hash = std::process::Command::new("git")
        .args(["rev-parse", "HEAD"])
        .current_dir(&root)
        .output()
        .ok()
        .filter(|output| output.status.success())
        .map(|output| String::from_utf8_lossy(&output.stdout).trim().to_owned())
        .unwrap_or_default();
    println!("cargo:rustc-env=KITTYCORD_GIT_HASH={hash}");
    println!(
        "cargo:rustc-env=KITTYCORD_SOURCE_DIR={}",
        Path::new(&root).ancestors().nth(2).unwrap().display()
    );
    println!("cargo:rerun-if-env-changed=PHOENIX_VERSION");
    let version = env::var("PHOENIX_VERSION")
        .ok()
        .filter(|version| !version.is_empty())
        .or_else(|| {
            std::process::Command::new("git")
                .args([
                    "log",
                    "-1",
                    "--no-show-signature",
                    "--format=%cd-%h",
                    "--date=format-local:%Y.%m.%d.%H%M",
                ])
                .env("TZ", "UTC0")
                .current_dir(&root)
                .output()
                .ok()
                .filter(|output| output.status.success())
                .and_then(|output| String::from_utf8(output.stdout).ok())
                .map(|version| version.trim().to_owned())
                .filter(|version| !version.is_empty())
        })
        .unwrap_or_else(|| "0".to_owned());
    println!("cargo:rustc-env=PHOENIX_VERSION={version}");
}
