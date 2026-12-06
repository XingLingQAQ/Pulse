use std::env;
use std::path::{Path, PathBuf};
use std::process::Command;

fn find_rc_exe() -> Option<PathBuf> {
    if let Ok(output) = Command::new("rc.exe").arg("/?").output() {
        if output.status.success() || !output.stdout.is_empty() || !output.stderr.is_empty() {
            return Some(PathBuf::from("rc.exe"));
        }
    }
    let kits_bin = Path::new(r"C:\Program Files (x86)\Windows Kits\10\bin");
    let Ok(entries) = std::fs::read_dir(kits_bin) else {
        return None;
    };
    let mut versions: Vec<PathBuf> = entries
        .filter_map(|e| e.ok().map(|x| x.path()))
        .filter(|p| p.join("x64").join("rc.exe").is_file())
        .collect();
    versions.sort();
    versions.pop().map(|p| p.join("x64").join("rc.exe"))
}

fn escape_path(p: &Path) -> String {
    p.canonicalize()
        .unwrap_or_else(|_| p.to_path_buf())
        .to_string_lossy()
        .replace("\\\\?\\", "")
        .replace('\\', "/")
}

fn resolve_pulse_exe(manifest_dir: &Path) -> Option<PathBuf> {
    if let Ok(custom) = env::var("PULSE_PAYLOAD_PATH") {
        let p = PathBuf::from(custom);
        if p.is_file() {
            return Some(p);
        }
    }
    let default_path = manifest_dir
        .join("..")
        .join("..")
        .join("target")
        .join("release")
        .join("pulse.exe");
    if default_path.is_file() {
        return Some(default_path);
    }
    None
}

fn main() {
    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap());
    let out_dir = PathBuf::from(env::var("OUT_DIR").unwrap());

    println!("cargo:rerun-if-env-changed=PULSE_PAYLOAD_PATH");
    let default_pulse_exe = manifest_dir
        .join("..")
        .join("..")
        .join("target")
        .join("release")
        .join("pulse.exe");
    println!("cargo:rerun-if-changed={}", default_pulse_exe.display());

    let embedded_rs = out_dir.join("embedded_payload.rs");
    if let Some(pulse_exe) = resolve_pulse_exe(&manifest_dir) {
        let escaped = escape_path(&pulse_exe);
        println!("cargo:rerun-if-changed={}", pulse_exe.display());
        let code = format!(
            "pub const HAS_EMBEDDED_PULSE: bool = true;\npub static PULSE_EXE_BYTES: &[u8] = include_bytes!(\"{escaped}\");\n"
        );
        std::fs::write(&embedded_rs, code).unwrap();
    } else {
        let code = "pub const HAS_EMBEDDED_PULSE: bool = false;\npub static PULSE_EXE_BYTES: &[u8] = &[];\n";
        std::fs::write(&embedded_rs, code).unwrap();
    }

    let ico_path = manifest_dir
        .join("..")
        .join("..")
        .join("assets")
        .join("pulse.ico");
    let manifest_path = manifest_dir.join("pulse-setup.manifest");
    println!("cargo:rerun-if-changed={}", ico_path.display());
    println!("cargo:rerun-if-changed={}", manifest_path.display());

    let is_release = env::var("PROFILE").as_deref() == Ok("release");
    let has_ico = ico_path.is_file();
    let has_manifest = manifest_path.is_file() && is_release;
    if !has_ico && !has_manifest {
        return;
    }

    let Some(rc_exe) = find_rc_exe() else {
        println!("cargo:warning=rc.exe not found; skipping Windows resource embedding");
        return;
    };

    let rc_file = out_dir.join("pulse-setup.rc");
    let res_file = out_dir.join("pulse-setup.res");

    let mut rc_script = String::new();
    if has_ico {
        rc_script.push_str(&format!("1 ICON \"{}\"\n", escape_path(&ico_path)));
    }
    if has_manifest {
        rc_script.push_str(&format!("1 24 \"{}\"\n", escape_path(&manifest_path)));
    }
    std::fs::write(&rc_file, rc_script).unwrap();

    let status = Command::new(rc_exe)
        .arg("/nologo")
        .arg("/fo")
        .arg(&res_file)
        .arg(&rc_file)
        .status()
        .expect("failed to run rc.exe");
    assert!(status.success(), "rc.exe failed");
    // Link only into the `pulse-setup` binary so `cargo test` runs without UAC elevation.
    println!(
        "cargo:rustc-link-arg-bin=pulse-setup={}",
        res_file.display()
    );
}
