use std::{
    collections::HashMap,
    io::{self, BufRead, BufReader, Write},
    path::{Path, PathBuf},
};

use anyhow::Context as _;
use serde::Deserialize;
use serde_json::json;

#[cfg(test)]
pub(crate) use super::config::parse_tab_bar_mode;
pub use super::config::{TabBarMode, tab_bar_mode};
use super::connect;
use crate::{
    sessions::orb::Look,
    term::status::{HERDR, Record, State},
};

/// Running agent summary attached to a herdr tab.
#[derive(Clone, Debug, PartialEq)]
pub struct TabAgent {
    pub app: String,
    pub look: Look,
}

/// One herdr tab inside the focused workspace.
#[derive(Clone, Debug, PartialEq)]
pub struct HerdrTab {
    pub tab_id: String,
    pub workspace_id: String,
    pub number: usize,
    pub label: String,
    pub custom_label: Option<String>,
    pub pane_id: Option<String>,
    pub cwd: Option<PathBuf>,
    pub focused: bool,
    pub pane_count: usize,
    pub agent: Option<TabAgent>,
    pub agent_title: Option<String>,
    pub ssh_host: Option<String>,
    pub agents_hover: Vec<String>,
}

/// One herdr workspace.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HerdrWorkspace {
    pub workspace_id: String,
    pub number: usize,
    pub label: String,
    pub focused: bool,
}

/// Cell-space rectangle of one visible herdr pane in the focused tab.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PaneRect {
    pub x: usize,
    pub y: usize,
    pub width: usize,
    pub height: usize,
}

/// Scrollbar metrics of herdr's focused pane from `session.snapshot`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HerdrScroll {
    pub pane_id: String,
    pub offset_from_bottom: usize,
    pub max_offset_from_bottom: usize,
    pub viewport_rows: usize,
}

/// Live herdr snapshot used by the left sidebar and terminal cropping.
#[derive(Clone, Debug, PartialEq)]
pub struct HerdrState {
    pub socket: PathBuf,
    pub workspace_id: String,
    pub workspace_label: String,
    pub focused_tab_id: Option<String>,
    pub focused_pane_id: Option<String>,
    pub tabs: Vec<HerdrTab>,
    pub workspaces: Vec<HerdrWorkspace>,
    pub pane_rects: Vec<PaneRect>,
    pub focused_scroll: Option<HerdrScroll>,
    pub bar: TabBarMode,
}

impl HerdrState {
    /// Whether herdr currently paints a bottom tab bar row.
    pub fn hides_bottom_row(&self) -> bool {
        match self.bar {
            TabBarMode::BottomAlways => !self.tabs.is_empty(),
            TabBarMode::BottomMulti => self.tabs.len() > 1,
            TabBarMode::Other => false,
        }
    }
}

/// Focused pane metadata returned by `session.snapshot`.
#[derive(Clone, Debug)]
pub struct PaneSnapshot {
    pub pane_id: String,
    pub cwd: Option<PathBuf>,
    pub foreground_cwd: Option<PathBuf>,
    pub title: Option<String>,
}

#[derive(Deserialize)]
struct Reply {
    result: Option<Snapshot>,
    error: Option<Failure>,
}

#[derive(Deserialize)]
struct Snapshot {
    snapshot: Session,
}

#[derive(Deserialize)]
struct Session {
    focused_workspace_id: Option<String>,
    focused_tab_id: Option<String>,
    focused_pane_id: Option<String>,
    #[serde(default)]
    workspaces: Vec<WorkspaceRow>,
    #[serde(default)]
    tabs: Vec<TabRow>,
    panes: Vec<PaneRow>,
    #[serde(default)]
    layouts: Vec<LayoutRow>,
    #[serde(default)]
    agents: Vec<AgentRow>,
}

#[derive(Deserialize)]
struct LayoutRow {
    #[serde(default)]
    tab_id: String,
    #[serde(default)]
    panes: Vec<LayoutPane>,
}

#[derive(Deserialize)]
struct LayoutPane {
    rect: LayoutRect,
}

#[derive(Deserialize)]
struct LayoutRect {
    x: usize,
    y: usize,
    width: usize,
    height: usize,
}

#[derive(Deserialize)]
struct WorkspaceRow {
    workspace_id: String,
    #[serde(default)]
    number: usize,
    #[serde(default)]
    label: String,
    #[serde(default)]
    focused: bool,
}

