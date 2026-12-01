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
