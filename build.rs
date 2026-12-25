use std::env;
use std::fs;
use std::path::PathBuf;

fn main() {
    println!("cargo:rerun-if-env-changed=OTA_FILE_VERSION");
    let version = env::var("OTA_FILE_VERSION").unwrap_or_else(|_| "1".to_string());
    let version: u32 = version
        .parse()
        .expect("OTA_FILE_VERSION must be an unsigned integer");
    let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR is set by cargo"));
    fs::write(
        out_dir.join("ota_version.rs"),
        format!("pub const OTA_FILE_VERSION: u32 = {version};\n"),
    )
    .expect("write generated OTA version");
}