#[derive(Deserialize)]
struct TabRow {
    tab_id: String,
    workspace_id: String,
    #[serde(default)]
    number: usize,
    #[serde(default)]
    label: String,
    #[serde(default)]
    focused: bool,
    #[serde(default)]
    pane_count: usize,
}

#[derive(Deserialize)]
struct PaneScrollRow {
    #[serde(default)]
    offset_from_bottom: usize,
    #[serde(default)]
    max_offset_from_bottom: usize,
    #[serde(default)]
    viewport_rows: usize,
}

#[derive(Deserialize)]
struct PaneRow {
    pane_id: String,
    #[serde(default)]
    tab_id: String,
    cwd: Option<PathBuf>,
    foreground_cwd: Option<PathBuf>,
    #[serde(default)]
    focused: bool,
    terminal_title: Option<String>,
    terminal_title_stripped: Option<String>,
    scroll: Option<PaneScrollRow>,
}

#[derive(Deserialize)]
struct AgentRow {
    pane_id: String,
    #[serde(default)]
    tab_id: String,
    agent_status: AgentStatus,
    agent: Option<String>,
    display_agent: Option<String>,
    name: Option<String>,
    title: Option<String>,
    terminal_title_stripped: Option<String>,
}

#[derive(Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
enum AgentStatus {
    Idle,
    Working,
    Blocked,
    Done,
    #[default]
    #[serde(other)]
    Unknown,
}

#[derive(Deserialize)]
struct Failure {
    code: String,
    message: String,
}

/// Sends one JSON-RPC request line to `socket` and reads the reply line.
pub fn rpc(socket: &Path, payload: &[u8]) -> anyhow::Result<String> {
    let ask = || -> io::Result<String> {
        let mut stream = connect(socket)?;
        stream.write_all(payload)?;
        let mut reply = String::new();
        BufReader::new(stream).read_line(&mut reply)?;
        Ok(reply)
    };
    ask().with_context(|| format!("herdr: asking {}", socket.display()))
}

/// Sends a fire-and-check JSON-RPC command to `socket`.
fn call(socket: &Path, method: &str, params: serde_json::Value) -> anyhow::Result<()> {
    let mut line = serde_json::to_vec(&json!({
        "id": "elyterminal-ctl",
        "method": method,
        "params": params,
    }))?;
    line.push(b'\n');
    let reply = rpc(socket, &line)?;
    #[derive(Deserialize)]
    struct Ack {
        error: Option<Failure>,
    }
    let ack: Ack = serde_json::from_str(&reply).context("herdr: reply does not parse")?;
    if let Some(Failure { code, message }) = ack.error {
        anyhow::bail!("{code}: {message}");
    }
    Ok(())
}

pub fn focus_tab(socket: &Path, tab_id: &str) -> anyhow::Result<()> {
    call(socket, "tab.focus", json!({ "tab_id": tab_id }))
}

pub fn create_tab(socket: &Path, workspace_id: &str, cwd: Option<&Path>) -> anyhow::Result<()> {
    let cwd = cwd.and_then(|path| path.to_str());
    call(
        socket,
        "tab.create",
        json!({ "workspace_id": workspace_id, "cwd": cwd, "focus": true }),
    )
}

pub fn close_tab(socket: &Path, tab_id: &str) -> anyhow::Result<()> {
    call(socket, "tab.close", json!({ "tab_id": tab_id }))
}

pub fn rename_tab(socket: &Path, tab_id: &str, label: &str) -> anyhow::Result<()> {
    call(
        socket,
        "tab.rename",
        json!({ "tab_id": tab_id, "label": label }),
    )
}

pub fn move_tab(socket: &Path, tab_id: &str, insert_index: usize) -> anyhow::Result<()> {
    call(
        socket,
        "tab.move",
        json!({ "tab_id": tab_id, "insert_index": insert_index }),
    )
}

pub fn focus_workspace(socket: &Path, workspace_id: &str) -> anyhow::Result<()> {
    call(
        socket,
        "workspace.focus",
        json!({ "workspace_id": workspace_id }),
    )
}

pub fn scroll_pane(socket: &Path, pane_id: &str, offset_from_bottom: usize) -> anyhow::Result<()> {
    call(
        socket,
        "pane.scroll",
        json!({
            "pane_id": pane_id,
            "offset_from_bottom": offset_from_bottom,
        }),
    )
}

