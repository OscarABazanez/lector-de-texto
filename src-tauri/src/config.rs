//! Configuración persistente en `%APPDATA%\lector\config.toml`.

use std::path::PathBuf;

use anyhow::Context;
use serde::{Deserialize, Serialize};

use crate::lang::Lang;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Engine {
    /// Voces del sistema: WinRT en Windows, `say` en macOS.
    #[default]
    #[serde(alias = "windows")]
    System,
    Edge,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub hotkey: String,
    pub llm: LlmConfig,
    pub tts: TtsConfig,
    pub ui: UiConfig,
    pub translate: TranslateConfig,
    pub switcher: SwitcherConfig,
}

/// Cambiador de ventanas (⌥⇥), sólo en macOS.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SwitcherConfig {
    pub enabled: bool,
    pub hotkey: String,
    /// Quedarse con el atajo aunque sea de macOS (por ejemplo ⌘⇥) mientras Lector esté abierto.
    pub take_over: bool,
    /// Cuántas pestañas se muestran de cada navegador, contando la que ya se ve; 0, sólo ventanas.
    pub tabs: usize,
    /// Tamaño del panel: 1.0 son miniaturas de 176 puntos de alto.
    pub scale: f64,
}

impl Default for SwitcherConfig {
    fn default() -> Self {
        Self { enabled: true, hotkey: "Alt+Tab".into(), take_over: false, tabs: 5, scale: 0.75 }
    }
}

impl SwitcherConfig {
    /// Ni ilegible ni más grande que la pantalla, aunque config.toml diga otra cosa.
    pub fn clamp_scale(scale: f64) -> f64 {
        if scale.is_finite() { scale.clamp(0.4, 1.5) } else { 0.75 }
    }
}

/// Traducir en su lugar (Ctrl+Alt+T): OCR local y traducción con Claude.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct TranslateConfig {
    pub hotkey: String,
    /// Idioma al que se traduce.
    pub target: Lang,
    /// Sacar el OCR de la memoria tras un minuto sin usarlo.
    pub free_memory: bool,
}

