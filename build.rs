use std::process::Command;

/// What the binary is built from: the sources of this package and of the workspace
/// crates it links, the manifests that choose its dependencies, and every file a source
/// embeds with `include_str!` or `include_bytes!`. Cargo runs this script again when one
/// of them changed, so the build time `satz` prints is the time of the build that made
/// the binary, never the time of an earlier one. A source that embeds a file this list
/// does not cover fails `the_build_time_follows_everything_the_binary_is_built_from`.
const BUILT_FROM: &[&str] = &[
    "build.rs",
    "Cargo.toml",
    "Cargo.lock",
    "src",
    "crates",
    "README.md",
    "docs/language.md",
    "docs/llms.md",
    "docs/mcp.md",
    "presets/README.md",
    "presets/attach-points.yaml",
    "presets/import-config.yaml",
    "presets/interface-lookups.yaml",
    "presets/managed-constraint-parameters.txt",
    "assets/fonts",
    "scripts/check-names-allow.txt",
];

fn main() {
    let output = Command::new("date").arg("+%Y-%m-%d %H:%M:%S").output().ok();
    let date = output.and_then(|o| String::from_utf8(o.stdout).ok())
                     .unwrap_or_else(|| "unknown-date".to_string());
    println!("cargo:rustc-env=BUILD_DATE={}", date.trim());
    for path in BUILT_FROM {
        println!("cargo:rerun-if-changed={path}");
    }
}