type TabAgents = (Vec<String>, Option<(String, Option<String>, AgentStatus)>);

/// Parsed `session.snapshot` payload: focused pane info, agent records, and tab state.
pub type FullSnapshot = (Option<PaneSnapshot>, Vec<(String, Record)>, HerdrState);

/// Parses a `session.snapshot` reply into local folder/agents plus full tab state.
pub fn parse_full(socket: &Path, reply: &str, bar: TabBarMode) -> anyhow::Result<FullSnapshot> {
    let reply: Reply = serde_json::from_str(reply).context("its reply does not parse")?;
    if let Some(Failure { code, message }) = reply.error {
        anyhow::bail!("{code}: {message}");
    }
    let session = reply.result.context("its reply holds no result")?.snapshot;
    let pane_by_tab: HashMap<&str, &PaneRow> =
        session.panes.iter().fold(HashMap::new(), |mut map, pane| {
            map.entry(pane.tab_id.as_str())
                .and_modify(|existing| {
                    if pane.focused {
                        *existing = pane;
                    }
                })
                .or_insert(pane);
            map
        });
    let mut agents_by_tab: HashMap<&str, TabAgents> = HashMap::new();
    for agent in &session.agents {
        let who = agent
            .name
            .as_deref()
            .or(agent.display_agent.as_deref())
            .or(agent.agent.as_deref())
            .unwrap_or("agent");
        let title = agent
            .terminal_title_stripped
            .as_deref()
            .or(agent.title.as_deref())
            .filter(|t| !t.is_empty());
        let line = match title {
            Some(title) => format!("{who}: {title}"),
            None => format!("{who} ({})", status_label(agent.agent_status)),
        };
        let app_name = agent
            .agent
            .as_deref()
            .or(agent.display_agent.as_deref())
            .unwrap_or("agent")
            .to_string();
        let entry = agents_by_tab
            .entry(agent.tab_id.as_str())
            .or_insert_with(|| (Vec::new(), None));
        entry.0.push(line);
        if entry.1.is_none() || agent.agent_status != AgentStatus::Idle {
            entry.1 = Some((app_name, title.map(str::to_string), agent.agent_status));
        }
    }
    let active_ws = session
        .focused_workspace_id
        .clone()
        .or_else(|| {
            session
                .workspaces
                .iter()
                .find(|ws| ws.focused)
                .map(|ws| ws.workspace_id.clone())
        })
        .or_else(|| session.workspaces.first().map(|ws| ws.workspace_id.clone()))
        .unwrap_or_default();
    let ws_label = session
        .workspaces
        .iter()
        .find(|ws| ws.workspace_id == active_ws)
        .map(|ws| ws.label.clone())
        .unwrap_or_default();
    let tabs = session
        .tabs
        .into_iter()
        .filter(|tab| active_ws.is_empty() || tab.workspace_id == active_ws)
        .map(|tab| {
            let pane = pane_by_tab.get(tab.tab_id.as_str()).copied();
            let (agents_hover, top_agent) = agents_by_tab
                .remove(tab.tab_id.as_str())
                .unwrap_or_default();
            let agent_title = top_agent
                .as_ref()
                .and_then(|(_, title, _)| title.clone())
                .or_else(|| {
                    top_agent.as_ref()?;
                    pane.and_then(|pane| {
                        pane.terminal_title_stripped
                            .as_deref()
                            .or(pane.terminal_title.as_deref())
                            .filter(|t| !t.is_empty() && *t != tab.label)
                            .map(str::to_string)
                    })
                });
            let agent = top_agent.and_then(|(app, _, status)| {
                status_look(status).map(|look| TabAgent { app, look })
            });
            let custom_label = strip_tab_prefix(&tab.label);
            HerdrTab {
                tab_id: tab.tab_id,
                workspace_id: tab.workspace_id,
                number: tab.number,
                label: tab.label,
                custom_label,
                pane_id: pane.map(|p| p.pane_id.clone()),
                cwd: pane.and_then(|p| p.cwd.clone()),
                focused: tab.focused,
                pane_count: tab.pane_count,
                agent,
                agent_title,
                ssh_host: None,
                agents_hover,
            }
        })
        .collect();
    let workspaces = session
        .workspaces
        .into_iter()
        .map(|ws| HerdrWorkspace {
            workspace_id: ws.workspace_id,
            number: ws.number,
            label: ws.label,
            focused: ws.focused,
        })
        .collect();
    let records = records(session.agents);
    let focused_scroll = session
        .panes
        .iter()
        .find(|pane| {
            session
                .focused_pane_id
                .as_deref()
                .map_or(pane.focused, |id| pane.pane_id == id)
        })
        .and_then(|pane| {
            let s = pane.scroll.as_ref()?;
            Some(HerdrScroll {
                pane_id: pane.pane_id.clone(),
                offset_from_bottom: s.offset_from_bottom,
                max_offset_from_bottom: s.max_offset_from_bottom,
                viewport_rows: s.viewport_rows.max(1),
            })
        });
    let focused_pane = match session.focused_pane_id.as_ref() {
        Some(id) => {
            let pane = session
                .panes
                .into_iter()
                .find(|pane| pane.pane_id == *id)
                .with_context(|| format!("its focused pane {id} is not among its panes"))?;
            if let Some(cwd) = &pane.cwd {
                anyhow::ensure!(
                    cwd.is_absolute(),
                    "pane {id}'s folder {} is relative",
                    cwd.display()
                );
            }
            Some(PaneSnapshot {
                pane_id: pane.pane_id,
                cwd: pane.cwd,
                foreground_cwd: pane.foreground_cwd,
                title: pane.terminal_title_stripped.or(pane.terminal_title),
            })
        }
        None => None,
    };
    let pane_rects = session
        .layouts
        .iter()
        .find(|layout| {
            session
                .focused_tab_id
                .as_deref()
                .is_some_and(|id| layout.tab_id == id)
        })
        .or_else(|| session.layouts.first())
        .map(|layout| {
            layout
                .panes
                .iter()
                .filter(|pane| pane.rect.width > 0 && pane.rect.height > 0)
                .map(|pane| PaneRect {
                    x: pane.rect.x,
                    y: pane.rect.y,
                    width: pane.rect.width,
                    height: pane.rect.height,
                })
                .collect()
        })
        .unwrap_or_default();
    let state = HerdrState {
        socket: socket.to_path_buf(),
        workspace_id: active_ws,
        workspace_label: ws_label,
        focused_tab_id: session.focused_tab_id,
        focused_pane_id: session.focused_pane_id,
        tabs,
        workspaces,
        pane_rects,
        focused_scroll,
        bar,
    };
    Ok((focused_pane, records, state))
}