impl Default for TranslateConfig {
    fn default() -> Self {
        Self { hotkey: "Ctrl+Alt+T".into(), target: Lang::Es, free_memory: true }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct LlmConfig {
    /// Modelo de Claude; la API key se guarda aparte (ver `crate::secrets`).
    pub model: String,
    /// Razonamiento adaptativo: el modelo decide cuánto pensar. Apagado responde más rápido.
    pub adaptive: bool,
    /// Deja razonar al modelo: más exacto con fórmulas difíciles, pero más lento.
    pub precise_mode: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct TtsConfig {
    pub engine: Engine,
    /// Multiplicador de velocidad (1.0 = normal).
    pub rate: f32,
    /// Voz del sistema; vacía = la predeterminada del sistema para ese idioma.
    #[serde(alias = "windows_es")]
    pub system_es: String,
    #[serde(alias = "windows_en")]
    pub system_en: String,
    pub edge_es: String,
    pub edge_en: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct UiConfig {
    pub default_language: Lang,
    /// Resaltar el fragmento de la fórmula que se está leyendo (las largas tardan ~1 s más).
    pub math_parts: bool,
    /// Tamaño de toda la isla (letra, fórmulas y botones): 1.0 es el normal. Los niveles que
    /// ofrece la interfaz van de 0.85 a 1.5.
    pub scale: f64,
    /// En una Mac con notch la isla sale de él; si no, flota bajo la barra de menús. En los
    /// monitores sin notch (y en Windows) siempre flota.
    pub notch: bool,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            hotkey: "Ctrl+Alt+L".into(),
            llm: LlmConfig::default(),
            tts: TtsConfig::default(),
            ui: UiConfig::default(),
            translate: TranslateConfig::default(),
            switcher: SwitcherConfig::default(),
        }
    }
}

impl Default for LlmConfig {
    fn default() -> Self {
        Self {
            model: "claude-haiku-5-5".into(),
            adaptive: true,
            precise_mode: false,
        }
    }
}

impl Default for TtsConfig {
    fn default() -> Self {
        Self {
            engine: Engine::System,
            rate: 1.0,
            // En macOS se deja vacía para usar la voz que el usuario eligió en el sistema.
            system_es: if cfg!(windows) { "Microsoft Sabina" } else { "" }.into(),
            system_en: if cfg!(windows) { "Microsoft Zira" } else { "" }.into(),
            edge_es: "es-MX-DaliaNeural".into(),
            edge_en: "en-US-AriaNeural".into(),
        }
    }
}

impl Default for UiConfig {
    fn default() -> Self {
        Self {
            default_language: Lang::Es,
            math_parts: true,
            scale: 1.0,
            notch: true,
        }
    }
}

impl UiConfig {
    pub const MIN_SCALE: f64 = 0.5;
    pub const MAX_SCALE: f64 = 2.0;

    /// Escala dentro de los límites (un valor editado a mano no rompe la isla).
    pub fn clamp_scale(scale: f64) -> f64 {
        if scale.is_finite() {
            scale.clamp(Self::MIN_SCALE, Self::MAX_SCALE)
        } else {
            1.0
        }
    }
}

impl TtsConfig {
    pub fn voice(&self, engine: Engine, lang: Lang) -> &str {
        match (engine, lang) {
            (Engine::System, Lang::Es) => &self.system_es,
            (Engine::System, Lang::En) => &self.system_en,
            (Engine::Edge, Lang::Es) => &self.edge_es,
            (Engine::Edge, Lang::En) => &self.edge_en,
        }
    }
}

pub fn path() -> Option<PathBuf> {
    directories::BaseDirs::new().map(|d| d.config_dir().join("lector").join("config.toml"))
}

impl Config {
    /// Lee la configuración; si no existe la crea con los valores por defecto.
    pub fn load() -> Config {
        let Some(path) = path() else {
            return Config::default();
        };
        match std::fs::read_to_string(&path) {
            Ok(text) => {
                let mut cfg: Config = toml::from_str(&text).unwrap_or_else(|e| {
                    eprintln!("config inválida en {}: {e}; usando valores por defecto", path.display());
                    Config::default()
                });
                if cfg.migrate() {
                    if let Err(e) = cfg.save() {
                        eprintln!("no se pudo actualizar {}: {e:#}", path.display());
                    }
                }
                cfg
            }
            Err(_) => {
                let cfg = Config::default();
                if let Err(e) = cfg.save() {
                    eprintln!("no se pudo crear {}: {e:#}", path.display());
                }
                cfg
            }
        }
    }

    /// Las versiones anteriores usaban un modelo local de LM Studio. Devuelve si cambió algo.
    pub fn migrate(&mut self) -> bool {
        if self.llm.model.starts_with("claude-") {
            return false;
        }
        self.llm.model = LlmConfig::default().model;
        true
    }

    pub fn save(&self) -> anyhow::Result<()> {
        let path = path().context("no se encontró la carpeta de configuración")?;
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        std::fs::write(&path, toml::to_string_pretty(self)?)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn migra_config_de_lm_studio() {
        let old = "hotkey = \"Ctrl+Alt+K\"\n[llm]\nbase_url = \"http://localhost:1234/v1\"\nmodel = \"google/gemma-4-e4b\"\nprecise_mode = true\n";
        let mut cfg: Config = toml::from_str(old).unwrap();
        assert!(cfg.migrate());
        assert_eq!(cfg.llm.model, "claude-haiku-5-5");
        assert!(cfg.llm.precise_mode);
        assert_eq!(cfg.hotkey, "Ctrl+Alt+K");
        assert!(!cfg.migrate());
        assert!(!toml::to_string(&cfg).unwrap().contains("base_url"));
    }

    #[test]
    fn lee_motor_de_windows_de_versiones_anteriores() {
        let old = "[tts]\nengine = \"windows\"\nwindows_es = \"Microsoft Raul\"\n";
        let cfg: Config = toml::from_str(old).unwrap();
        assert_eq!(cfg.tts.engine, Engine::System);
        assert_eq!(cfg.tts.system_es, "Microsoft Raul");
        assert!(toml::to_string(&cfg).unwrap().contains("engine = \"system\""));
    }

    #[test]
    fn traduccion_en_configuraciones_anteriores() {
        let cfg: Config = toml::from_str("hotkey = \"Ctrl+Alt+L\"\n").unwrap();
        assert_eq!(cfg.translate.hotkey, "Ctrl+Alt+T");
        assert_eq!(cfg.translate.target, Lang::Es);
        assert!(cfg.translate.free_memory);
        let cfg: Config = toml::from_str("[translate]\ntarget = \"en\"\n").unwrap();
        assert_eq!(cfg.translate.target, Lang::En);
        assert_eq!(cfg.translate.hotkey, "Ctrl+Alt+T");
    }

    #[test]
    fn cambiador_en_configuraciones_anteriores() {
        let cfg: Config = toml::from_str("hotkey = \"Ctrl+Alt+L\"\n").unwrap();
        assert_eq!(cfg.switcher, SwitcherConfig::default());
        let cfg: Config = toml::from_str("[switcher]\nhotkey = \"Super+Tab\"\ntake_over = true\n").unwrap();
        assert!(cfg.switcher.enabled && cfg.switcher.take_over);
        assert_eq!(cfg.switcher.hotkey, "Super+Tab");
        assert_eq!(SwitcherConfig::clamp_scale(9.0), 1.5);
        assert_eq!(SwitcherConfig::clamp_scale(f64::NAN), 0.75);
    }

    #[test]
    fn tamano_de_la_isla() {
        // Las configuraciones anteriores a la 0.4.0 no lo tienen: tamaño normal.
        let cfg: Config = toml::from_str("[ui]\nmath_parts = false\n").unwrap();
        assert_eq!(cfg.ui.scale, 1.0);
        assert!(!cfg.ui.math_parts);
        let cfg: Config = toml::from_str("[ui]\nscale = 1.3\n").unwrap();
        assert_eq!(cfg.ui.scale, 1.3);
        assert_eq!(UiConfig::clamp_scale(9.0), 2.0);
        assert_eq!(UiConfig::clamp_scale(0.1), 0.5);
        assert_eq!(UiConfig::clamp_scale(f64::NAN), 1.0);
    }
}
