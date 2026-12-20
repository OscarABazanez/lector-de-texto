//! Modelos de PaddleOCR (PP-OCRv6 small, ~31 MB), el OCR de Windows: se descargan la primera vez
//! que se traduce y viven en `%LOCALAPPDATA%\lector\models`. Las versiones y los hashes están
//! fijos. En macOS se usa el OCR del sistema (Vision) y no hay nada que descargar.

use std::path::PathBuf;
use std::time::Duration;

use anyhow::{bail, Context, Result};
use futures_util::StreamExt;
use serde::Serialize;
use sha2::{Digest, Sha256};
use tokio::io::AsyncWriteExt;

pub struct ModelFile {
    pub file: &'static str,
    url: &'static str,
    sha256: &'static str,
    pub size: u64,
}

/// Conversión a ONNX de RapidOCR (Apache-2.0) de los modelos de PaddleOCR (Apache-2.0).
const BASE: &str = "https://www.modelscope.cn/models/RapidAI/RapidOCR/resolve/v3.10.0/onnx/PP-OCRv6";

pub const DET: ModelFile = ModelFile {
    file: "PP-OCRv6_det_small.onnx",
    url: "det/PP-OCRv6_det_small.onnx",
    sha256: "090f04abcd9d9a7498bc4ebf677e4cb9bdce1fe4197ddb7e529f1ef44e1ff94f",
    size: 9_929_594,
};

pub const REC: ModelFile = ModelFile {
    file: "PP-OCRv6_rec_small.onnx",
    url: "rec/PP-OCRv6_rec_small.onnx",
    sha256: "6f327246b50388f3c176ae304bd95767ea6dc0c9ae92153ef8cbe210b3c14884",
    size: 21_234_383,
};

const ALL: [&ModelFile; 2] = [&DET, &REC];

/// Si este sistema necesita descargar los modelos (sólo Windows).
pub const NEEDED: bool = cfg!(windows);

pub fn total_size() -> u64 {
    ALL.iter().map(|m| m.size).sum()
}

pub fn dir() -> Option<PathBuf> {
    directories::BaseDirs::new().map(|d| d.data_local_dir().join("lector").join("models"))
}

/// Están los dos archivos con su tamaño (el hash se revisa al descargar).
pub fn installed() -> bool {
    let Some(dir) = dir() else { return false };
    ALL.iter().all(|m| std::fs::metadata(dir.join(m.file)).is_ok_and(|md| md.len() == m.size))
}

#[derive(Serialize)]
pub struct Status {
    pub installed: bool,
    pub size: u64,
    pub dir: String,
    pub supported: bool,
    /// El OCR viene con el sistema (Vision en macOS): no se descarga ni se quita.
    pub native: bool,
}

pub fn status() -> Status {
    if !NEEDED {
        return Status {
            installed: cfg!(target_os = "macos"),
            size: 0,
            dir: String::new(),
            supported: cfg!(target_os = "macos"),
            native: true,
        };
    }
    Status {
        installed: installed(),
        size: total_size(),
        dir: dir().map(|d| d.display().to_string()).unwrap_or_default(),
        supported: true,
        native: false,
    }
}

pub fn remove() -> Result<()> {
    let dir = dir().context("no se encontró la carpeta de datos")?;
    for m in ALL {
        let path = dir.join(m.file);
        if path.exists() {
            std::fs::remove_file(&path).with_context(|| format!("no se pudo borrar {}", path.display()))?;
        }
    }
    Ok(())
}

/// Descarga lo que falte; `progress(bytes, total)` se llama a medida que llega.
pub async fn download(mut progress: impl FnMut(u64, u64)) -> Result<()> {
    let dir = dir().context("no se encontró la carpeta de datos")?;
    tokio::fs::create_dir_all(&dir).await?;
    let total = total_size();
    // La CDN de los modelos rechaza (403) las peticiones sin User-Agent.
    let http = reqwest::Client::builder()
        .user_agent(concat!("Lector/", env!("CARGO_PKG_VERSION")))
        .connect_timeout(Duration::from_secs(10))
        .build()?;
    let mut done = 0u64;
    for m in ALL {
        let path = dir.join(m.file);
        if std::fs::metadata(&path).is_ok_and(|md| md.len() == m.size) {
            done += m.size;
            progress(done, total);
            continue;
        }
        let url = format!("{BASE}/{}", m.url);
        let resp = http.get(&url).send().await.with_context(|| format!("no se pudo descargar {}", m.file))?;
        if !resp.status().is_success() {
            bail!("el servidor de modelos respondió {} para {}", resp.status(), m.file);
        }
        let part = dir.join(format!("{}.part", m.file));
        let mut out = tokio::fs::File::create(&part).await?;
        let mut hasher = Sha256::new();
        let mut stream = resp.bytes_stream();
        let mut got = 0u64;
        while let Some(chunk) = tokio::time::timeout(Duration::from_secs(30), stream.next())
            .await
            .context("la descarga del OCR se detuvo")?
        {
            let chunk = chunk?;
            hasher.update(&chunk);
            out.write_all(&chunk).await?;
            got += chunk.len() as u64;
            progress(done + got.min(m.size), total);
        }
        out.flush().await?;
        drop(out);
        let hash = format!("{:x}", hasher.finalize());
        if hash != m.sha256 || got != m.size {
            let _ = tokio::fs::remove_file(&part).await;
            bail!("{} llegó dañado (tamaño o hash distinto); intenta de nuevo", m.file);
        }
        tokio::fs::rename(&part, &path).await?;
        done += m.size;
    }
    Ok(())
}
