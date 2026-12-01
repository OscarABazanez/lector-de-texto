use std::path::{Path, PathBuf};

/// DLL del runtime de C++ que necesita ONNX Runtime (el OCR local). Windows no las trae siempre:
/// el instalador las pone junto a `lector.exe` (ver `tauri.windows.conf.json`).
const CRT: [&str; 4] = ["msvcp140.dll", "msvcp140_1.dll", "vcruntime140.dll", "vcruntime140_1.dll"];

fn main() {
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        windows_runtime();
    }
    tauri_build::build();
}

fn windows_runtime() {
    // ONNX Runtime viene compilado con DirectML; Lector sólo usa la CPU, así que DirectML (y
    // Direct3D) se cargan en diferido: nunca, en la práctica. Sin esto, Lector no arrancaría en un
    // equipo sin DirectML.dll.
    for dll in ["DirectML.dll", "d3d12.dll", "dxgi.dll"] {
        println!("cargo:rustc-link-arg=/DELAYLOAD:{dll}");
    }
    println!("cargo:rustc-link-lib=delayimp");

    let out = Path::new(env!("CARGO_MANIFEST_DIR")).join("runtime");
    let src = crt_dir().unwrap_or_else(|| {
        panic!(
            "No se encontró el runtime de C++ de Visual Studio (Redist\\MSVC\\*\\x64\\Microsoft.VC14*.CRT). \
             Instala las Build Tools de Visual Studio con C++ o define VCToolsRedistDir."
        )
    });
    std::fs::create_dir_all(&out).expect("carpeta runtime");
    for dll in CRT {
        let from = src.join(dll);
        let to = out.join(dll);
        let size = |p: &Path| std::fs::metadata(p).map(|m| m.len()).ok();
        if size(&to) != size(&from) {
            std::fs::copy(&from, &to).unwrap_or_else(|e| panic!("no se pudo copiar {}: {e}", from.display()));
        }
    }
    println!("cargo:rerun-if-env-changed=VCToolsRedistDir");
}

/// Carpeta `...\VC\Redist\MSVC\<versión>\x64\Microsoft.VC14x.CRT` más reciente.
fn crt_dir() -> Option<PathBuf> {
    let has_all = |d: &Path| CRT.iter().all(|f| d.join(f).is_file());
    let in_redist = |redist: &Path| -> Option<PathBuf> {
        let mut crts: Vec<PathBuf> = std::fs::read_dir(redist.join("x64"))
            .ok()?
            .flatten()
            .map(|e| e.path())
            .filter(|p| {
                p.file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| n.starts_with("Microsoft.VC14") && n.ends_with(".CRT"))
            })
            .filter(|p| has_all(p))
            .collect();
        crts.sort();
        crts.pop()
    };
    if let Ok(dir) = std::env::var("VCToolsRedistDir") {
        if let Some(d) = in_redist(Path::new(&dir)) {
            return Some(d);
        }
    }
    let mut found: Vec<PathBuf> = Vec::new();
    for root in [r"C:\Program Files\Microsoft Visual Studio", r"C:\Program Files (x86)\Microsoft Visual Studio"] {
        let Ok(years) = std::fs::read_dir(root) else { continue };
        for year in years.flatten() {
            let Ok(editions) = std::fs::read_dir(year.path()) else { continue };
            for edition in editions.flatten() {
                let Ok(versions) = std::fs::read_dir(edition.path().join(r"VC\Redist\MSVC")) else { continue };
                for v in versions.flatten() {
                    if let Some(d) = in_redist(&v.path()) {
                        found.push(d);
                    }
                }
            }
        }
    }
    // La versión más nueva (la carpeta `<versión>` está dos niveles arriba de la del CRT).
    found.sort_by_key(|p| p.ancestors().nth(2).and_then(|v| v.file_name()).map(|n| n.to_string_lossy().into_owned()));
    found.pop()
}
