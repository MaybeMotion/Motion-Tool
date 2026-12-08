//! What every actionable item tells the user before they act on it.

use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Risk {
    /// No meaningful downside; easy to undo.
    Safe,
    /// Changes behaviour you might notice; read the description.
    Moderate,
    /// For people who know why they want it; may break something or reduce security.
    Advanced,
}

impl Risk {
    pub fn label(self) -> &'static str {
        match self {
            Risk::Safe => "Safe",
            Risk::Moderate => "Moderate",
            Risk::Advanced => "Advanced",
        }
    }
}

/// How good the evidence is that a performance tweak actually helps.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum Evidence {
    /// Measurable, documented effect.
    #[default]
    Solid,
    /// Helps on some systems, not others; measure with the benchmark.
    Mixed,
    /// Popular, but little or no measured benefit.
    Weak,
}

/// The description block every tweak, cleaner item and action carries.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ItemMeta {
    pub name: String,
    pub description: String,
    pub risk: Risk,
    /// Can MotionTool put it back exactly as it was?
    pub reversible: bool,
    /// Lowers the PC's security (VBS, updates, Defender…): shown with a warning badge.
    #[serde(default)]
    pub reduces_security: bool,
    #[serde(default)]
    pub evidence: Evidence,
    #[serde(default)]
    pub requires_reboot: bool,
}