fn strip_tab_prefix(label: &str) -> Option<String> {
    let trimmed = label.trim();
    if trimmed.is_empty() || trimmed.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let rest = match trimmed.split_once(' ') {
        Some((head, tail)) if !head.is_empty() && head.bytes().all(|b| b.is_ascii_digit()) => {
            tail.trim()
        }
        _ => trimmed,
    };
    (!rest.is_empty()).then(|| rest.to_string())
}

fn status_look(status: AgentStatus) -> Option<Look> {
    match status {
        AgentStatus::Working => Some(Look::Working(None)),
        AgentStatus::Blocked => Some(Look::Waiting),
        AgentStatus::Done => Some(Look::Done),
        AgentStatus::Idle => Some(Look::Idle),
        AgentStatus::Unknown => None,
    }
}

fn status_label(status: AgentStatus) -> &'static str {
    match status {
        AgentStatus::Idle => "idle",
        AgentStatus::Working => "working",
        AgentStatus::Blocked => "waiting",
        AgentStatus::Done => "done",
        AgentStatus::Unknown => "unknown",
    }
}

fn records(agents: Vec<AgentRow>) -> Vec<(String, Record)> {
    let record = |agent: AgentRow| {
        let state = match agent.agent_status {
            AgentStatus::Idle => State::Idle,
            AgentStatus::Working => State::Working,
            AgentStatus::Blocked => State::Blocked,
            AgentStatus::Done => State::Done,
            AgentStatus::Unknown => return None,
        };
        let record = Record {
            state,
            kind: None,
            progress: None,
            app: agent.agent,
            title: agent.name.or(agent.display_agent),
            msg: agent.terminal_title_stripped.or(agent.title),
        };
        Some((format!("{HERDR}{}", agent.pane_id), record))
    };
    agents.into_iter().filter_map(record).collect()
}
