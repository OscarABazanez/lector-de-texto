//! Volumen del sistema: el de la salida de audio predeterminada, el mismo que muestran la barra
//! de tareas de Windows (o la barra de menús de macOS) y las teclas de volumen.

use serde::Serialize;

#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub struct SysVolume {
    /// 0 a 1.
    pub level: f32,
    pub muted: bool,
}

/// Lee el volumen actual.
pub async fn get() -> anyhow::Result<SysVolume> {
    imp::get().await
}

/// Cambia el nivel (0 a 1) y/o el silencio; devuelve cómo quedó.
pub async fn set(level: Option<f32>, muted: Option<bool>) -> anyhow::Result<SysVolume> {
    let level = level.filter(|l| l.is_finite()).map(|l| l.clamp(0.0, 1.0));
    imp::set(level, muted).await
}

#[cfg(windows)]
mod imp {
    use super::SysVolume;
    use windows::Win32::Media::Audio::Endpoints::IAudioEndpointVolume;
    use windows::Win32::Media::Audio::{eConsole, eRender, IMMDeviceEnumerator, MMDeviceEnumerator};
    use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_ALL};

    /// Control de volumen del dispositivo predeterminado; se pide cada vez, porque cambia al
    /// conectar audífonos o bocinas.
    fn endpoint() -> windows::core::Result<IAudioEndpointVolume> {
        // SAFETY: llamadas COM en el hilo `winrt`, que tiene COM inicializado.
        unsafe {
            let devices: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
            devices.GetDefaultAudioEndpoint(eRender, eConsole)?.Activate(CLSCTX_ALL, None)
        }
    }

    fn read(ep: &IAudioEndpointVolume) -> windows::core::Result<SysVolume> {
        // SAFETY: `ep` es una interfaz COM válida en este hilo.
        unsafe { Ok(SysVolume { level: ep.GetMasterVolumeLevelScalar()?, muted: ep.GetMute()?.as_bool() }) }
    }

    pub async fn get() -> anyhow::Result<SysVolume> {
        Ok(crate::winrt::run(|| read(&endpoint()?)).await??)
    }

    pub async fn set(level: Option<f32>, muted: Option<bool>) -> anyhow::Result<SysVolume> {
        Ok(crate::winrt::run(move || {
            let ep = endpoint()?;
            // SAFETY: `ep` es válida; sin contexto de evento, así la barra de tareas también se entera.
            unsafe {
                if let Some(level) = level {
                    ep.SetMasterVolumeLevelScalar(level, std::ptr::null())?;
                }
                if let Some(muted) = muted {
                    ep.SetMute(muted, std::ptr::null())?;
                }
            }
            read(&ep)
        })
        .await??)
    }
}

#[cfg(target_os = "macos")]
mod imp {
    use super::SysVolume;
    use anyhow::{bail, Context};

    async fn osascript(lines: &[&str]) -> anyhow::Result<String> {
        let mut cmd = tokio::process::Command::new("osascript");
        for l in lines {
            cmd.arg("-e").arg(l);
        }
        let out = cmd.output().await.context("no se pudo ejecutar osascript")?;
        if !out.status.success() {
            bail!("osascript: {}", String::from_utf8_lossy(&out.stderr).trim());
        }
        Ok(String::from_utf8_lossy(&out.stdout).trim().to_owned())
    }

    /// «40,false» → 0.4 sin silencio.
    fn parse(s: &str) -> anyhow::Result<SysVolume> {
        let (level, muted) = s.split_once(',').context("respuesta inesperada de osascript")?;
        Ok(SysVolume { level: level.trim().parse::<f32>()? / 100.0, muted: muted.trim() == "true" })
    }

    pub async fn get() -> anyhow::Result<SysVolume> {
        parse(
            &osascript(&[
                "set s to get volume settings",
                "return (output volume of s as string) & \",\" & (output muted of s as string)",
            ])
            .await?,
        )
    }

    pub async fn set(level: Option<f32>, muted: Option<bool>) -> anyhow::Result<SysVolume> {
        if let Some(level) = level {
            osascript(&[&format!("set volume output volume {}", (level * 100.0).round())]).await?;
        }
        if let Some(muted) = muted {
            osascript(&[&format!("set volume output muted {muted}")]).await?;
        }
        get().await
    }
}

#[cfg(not(any(windows, target_os = "macos")))]
mod imp {
    use super::SysVolume;

    pub async fn get() -> anyhow::Result<SysVolume> {
        anyhow::bail!("volumen del sistema no disponible")
    }

    pub async fn set(_: Option<f32>, _: Option<bool>) -> anyhow::Result<SysVolume> {
        get().await
    }
}
