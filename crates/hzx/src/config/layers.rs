use crate::config::profile::ProfileConfig;
use serde::Serialize;

pub const DEFAULT_ORIGIN: &str = "https://horizon.sanity.io";
pub const DEFAULT_PROFILE: &str = "default";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum OutputFormat {
    Text,
    Json,
}

impl OutputFormat {
    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "text" => Some(Self::Text),
            "json" => Some(Self::Json),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Text => "text",
            Self::Json => "json",
        }
    }
}

/// Ordered settings layer. First layer returning `Some` wins for each setting.
/// Layer order in v1:
/// 1. CLI flags
/// 2. Environment (`HZX_*`)
/// 3. *(reserved, not in v1)* `.horizon` project file
/// 4. Profile section in `config.toml`
/// 5. Built-in defaults
pub trait Layer {
    fn name(&self) -> String;
    fn profile(&self) -> Option<String> {
        None
    }
    fn origin(&self) -> Option<String> {
        None
    }
    fn space(&self) -> Option<String> {
        None
    }
    fn session(&self) -> Option<String> {
        None
    }
    fn output(&self) -> Option<OutputFormat> {
        None
    }
    fn token(&self) -> Option<String> {
        None
    }
}

#[derive(Debug, Clone, Default)]
pub struct CliFlagsLayer {
    pub profile: Option<String>,
    pub origin: Option<String>,
    pub space: Option<String>,
    pub session: Option<String>,
    pub json: bool,
}

