use probe_rs::config::Registry;
use std::{env, fs, io::Write, path::PathBuf};

// The full catalog is available for inspection, but only these audited targets
// can be selected by an existing LabDock operation.
const TARGETS: [&str; 4] = ["nRF54L15", "esp32c3", "esp32c6", "esp32s3"];

fn main() -> Result<(), Box<dyn std::error::Error>> {
    println!("cargo:rerun-if-changed=build.rs");
    probe_rs_espressif::register_plugin();
    let registry = Registry::from_builtin_families();
    let dir = PathBuf::from(env::var("OUT_DIR")?);
    let mut index = fs::File::create(dir.join("families.rs"))?;
    writeln!(index, "static FAMILIES: &[&[u8]] = &[")?;
    for (i, family) in registry.families().iter().enumerate() {
        family.validate()?;
        let bytes = bincode::serde::encode_to_vec(family, bincode::config::standard())?;
        fs::write(dir.join(format!("{i}.bin")), bytes)?;
        writeln!(index, "include_bytes!(\"{i}.bin\"),")?;
    }
    writeln!(index, "];")?;
    writeln!(index, "const TARGETS: &[(&str, usize)] = &[")?;
    for name in TARGETS {
        // Require upstream resolution and an unambiguous exact variant, never a prefix or alias.
        let mut matches = registry
            .families()
            .iter()
            .enumerate()
            .filter(|(_, f)| f.variants.iter().any(|c| c.name == name));
        let (i, _) = matches
            .next()
            .ok_or_else(|| format!("missing target {name}"))?;
        if matches.next().is_some() || registry.get_target_by_name(name)?.name != name {
            return Err(format!("ambiguous target {name}").into());
        }
        if name.starts_with("esp") {
            let mut ids = registry
                .families()
                .iter()
                .enumerate()
                .flat_map(|(family, f)| {
                    f.chip_detection
                        .iter()
                        .filter_map(|m| m.as_espressif())
                        .filter(|d| d.variants.values().any(|v| v == name))
                        .map(move |_| family)
                });
            if ids.next() != Some(i) || ids.next().is_some() {
                return Err(format!("missing or ambiguous chip detection for {name}").into());
            }
        }
        writeln!(index, "({name:?}, {i}),")?;
    }
    writeln!(index, "];")?;
    Ok(())
}
