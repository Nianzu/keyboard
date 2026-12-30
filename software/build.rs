//! AI GENERATED
//! Build script: the linker setup (memory.x, link scripts, flip-link), the Vial layout and the
//! lighting config.
//!
//! * `memory.x` is copied into the output directory so the linker always finds it.
//! * `vial.json` -> `$OUT_DIR/config_generated.rs` (xz-compressed, as Vial expects).
//! * `lighting.toml` + `keyboard.toml` -> `$OUT_DIR/lighting_config.rs` (`LIGHTING`, used by
//!   src/led_task.rs). Written with Claude (AI-assisted), per the keybo AI policy.

use const_gen::*;
use std::path::{Path, PathBuf};
use std::{env, fs};

fn main() {
    println!("cargo:rerun-if-changed=vial.json");
    println!("cargo:rerun-if-changed=keyboard.toml");
    println!("cargo:rerun-if-changed=lighting.toml");
    println!("cargo:rerun-if-changed=memory.x");

    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    generate_vial_config(&out);
    generate_lighting_config(&out);

    // `memory.x` on the linker search path
    fs::write(out.join("memory.x"), include_bytes!("memory.x")).unwrap();
    println!("cargo:rustc-link-search={}", out.display());

    // `--nmagic` is required if memory section addresses are not aligned to 0x10000,
    // for example the FLASH and RAM sections in `memory.x`.
    // See https://github.com/rust-embedded/cortex-m-quickstart/pull/95
    println!("cargo:rustc-link-arg=--nmagic");
    // The linker script from cortex-m-rt, and defmt's (RMK's generated `main` links defmt-rtt).
    println!("cargo:rustc-link-arg=-Tlink.x");
    println!("cargo:rustc-link-arg=-Tdefmt.x");
    // flip-link: stack overflow check, https://github.com/knurling-rs/flip-link
    println!("cargo:rustc-linker=flip-link");
}

/// Written with Claude (AI-assisted), per the keybo AI policy.
fn generate_lighting_config(out: &Path) {
    let keyboard = fs::read_to_string("keyboard.toml").expect("Cannot read keyboard.toml");
    let lighting = fs::read_to_string("lighting.toml").expect("Cannot read lighting.toml");
    let config = match keybo_lighting::config::build(&keyboard, &lighting) {
        Ok(config) => config,
        Err(error) => panic!("\n\n{error}\n\n"),
    };
    fs::write(out.join("lighting_config.rs"), keybo_lighting::config::to_rust(config)).unwrap();
}

fn generate_vial_config(out: &Path) {
    let content = fs::read_to_string("vial.json").expect("Cannot read vial.json");
    let vial_json = json::stringify(json::parse(&content).expect("vial.json is not valid JSON"));
    let mut compressed: Vec<u8> = Vec::new();
    lzma_rs::xz_compress(&mut vial_json.as_bytes(), &mut compressed).unwrap();

    let keyboard_id: Vec<u8> = vec![0xB9, 0xBC, 0x09, 0xB2, 0x9D, 0x37, 0x4C, 0xEA];
    let const_declarations = [
        const_declaration!(pub VIAL_KEYBOARD_DEF = compressed),
        const_declaration!(pub VIAL_KEYBOARD_ID = keyboard_id),
    ]
    .join("\n");
    fs::write(out.join("config_generated.rs"), const_declarations).unwrap();
}
