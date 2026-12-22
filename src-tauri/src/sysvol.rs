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

/// CoreAudio: el volumen «virtual» de la salida predeterminada, el mismo de la barra de menús y de
/// las teclas (sirve igual con bocinas, audífonos o Bluetooth). Son llamadas de microsegundos: la
/// isla lo consulta cada 0.7 s, y lanzar `osascript` cada vez costaba ~50 ms de CPU.
#[cfg(target_os = "macos")]
mod imp {
    use std::ffi::c_void;

    use super::SysVolume;
    use anyhow::bail;

    #[repr(C)]
    struct Address {
        selector: u32,
        scope: u32,
        element: u32,
    }

    #[link(name = "CoreAudio", kind = "framework")]
    extern "C" {
        fn AudioObjectHasProperty(id: u32, address: *const Address) -> u8;
        fn AudioObjectGetPropertyData(
            id: u32,
            address: *const Address,
            qualifier_size: u32,
            qualifier: *const c_void,
            size: *mut u32,
            data: *mut c_void,
        ) -> i32;
        fn AudioObjectSetPropertyData(
            id: u32,
            address: *const Address,
            qualifier_size: u32,
            qualifier: *const c_void,
            size: u32,
            data: *const c_void,
        ) -> i32;
    }

    // El volumen virtual lo resuelve AudioToolbox.
    #[link(name = "AudioToolbox", kind = "framework")]
    extern "C" {}

    const fn fourcc(s: &[u8; 4]) -> u32 {
        u32::from_be_bytes(*s)
    }
    const SYSTEM_OBJECT: u32 = 1;
    const DEFAULT_OUTPUT: u32 = fourcc(b"dOut");
    const VIRTUAL_MAIN_VOLUME: u32 = fourcc(b"vmvc");
    const MUTE: u32 = fourcc(b"mute");
    const SCOPE_GLOBAL: u32 = fourcc(b"glob");
    const SCOPE_OUTPUT: u32 = fourcc(b"outp");
    const ELEMENT_MAIN: u32 = 0;

    fn read<T: Copy + Default>(id: u32, address: &Address) -> Option<T> {
        let mut value = T::default();
        let mut size = std::mem::size_of::<T>() as u32;
        // SAFETY: `value` mide `size` bytes; CoreAudio escribe como mucho eso.
        let status = unsafe {
            AudioObjectGetPropertyData(id, address, 0, std::ptr::null(), &mut size, (&mut value as *mut T).cast())
        };
        (status == 0).then_some(value)
    }

    fn write<T: Copy>(id: u32, address: &Address, value: T) -> bool {
        // SAFETY: se pasa el tamaño exacto de `value`.
        unsafe {
            AudioObjectSetPropertyData(
                id,
                address,
                0,
                std::ptr::null(),
                std::mem::size_of::<T>() as u32,
                (&value as *const T).cast(),
            ) == 0
        }
    }

    /// La salida predeterminada se pide cada vez: cambia al conectar audífonos o bocinas.
    fn device() -> anyhow::Result<u32> {
        let address = Address { selector: DEFAULT_OUTPUT, scope: SCOPE_GLOBAL, element: ELEMENT_MAIN };
        match read::<u32>(SYSTEM_OBJECT, &address) {
            Some(id) if id != 0 => Ok(id),
            _ => bail!("no hay salida de audio"),
        }
    }

    const VOLUME: Address = Address { selector: VIRTUAL_MAIN_VOLUME, scope: SCOPE_OUTPUT, element: ELEMENT_MAIN };
    const MUTED: Address = Address { selector: MUTE, scope: SCOPE_OUTPUT, element: ELEMENT_MAIN };

    fn current(dev: u32) -> anyhow::Result<SysVolume> {
        // SAFETY: consulta sin efectos secundarios.
        if unsafe { AudioObjectHasProperty(dev, &VOLUME) } == 0 {
            // Salidas sin control de volumen (HDMI, algunas interfaces de audio).
            bail!("esta salida de audio no tiene control de volumen");
        }
        let level = read::<f32>(dev, &VOLUME).unwrap_or(0.0);
        let muted = read::<u32>(dev, &MUTED).is_some_and(|m| m != 0);
        Ok(SysVolume { level: level.clamp(0.0, 1.0), muted })
    }

    pub async fn get() -> anyhow::Result<SysVolume> {
        current(device()?)
    }

    pub async fn set(level: Option<f32>, muted: Option<bool>) -> anyhow::Result<SysVolume> {
        let dev = device()?;
        if let Some(level) = level {
            if !write(dev, &VOLUME, level) {
                bail!("no se pudo cambiar el volumen");
            }
        }
        if let Some(muted) = muted {
            if !write(dev, &MUTED, u32::from(muted)) {
                bail!("no se pudo silenciar esta salida de audio");
            }
        }
        current(dev)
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
