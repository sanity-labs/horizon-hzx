pub mod layers;
pub mod profile;

use crate::config::layers::{
    resolve, CliFlagsLayer, DefaultsLayer, EnvLayer, Layer, ProfileLayer, ResolvedConfig,
    DEFAULT_PROFILE,
};
use crate::config::profile::ConfigFile;
use crate::error::Result;
use crate::state::paths::AppPaths;

pub fn load_resolved(
    cli: CliFlagsLayer,
    env: EnvLayer,
    paths: &AppPaths,
) -> Result<(ConfigFile, ResolvedConfig)> {
    let config_file = ConfigFile::load(&paths.config_file())?;

    // Determine which profile name to read from config.toml (CLI > Env > default_profile > "default").
    let active_profile_name = cli
        .profile
        .clone()
        .or_else(|| env.profile.clone())
        .or_else(|| config_file.default_profile.clone())
        .unwrap_or_else(|| DEFAULT_PROFILE.to_string());

    let profile_cfg = config_file
        .profiles
        .get(&active_profile_name)
        .cloned()
        .unwrap_or_default();

    let profile_layer = ProfileLayer {
        profile_name: active_profile_name,
        default_profile: config_file.default_profile.clone(),
        config: profile_cfg,
    };

    // Ordered resolution layers:
    // 1. CLI flags
    // 2. Environment
    // 3. (reserved for future `.horizon` project file — intentionally omitted in v1)
    // 4. Profile section in config.toml
    // 5. Built-in defaults
    let layer_stack: Vec<Box<dyn Layer>> = vec![
        Box::new(cli),
        Box::new(env),
        Box::new(profile_layer),
        Box::new(DefaultsLayer),
    ];

    let resolved = resolve(&layer_stack);
    Ok((config_file, resolved))
}
