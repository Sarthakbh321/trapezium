use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

/// A named set of overrides applied over the defaults, before the user's own options.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Preset {
    /// The defaults, unchanged.
    Default,
    /// No package installs; only bundled or preloaded packages.
    Offline,
    /// Offline, 256 MiB memory and a 15 s timeout.
    Strict,
    /// numpy, pandas and matplotlib preloaded; 2 GiB memory.
    Datascience,
    /// Network allowlisted to GitHub and the package registries; 300 s timeout; 4 GiB filesystem.
    DevAgent,
}

impl Preset {
    pub const ALL: [Self; 5] = [
        Self::Default,
        Self::Offline,
        Self::Strict,
        Self::Datascience,
        Self::DevAgent,
    ];

    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Self::Default => "default",
            Self::Offline => "offline",
            Self::Strict => "strict",
            Self::Datascience => "datascience",
            Self::DevAgent => "dev_agent",
        }
    }

    #[must_use]
    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|p| p.name() == name)
    }

    /// The overrides this preset applies, as a partial config.
    #[must_use]
    pub fn overlay(self) -> Value {
        match self {
            Self::Default => json!({}),
            Self::Offline => json!({ "packages": { "install": false } }),
            Self::Strict => json!({
                "packages": { "install": false },
                "limits": { "memory_mb": 256, "timeout_s": 15 },
            }),
            Self::Datascience => json!({
                "runtimes": { "python": { "load": "eager", "preload": ["numpy", "pandas", "matplotlib"] } },
                "limits": { "memory_mb": 2048 },
            }),
            Self::DevAgent => json!({
                "network": {
                    "mode": "allowlist",
                    "allow": [
                        "github.com:443",
                        "api.github.com:443",
                        "codeload.github.com:443",
                        "registry.npmjs.org:443",
                        "pypi.org:443",
                        "files.pythonhosted.org:443",
                    ],
                },
                "limits": { "timeout_s": 300 },
                "fs": { "max_bytes": 4_u64 << 30 },
            }),
        }
    }
}