impl Layer for CliFlagsLayer {
    fn name(&self) -> String {
        "cli".to_string()
    }
    fn profile(&self) -> Option<String> {
        self.profile.clone()
    }
    fn origin(&self) -> Option<String> {
        self.origin.clone()
    }
    fn space(&self) -> Option<String> {
        self.space.clone()
    }
    fn session(&self) -> Option<String> {
        self.session.clone()
    }
    fn output(&self) -> Option<OutputFormat> {
        if self.json {
            Some(OutputFormat::Json)
        } else {
            None
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct EnvLayer {
    pub profile: Option<String>,
    pub origin: Option<String>,
    pub space: Option<String>,
    pub session: Option<String>,
    pub output: Option<OutputFormat>,
    pub token: Option<String>,
}

impl EnvLayer {
    pub fn from_env() -> Self {
        let non_empty = |k: &str| std::env::var(k).ok().filter(|v| !v.trim().is_empty());
        Self {
            profile: non_empty("HZX_PROFILE"),
            origin: non_empty("HZX_ORIGIN"),
            space: non_empty("HZX_SPACE"),
            session: non_empty("HZX_SESSION"),
            output: non_empty("HZX_OUTPUT").and_then(|v| OutputFormat::parse(&v)),
            token: non_empty("HZX_TOKEN"),
        }
    }
}

impl Layer for EnvLayer {
    fn name(&self) -> String {
        "env".to_string()
    }
    fn profile(&self) -> Option<String> {
        self.profile.clone()
    }
    fn origin(&self) -> Option<String> {
        self.origin.clone()
    }
    fn space(&self) -> Option<String> {
        self.space.clone()
    }
    fn session(&self) -> Option<String> {
        self.session.clone()
    }
    fn output(&self) -> Option<OutputFormat> {
        self.output
    }
    fn token(&self) -> Option<String> {
        self.token.clone()
    }
}

#[derive(Debug, Clone)]
pub struct ProfileLayer {
    pub profile_name: String,
    pub default_profile: Option<String>,
    pub config: ProfileConfig,
}

impl Layer for ProfileLayer {
    fn name(&self) -> String {
        format!("profile:{}", self.profile_name)
    }
    fn profile(&self) -> Option<String> {
        self.default_profile.clone()
    }
    fn origin(&self) -> Option<String> {
        self.config.origin.clone()
    }
    fn space(&self) -> Option<String> {
        self.config.space.clone()
    }
    fn session(&self) -> Option<String> {
        self.config.session.clone()
    }
}

#[derive(Debug, Clone, Default)]
pub struct DefaultsLayer;

impl Layer for DefaultsLayer {
    fn name(&self) -> String {
        "default".to_string()
    }
    fn profile(&self) -> Option<String> {
        Some(DEFAULT_PROFILE.to_string())
    }
    fn origin(&self) -> Option<String> {
        Some(DEFAULT_ORIGIN.to_string())
    }
    fn output(&self) -> Option<OutputFormat> {
        Some(OutputFormat::Text)
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct Sourced<T> {
    pub value: T,
    pub source: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct ResolvedConfig {
    pub profile: Sourced<String>,
    pub origin: Sourced<String>,
    pub space: Option<Sourced<String>>,
    pub session: Option<Sourced<String>>,
    pub output: Sourced<OutputFormat>,
    #[serde(skip_serializing)]
    pub env_token: Option<String>,
}

pub fn resolve(layers: &[Box<dyn Layer>]) -> ResolvedConfig {
    let pick = |f: fn(&dyn Layer) -> Option<String>| -> Option<Sourced<String>> {
        for layer in layers {
            if let Some(value) = f(layer.as_ref()) {
                return Some(Sourced {
                    value,
                    source: layer.name(),
                });
            }
        }
        None
    };

    let profile = pick(|l| l.profile()).unwrap_or(Sourced {
        value: DEFAULT_PROFILE.to_string(),
        source: "default".to_string(),
    });
    let mut origin = pick(|l| l.origin()).unwrap_or(Sourced {
        value: DEFAULT_ORIGIN.to_string(),
        source: "default".to_string(),
    });
    origin.value = origin.value.trim_end_matches('/').to_string();

    let space = pick(|l| l.space());
    let session = pick(|l| l.session());

    let output = layers
        .iter()
        .find_map(|l| {
            l.output().map(|v| Sourced {
                value: v,
                source: l.name(),
            })
        })
        .unwrap_or(Sourced {
            value: OutputFormat::Text,
            source: "default".to_string(),
        });

    let env_token = layers.iter().find_map(|l| l.token());

    ResolvedConfig {
        profile,
        origin,
        space,
        session,
        output,
        env_token,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cli_beats_env_beats_profile_beats_default() {
        let cli = CliFlagsLayer {
            profile: None,
            origin: Some("http://cli.local/".to_string()),
            space: None,
            session: None,
            json: false,
        };
        let env = EnvLayer {
            profile: Some("work".to_string()),
            origin: Some("http://env.local".to_string()),
            space: Some("sp-env".to_string()),
            session: None,
            output: Some(OutputFormat::Json),
            token: Some("tok".to_string()),
        };
        let prof = ProfileLayer {
            profile_name: "work".to_string(),
            default_profile: Some("personal".to_string()),
            config: ProfileConfig {
                origin: Some("http://prof.local".to_string()),
                space: Some("sp-prof".to_string()),
                session: Some("sess-prof".to_string()),
                store: None,
                token_command: None,
            },
        };
        let layers: Vec<Box<dyn Layer>> = vec![
            Box::new(cli),
            Box::new(env),
            Box::new(prof),
            Box::new(DefaultsLayer),
        ];

        let cfg = resolve(&layers);
        assert_eq!(cfg.profile.value, "work");
        assert_eq!(cfg.profile.source, "env");
        assert_eq!(cfg.origin.value, "http://cli.local");
        assert_eq!(cfg.origin.source, "cli");
        assert_eq!(cfg.space.as_ref().unwrap().value, "sp-env");
        assert_eq!(cfg.space.as_ref().unwrap().source, "env");
        assert_eq!(cfg.session.as_ref().unwrap().value, "sess-prof");
        assert_eq!(cfg.session.as_ref().unwrap().source, "profile:work");
        assert_eq!(cfg.output.value, OutputFormat::Json);
        assert_eq!(cfg.output.source, "env");
        assert_eq!(cfg.env_token.as_deref(), Some("tok"));
    }

    #[test]
    fn falls_back_to_defaults() {
        let layers: Vec<Box<dyn Layer>> = vec![Box::new(DefaultsLayer)];
        let cfg = resolve(&layers);
        assert_eq!(cfg.profile.value, DEFAULT_PROFILE);
        assert_eq!(cfg.origin.value, DEFAULT_ORIGIN);
        assert!(cfg.space.is_none());
        assert!(cfg.session.is_none());
        assert_eq!(cfg.output.value, OutputFormat::Text);
    }
}
