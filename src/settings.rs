//! Render settings a job can override on the worker.
//!
//! The coordinator puts the settings in the job message, so every worker of a
//! job renders with the same values and frames match. The worker turns them
//! into a short Python snippet that Blender runs after loading the scene.
//! Only typed values (numbers, booleans, a fixed list of engines) ever reach
//! that snippet, so nothing a caller sends can inject Python.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// Render engine, as Blender names it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub enum Engine {
    #[serde(rename = "CYCLES")]
    Cycles,
    #[serde(rename = "BLENDER_EEVEE")]
    Eevee,
    #[serde(rename = "BLENDER_WORKBENCH")]
    Workbench,
}

impl Engine {
    fn blender_id(self) -> &'static str {
        match self {
            Engine::Cycles => "CYCLES",
            Engine::Eevee => "BLENDER_EEVEE",
            Engine::Workbench => "BLENDER_WORKBENCH",
        }
    }
}

/// Overrides for the scene's own render settings. Anything left out keeps the
/// value saved in the .blend.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct RenderSettings {
    /// CYCLES, BLENDER_EEVEE or BLENDER_WORKBENCH.
    pub engine: Option<Engine>,
    /// Samples per pixel (Cycles samples, or EEVEE render samples).
    pub samples: Option<u32>,
    /// Image width in pixels.
    pub resolution_x: Option<u32>,
    /// Image height in pixels.
    pub resolution_y: Option<u32>,
    /// Scale of the resolution, in percent (1-1000).
    pub resolution_percent: Option<u32>,
    /// Cycles denoising on or off.
    pub denoise: Option<bool>,
}

impl RenderSettings {
    pub fn is_empty(&self) -> bool {
        *self == RenderSettings::default()
    }

    /// Reject values Blender would refuse or that make no sense.
    pub fn validate(&self) -> Result<(), String> {
        let check = |name: &str, value: Option<u32>, min: u32, max: u32| match value {
            Some(v) if !(min..=max).contains(&v) => {
                Err(format!("{name} must be between {min} and {max}, got {v}"))
            }
            _ => Ok(()),
        };
        check("samples", self.samples, 1, 1 << 24)?;
        check("resolution_x", self.resolution_x, 4, 65536)?;
        check("resolution_y", self.resolution_y, 4, 65536)?;
        check("resolution_percent", self.resolution_percent, 1, 1000)?;
        Ok(())
    }

    /// Python for Blender's `--python-expr`, applied to the scene being rendered.
    pub fn python(&self) -> Option<String> {
        if self.is_empty() {
            return None;
        }
        let mut lines = vec![
            "import bpy".to_string(),
            "s = bpy.context.scene".to_string(),
        ];
        if let Some(engine) = self.engine {
            lines.push(format!("s.render.engine = '{}'", engine.blender_id()));
        }
        if let Some(samples) = self.samples {
            lines.push(format!(
                "s.cycles.samples = {samples}\ns.eevee.taa_render_samples = {samples}"
            ));
        }
        if let Some(x) = self.resolution_x {
            lines.push(format!("s.render.resolution_x = {x}"));
        }
        if let Some(y) = self.resolution_y {
            lines.push(format!("s.render.resolution_y = {y}"));
        }
        if let Some(percent) = self.resolution_percent {
            lines.push(format!("s.render.resolution_percentage = {percent}"));
        }
        if let Some(denoise) = self.denoise {
            let value = if denoise { "True" } else { "False" };
            lines.push(format!("s.cycles.use_denoising = {value}"));
        }
        Some(lines.join("\n"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_settings_change_nothing() {
        assert!(RenderSettings::default().python().is_none());
        let parsed: RenderSettings = serde_json::from_str("{}").unwrap();
        assert!(parsed.is_empty());
    }

    #[test]
    fn settings_become_blender_python() {
        let settings: RenderSettings = serde_json::from_str(
            r#"{"engine":"CYCLES","samples":16,"resolution_percent":50,"denoise":false}"#,
        )
        .unwrap();
        let python = settings.python().unwrap();
        assert!(python.contains("s.render.engine = 'CYCLES'"));
        assert!(python.contains("s.cycles.samples = 16"));
        assert!(python.contains("s.render.resolution_percentage = 50"));
        assert!(python.contains("s.cycles.use_denoising = False"));
        assert!(!python.contains("resolution_x"));
    }

    #[test]
    fn unknown_engines_and_bad_values_are_refused() {
        assert!(
            serde_json::from_str::<RenderSettings>(r#"{"engine":"x'); import os #"}"#).is_err()
        );
        assert!(serde_json::from_str::<RenderSettings>(r#"{"samples":"1; import os"}"#).is_err());
        let zero = RenderSettings {
            samples: Some(0),
            ..Default::default()
        };
        assert!(zero.validate().is_err());
        let huge = RenderSettings {
            resolution_percent: Some(5000),
            ..Default::default()
        };
        assert!(huge.validate().is_err());
    }
}
