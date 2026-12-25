use std::path::PathBuf;

pub fn config_file() -> Option<PathBuf> {
    root().map(|dir| dir.join("data").join("setting").join("config.yaml"))
}

pub fn voice_file() -> Option<PathBuf> {
    root().map(|dir| dir.join("data").join("setting").join("voice.yaml"))
}

pub fn voice_model_dir() -> Option<PathBuf> {
    root().map(|dir| dir.join("data").join("setting").join("voice-model"))
}

pub fn temp_dir() -> PathBuf {
    root()
        .map(|dir| dir.join("data").join("temp"))
        .unwrap_or_else(|| std::env::temp_dir().join("command-block"))
}

pub(crate) fn root() -> Option<PathBuf> {
    let mut seeds = Vec::new();
    if let Ok(cwd) = std::env::current_dir() {
        seeds.push(cwd);
    }
    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
    {
        seeds.push(dir.to_path_buf());
    }
    for seed in seeds {
        let mut dir = seed;
        for _ in 0..8 {
            if dir.join("data").join("setting").is_dir() {
                return Some(dir);
            }
            if !dir.pop() {
                break;
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_and_cache_use_the_data_tree() {
        let config = config_file().expect("data/setting");
        assert_eq!(
            config.file_name().and_then(|name| name.to_str()),
            Some("config.yaml")
        );
        assert_eq!(
            config
                .parent()
                .and_then(|dir| dir.file_name())
                .and_then(|name| name.to_str()),
            Some("setting")
        );
        assert!(config.is_file());
        let voice = voice_file().expect("voice settings");
        assert_eq!(
            voice.file_name().and_then(|name| name.to_str()),
            Some("voice.yaml")
        );
        let temp = temp_dir();
        assert_eq!(
            temp.file_name().and_then(|name| name.to_str()),
            Some("temp")
        );
        assert_eq!(
            temp.parent()
                .and_then(|dir| dir.file_name())
                .and_then(|name| name.to_str()),
            Some("data")
        );
    }
}
