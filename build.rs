//! Compiles p2f-lib (the C protocol library, a git submodule) into the binary.
//! The source list and flags follow the desktop build in p2f-lib/Makefile.

use std::fs;
use std::path::Path;

const LIB: &str = "p2f-lib";

fn main() {
    let mbedtls = format!("{LIB}/third_party/mbedtls");
    let cjson = format!("{LIB}/third_party/cJSON");
    println!("cargo:rerun-if-changed={LIB}/src");
    println!("cargo:rerun-if-changed={LIB}/include");
    println!("cargo:rerun-if-changed={LIB}/third_party");
    println!("cargo:rerun-if-changed={LIB}/VERSION");

    for needed in
        [format!("{LIB}/include/p2f.h"), format!("{mbedtls}/library/ssl_tls.c"), format!("{cjson}/cJSON.c")]
    {
        if !Path::new(&needed).exists() {
            println!("cargo:warning={needed} is missing. Run scripts/fetch_deps.sh first.");
            std::process::exit(1);
        }
    }

    let version = fs::read_to_string(format!("{LIB}/VERSION")).expect("p2f-lib/VERSION");
    let mut build = cc::Build::new();
    build
        .includes([
            format!("{LIB}/include"),
            format!("{LIB}/src"),
            format!("{mbedtls}/include"),
            cjson.clone(),
        ])
        .define("MBEDTLS_CONFIG_FILE", "\"p2f_mbedtls_config.h\"")
        .define("P2F_VERSION", format!("\"{}\"", version.trim()).as_str())
        // The crypto is far too slow without optimization, also in dev builds.
        .opt_level(2)
        .warnings(false)
        .files(c_files(&format!("{LIB}/src")))
        .file(format!("{LIB}/src/platform/posix.c"))
        .file(format!("{cjson}/cJSON.c"))
        .files(c_files(&format!("{mbedtls}/library")))
        .compile("p2f");
}

/// The .c files directly in `dir`, in a stable order.
fn c_files(dir: &str) -> Vec<String> {
    let mut files: Vec<String> = fs::read_dir(dir)
        .unwrap_or_else(|e| panic!("cannot read {dir}: {e}"))
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "c"))
        .map(|path| path.to_str().unwrap().to_owned())
        .collect();
    files.sort();
    files
}
