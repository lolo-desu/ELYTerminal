use std::{fs, path::Path};

/// Whether herdr draws its own tab bar at the bottom of the terminal.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TabBarMode {
    BottomAlways,
    BottomMulti,
    Other,
}

/// Reads herdr's `tab_bar_position` and `hide_tab_bar_when_single_tab` from its config.
pub fn tab_bar_mode(config_path: Option<&Path>) -> TabBarMode {
    let default_path = || dirs::config_dir().map(|dir| dir.join("herdr").join("config.toml"));
    let Some(path) = config_path.map(Path::to_path_buf).or_else(default_path) else {
        return TabBarMode::Other;
    };
    let Ok(text) = fs::read_to_string(path) else {
        return TabBarMode::Other;
    };
    parse_tab_bar_mode(&text)
}

pub(crate) fn parse_tab_bar_mode(text: &str) -> TabBarMode {
    let mut in_ui = false;
    let mut bottom = false;
    let mut hide_single = false;
    for raw in text.lines() {
        let line = raw.split('#').next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            in_ui = line == "[ui]";
            continue;
        }
        if !in_ui {
            continue;
        }
        let Some((key, val)) = line.split_once('=') else {
            continue;
        };
        let (key, val) = (key.trim(), val.trim().trim_matches('"'));
        match key {
            "tab_bar_position" => bottom = val == "bottom",
            "hide_tab_bar_when_single_tab" => hide_single = val == "true",
            _ => {}
        }
    }
    match (bottom, hide_single) {
        (true, false) => TabBarMode::BottomAlways,
        (true, true) => TabBarMode::BottomMulti,
        (false, _) => TabBarMode::Other,
    }
}

/// Parsed herdr prefix shortcut (e.g. `ctrl+x` from `[keys] prefix = "ctrl+x"`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PrefixKey {
    pub control: bool,
    pub alt: bool,
    pub shift: bool,
    pub key: String,
    pub label: String,
}

impl Default for PrefixKey {
    fn default() -> Self {
        parse_prefix_spec("ctrl+b")
    }
}

impl PrefixKey {
    /// Whether `keystroke` matches this configured herdr prefix shortcut.
    pub fn matches(&self, keystroke: &gpui::Keystroke) -> bool {
        let m = &keystroke.modifiers;
        m.control == self.control
            && m.alt == self.alt
            && m.shift == self.shift
            && !m.platform
            && keystroke.key.eq_ignore_ascii_case(&self.key)
    }
}

/// Reads `[keys] prefix` from herdr's `config.toml` (falling back to `ctrl+b`).
pub fn prefix_key(config_path: Option<&Path>) -> PrefixKey {
    let default_path = || dirs::config_dir().map(|dir| dir.join("herdr").join("config.toml"));
    let Some(path) = config_path.map(Path::to_path_buf).or_else(default_path) else {
        return PrefixKey::default();
    };
    let Ok(text) = fs::read_to_string(path) else {
        return PrefixKey::default();
    };
    parse_prefix_key(&text)
}

pub(crate) fn parse_prefix_key(text: &str) -> PrefixKey {
    let mut in_keys = false;
    for raw in text.lines() {
        let line = raw.split('#').next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            in_keys = line == "[keys]";
            continue;
        }
        if !in_keys {
            continue;
        }
        let Some((key, val)) = line.split_once('=') else {
            continue;
        };
        if key.trim() == "prefix" {
            let spec = val.trim().trim_matches('"');
            if !spec.is_empty() {
                return parse_prefix_spec(spec);
            }
        }
    }
    PrefixKey::default()
}

fn parse_prefix_spec(spec: &str) -> PrefixKey {
    let mut control = false;
    let mut alt = false;
    let mut shift = false;
    let mut key = String::new();
    for part in spec.split('+').map(str::trim).filter(|p| !p.is_empty()) {
        match part.to_ascii_lowercase().as_str() {
            "ctrl" | "control" => control = true,
            "alt" | "opt" | "option" => alt = true,
            "shift" => shift = true,
            other => key = other.to_string(),
        }
    }
    if key.is_empty() {
        control = true;
        key = "b".to_string();
    }
    let mut parts = Vec::new();
    if control {
        parts.push("Ctrl".to_string());
    }
    if alt {
        parts.push("Alt".to_string());
    }
    if shift {
        parts.push("Shift".to_string());
    }
    let key_label = if key.len() == 1 {
        key.to_ascii_uppercase()
    } else {
        let mut chars = key.chars();
        match chars.next() {
            Some(first) => format!("{}{}", first.to_ascii_uppercase(), chars.as_str()),
            None => String::new(),
        }
    };
    parts.push(key_label);
    PrefixKey {
        control,
        alt,
        shift,
        key,
        label: parts.join("+"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_custom_prefix_key_from_herdr_config() {
        let cfg = "[ui]\ntab_bar_position = \"bottom\"\n[keys]\nprefix = \"ctrl+x\"\n";
        let pk = parse_prefix_key(cfg);
        assert!(pk.control && !pk.alt && !pk.shift);
        assert_eq!(pk.key, "x");
        assert_eq!(pk.label, "Ctrl+X");
    }

    #[test]
    fn defaults_prefix_key_to_ctrl_b() {
        let pk = parse_prefix_key("[ui]\ntab_bar_position = \"bottom\"\n");
        assert!(pk.control);
        assert_eq!(pk.key, "b");
        assert_eq!(pk.label, "Ctrl+B");
    }
}
