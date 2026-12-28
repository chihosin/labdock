//! Operator terminal. No device I/O.
mod console;
pub(crate) use console::ConsoleView;
mod keys;
mod layout;
mod paint;
use crate::{Result, labels::LabelEdit};
use base64::{Engine, engine::general_purpose::STANDARD};
use keys::{Input, Key};
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    io::{self, IsTerminal, Write},
    time::Duration,
};

pub fn interactive() -> bool {
    io::stdin().is_terminal() && io::stdout().is_terminal()
}

use std::{os::fd::AsFd, sync::mpsc};

struct Terminal {
    original: libc::termios,
    output: Option<mpsc::SyncSender<String>>,
    finished: mpsc::Receiver<()>,
}
impl Terminal {
    fn enter() -> io::Result<Self> {
        let mut out = std::fs::File::from(io::stdout().as_fd().try_clone_to_owned()?);
        let mut original = unsafe { std::mem::zeroed() };
        if unsafe { libc::tcgetattr(0, &mut original) } != 0 {
            return Err(io::Error::last_os_error());
        }
        let mut raw = original;
        raw.c_lflag &= !(libc::ICANON | libc::ECHO | libc::ISIG | libc::IEXTEN);
        raw.c_iflag &= !(libc::IXON | libc::ICRNL);
        raw.c_cc[libc::VMIN] = 1;
        raw.c_cc[libc::VTIME] = 0;
        if unsafe { libc::tcsetattr(0, libc::TCSANOW, &raw) } != 0 {
            return Err(io::Error::last_os_error());
        }
        // A paused PTY must never stall the single-threaded service. Keep only
        // one queued frame and retry the current view on the next tick.
        let (tx, rx) = mpsc::sync_channel::<String>(1);
        let (done, finished) = mpsc::channel();
        let terminal = Self {
            original,
            output: Some(tx),
            finished,
        };
        std::thread::Builder::new()
            .name("terminal".into())
            .spawn(move || {
                let _ = out.write_all(b"\x1b[?1049h\x1b[?25l");
                for frame in rx {
                    if out.write_all(frame.as_bytes()).is_err() {
                        break;
                    }
                }
                let _ = out.write_all(b"\x1b[0m\x1b[?25h\x1b[?1049l");
                let _ = done.send(());
            })?;
        Ok(terminal)
    }
    fn send(&self, frame: String) -> io::Result<bool> {
        match self.output.as_ref().unwrap().try_send(frame) {
            Ok(()) => Ok(true),
            Err(mpsc::TrySendError::Full(_)) => Ok(false),
            Err(mpsc::TrySendError::Disconnected(_)) => Err(io::ErrorKind::BrokenPipe.into()),
        }
    }
    fn size() -> (usize, usize) {
        let mut size: libc::winsize = unsafe { std::mem::zeroed() };
        unsafe { libc::ioctl(1, libc::TIOCGWINSZ, &mut size) };
        if size.ws_row == 0 || size.ws_col == 0 {
            return (24, 80);
        }
        (size.ws_row as usize, size.ws_col as usize)
    }
    fn read(&self, input: &mut Input) -> io::Result<()> {
        let mut p = libc::pollfd {
            fd: 0,
            events: libc::POLLIN,
            revents: 0,
        };
        let mut bytes = [0u8; 256];
        let n = match unsafe { libc::poll(&mut p, 1, 0) } {
            0 => return Ok(()),
            -1 => -1,
            _ => unsafe { libc::read(0, bytes.as_mut_ptr().cast(), bytes.len()) },
        };
        if n < 0 {
            let error = io::Error::last_os_error();
            return match error.kind() {
                io::ErrorKind::Interrupted | io::ErrorKind::WouldBlock => Ok(()),
                _ => Err(error),
            };
        }
        if n == 0 {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        input.feed(&bytes[..n as usize]);
        Ok(())
    }
}
impl Drop for Terminal {
    fn drop(&mut self) {
        drop(self.output.take());
        let _ = self.finished.recv_timeout(Duration::from_millis(300));
        // TCSAFLUSH waits for output to drain. A suspended PTY reader may
        // never resume, so restore immediately and discard only keyboard input.
        unsafe {
            libc::tcsetattr(0, libc::TCSANOW, &self.original);
            libc::tcflush(0, libc::TCIFLUSH);
        }
    }
}

pub enum Action {
    Console(Value),
    Quit,
    Drain,
    Refresh,
    Start,
    Edit(String, LabelEdit),
    Publish(String, bool),
    Restart,
    Client(Value),
}
#[derive(PartialEq, Clone, Copy)]
pub enum Mode {
    Select,
    Owner,
    Viewer,
}
enum Prompt {
    Search(String, usize),
    Labels {
        id: String,
        alias: String,
        board: String,
        editing_board: bool,
    },
}
struct Event {
    at: time::OffsetDateTime,
    message: String,
}

pub struct Panel {
    term: Option<Terminal>,
    mode: Mode,
    automatic: bool,
    endpoint: String,
    tab: usize,
    cursor: [usize; 3],
    page: [usize; 3],
    keys: Input,
    follow: bool,
    stale: bool,
    help: bool,
    offset: usize,
    rates: VecDeque<[f64; 2]>,
    sampled: Option<std::time::Instant>,
    instance: String,
    filter: String,
    prompt: Option<Prompt>,
    pub revision: String,
    pub network: String,
    pub pending: bool,
    pub unpaired: bool,
    clients: Option<Vec<Value>>,
    client_id: String,
    client_pos: usize,
    client_page: bool,
    scan_failed: bool,
    pub publishable: bool,
    confirm: Option<Action>,
    draft_revision: Option<String>,
    selected: BTreeSet<String>,
    folded: BTreeSet<String>,
    inspect: Option<String>,
    rows: Vec<Value>,
    tasks: Vec<Value>,
    log: VecDeque<Event>,
    draining: bool,
    notice: String,
    previous: String,
    rendered: Option<(usize, usize)>,
}
fn clean(text: &str) -> String {
    text.chars().filter(|c| !c.is_control()).take(160).collect()
}
fn field(row: &Value, key: &str) -> String {
    clean(row[key].as_str().unwrap_or(""))
}
fn group(row: &Value) -> String {
    if row["group_id"].is_string() {
        field(row, "group_id")
    } else {
        field(row, "id")
    }
}
fn board_label(row: &Value) -> String {
    if row["kind"] == "probe" && row.get("grant").is_some() {
        field(row, "board_label")
    } else {
        field(row, "board")
    }
}
fn title(row: &Value) -> String {
    let alias = field(row, "alias");
    if alias.is_empty() {
        field(row, "id")
    } else {
        alias
    }
}
impl Panel {
    pub fn new(mode: Mode, endpoint: &str) -> Result<Self> {
        let mut panel = Self {
            term: Some(Terminal::enter()?),
            mode,
            automatic: false,
            endpoint: clean(endpoint),
            tab: 0,
            cursor: [0; 3],
            page: [1; 3],
            keys: Input::default(),
            follow: true,
            stale: false,
            help: false,
            offset: 0,
            rates: VecDeque::new(),
            sampled: None,
            instance: String::new(),
            filter: String::new(),
            prompt: None,
            network: String::new(),
            revision: String::new(),
            pending: false,
            unpaired: false,
            clients: None,
            client_id: String::new(),
            client_pos: 0,
            client_page: false,
            scan_failed: false,
            publishable: false,
            confirm: None,
            draft_revision: None,
            selected: BTreeSet::new(),
            folded: BTreeSet::new(),
            inspect: None,
            rows: vec![],
            tasks: vec![],
            log: VecDeque::new(),
            draining: false,
            notice: String::new(),
            previous: String::new(),
            rendered: None,
        };
        panel.event(match mode {
            Mode::Viewer => "Connecting",
            Mode::Owner => "Listening",
            Mode::Select => "Selecting interfaces",
        });
        Ok(panel)
    }
    pub fn event(&mut self, msg: &str) {
        self.rendered = None;
        let message = clean(msg);
        if self.log.front().is_some_and(|m| m.message == message) {
            return;
        }
        self.log.push_front(Event {
            at: time::OffsetDateTime::now_utc(),
            message,
        });
        self.log.truncate(100);
        if self.cursor[2] > 0 {
            self.cursor[2] = (self.cursor[2] + 1).min(self.log.len() - 1)
        }
    }
    fn managed(&self) -> bool {
        self.mode == Mode::Viewer && !self.revision.is_empty()
    }
    pub fn revision(&mut self, revision: String) {
        if self.revision != revision {
            self.rendered = None;
            self.revision = revision;
        }
    }
    pub fn path(&mut self, path: String) {
        if path != self.network {
            self.network = path;
            self.rendered = None;
        }
    }
    pub fn update(&mut self, inv: &Value) {
        let previous = self
            .clients
            .as_ref()
            .and_then(|r| r.get(self.client_pos))
            .map(|r| field(r, "id"));
        self.clients = inv["clients"].as_array().cloned();
        self.client_id = field(inv, "client_id");
        if let Some(rows) = &self.clients {
            self.client_pos = rows
                .iter()
                .position(|r| previous.as_ref().is_some_and(|id| r["id"] == *id))
                .unwrap_or(0);
        } else {
            self.client_page = false;
        }
        self.rendered = None;
        if self.stale {
            self.event("Snapshot restored");
            self.stale = false;
        }
        self.automatic = inv["mode"] == "auto";
        let instance = field(inv, "instance_id");
        if instance != self.instance {
            if !self.instance.is_empty() {
                self.event("Service restarted");
                self.rates.clear();
                self.sampled = None;
                self.follow = true;
                self.inspect = None;
            }
            if self.instance.is_empty() && self.mode == Mode::Viewer {
                self.event("Attached");
            }
            self.instance = instance;
        }
        let focus = self.device().map(|r| field(r, "id"));
        let task = self.task().map(|r| field(r, "id"));
        if inv["draining"] == false {
            self.draining = false;
        }
        let mut rows = inv["interfaces"].as_array().cloned().unwrap_or_default();
        rows.sort_by_cached_key(|r| {
            let route = field(r, "usb_path");
            let path = route.split_once('-').map(|(bus, ports)| {
                (
                    bus.to_owned(),
                    ports
                        .split('.')
                        .filter_map(|v| v.parse::<u8>().ok())
                        .collect::<Vec<_>>(),
                )
            });
            (
                path.is_none(),
                path,
                group(r),
                r["kind"] == "probe",
                field(r, "id"),
            )
        });
        // Expose a physical board once. Space still reveals any separate probe lease.
        for r in &rows {
            if r["kind"] == "probe"
                && r["usb_functions"].is_array()
                && !self.rows.iter().any(|old| old["id"] == r["id"])
            {
                self.folded.insert(group(r));
            }
        }
        let tasks = inv["tasks"].as_array().cloned().unwrap_or_default();
        let mut events = vec![];
        for old in &self.rows {
            if !rows.iter().any(|r| r["id"] == old["id"]) {
                let id = group(old);
                if !rows.iter().any(|r| group(r) == id) {
                    self.folded.remove(&id);
                }
                events.push(format!("{}  removed", title(old)))
            }
        }
        for (old, new) in [(&self.rows, &rows), (&self.tasks, &tasks)] {
            for r in new {
                if old.iter().find(|o| o["id"] == r["id"]).is_some_and(|o| {
                    o["state"] != r["state"]
                        || o["operation"] != r["operation"]
                        || o["published"] != r["published"]
                        || o["alias"] != r["alias"]
                }) || (r.get("kind").is_none() && !old.iter().any(|o| o["id"] == r["id"]))
                {
                    if r.get("kind").is_none() {
                        events.push(format!(
                            "{}  {}  {}  {}",
                            field(r, "state"),
                            field(r, "interface"),
                            field(r, "message"),
                            field(r, "id")
                        ));
                    } else {
                        events.push(format!(
                            "{}  {}  {}  {}",
                            title(r),
                            if r["published"] == false {
                                "paused".into()
                            } else {
                                field(r, "state")
                            },
                            field(r, "operation"),
                            field(r, "controller")
                        ));
                    }
                }
            }
        }
        for e in events {
            self.event(&e)
        }
        if self
            .sampled
            .is_none_or(|t| t.elapsed() >= Duration::from_millis(900))
        {
            self.sampled = Some(std::time::Instant::now());
            self.rates.push_back(layout::rates(&rows));
            if self.rates.len() > 112 {
                self.rates.pop_front();
            }
        }
        self.rows = rows;
        self.tasks = tasks;
        if let Some(history) = inv["history"].as_array() {
            self.tasks.extend(history.iter().cloned());
        }
        if inv["draining"] == true && !self.draining {
            self.draining = true;
            self.event("Admission closed")
        }
        if let Some(id) = focus
            && let Some(i) = self.visible().iter().position(|r| r["id"] == id)
        {
            self.cursor[0] = i
        }
        if self.follow {
            self.cursor[1] = 0;
        } else if let Some(id) = task
            && let Some(i) = self.tasks.iter().position(|r| r["id"] == id)
        {
            self.cursor[1] = i;
        }
        self.clamp();
    }
    fn visible(&self) -> Vec<&Value> {
        let filter = self.filter.to_lowercase();
        let matched = self
            .rows
            .iter()
            .filter(|r| {
                filter.is_empty()
                    || [
                        "id",
                        "group_id",
                        "usb_path",
                        "alias",
                        "board",
                        "board_label",
                        "name",
                        "path",
                        "kind",
                        "controller",
                        "state",
                        "operation",
                    ]
                    .iter()
                    .any(|k| field(r, k).to_lowercase().contains(&filter))
            })
            .map(group)
            .collect::<BTreeSet<_>>();
        let mut seen = BTreeSet::new();
        self.rows
            .iter()
            .filter(|r| {
                let id = group(r);
                matched.contains(&id) && (!self.folded.contains(&id) || seen.insert(id))
            })
            .collect()
    }
    fn device(&self) -> Option<&Value> {
        self.visible().get(self.cursor[0]).copied()
    }
    fn task(&self) -> Option<&Value> {
        self.tasks.get(self.cursor[1])
    }
    fn clamp(&mut self) {
        for (i, n) in [self.visible().len(), self.tasks.len(), self.log.len()]
            .into_iter()
            .enumerate()
        {
            self.cursor[i] = self.cursor[i].min(n.saturating_sub(1));
        }
    }
    pub fn scan_failed(&mut self, failed: bool) {
        if failed != self.scan_failed {
            self.event(if failed {
                "USB scan failed"
            } else {
                "USB scan restored"
            });
            self.scan_failed = failed;
        }
    }
    pub fn unavailable(&mut self) {
        if !self.stale {
            self.event("Snapshot unavailable · retrying");
        }
        self.stale = true;
    }
    pub fn finish_edit(&mut self, msg: &str) {
        self.prompt = None;
        self.message(msg);
    }
    fn toggle_selection(&mut self) {
        if let Some(id) = self.device().map(|r| field(r, "id"))
            && !self.selected.remove(&id)
        {
            self.selected.insert(id);
        }
    }
    fn fold(&mut self) {
        let Some(id) = self.device().map(group) else {
            return;
        };
        if let Some(first) = self.visible().iter().position(|r| group(r) == id) {
            if !self.folded.remove(&id) && self.rows.iter().filter(|r| group(r) == id).count() > 1 {
                self.folded.insert(id);
            }
            self.cursor[0] = first;
        }
    }
    fn edit_key(&mut self, key: Key) -> Option<Action> {
        let prompt = self.prompt.as_mut()?;
        self.notice.clear();
        let (value, max) = match prompt {
            Prompt::Search(previous, pos) => {
                match key {
                    Key::Escape => {
                        self.filter = std::mem::take(previous);
                        self.cursor[0] = *pos;
                        self.prompt = None;
                        return None;
                    }
                    Key::Text('\r' | '\n') => {
                        self.prompt = None;
                        return None;
                    }
                    _ => {}
                }
                self.cursor[0] = 0;
                (&mut self.filter, 80)
            }
            Prompt::Labels {
                id,
                alias,
                board,
                editing_board,
            } => {
                match key {
                    Key::Escape => {
                        self.prompt = None;
                        return None;
                    }
                    Key::Text('\t') => {
                        *editing_board = !*editing_board;
                        return None;
                    }
                    Key::Text('\r' | '\n') => {
                        if !self.rows.iter().any(|r| r["id"] == *id) {
                            self.notice = "Interface changed · Esc to cancel".into();
                            return None;
                        }
                        return Some(Action::Edit(
                            id.clone(),
                            LabelEdit {
                                alias: alias.trim().into(),
                                board: Some(board.trim().into()),
                            },
                        ));
                    }
                    _ => {}
                }
                if *editing_board {
                    (board, 128)
                } else {
                    (alias, 80)
                }
            }
        };
        match key {
            Key::Text('\x7f' | '\x08') => {
                value.pop();
            }
            Key::Text('\x15') => value.clear(),
            Key::Text(c) if !c.is_control() && value.chars().count() < max => value.push(c),
            _ => (),
        }
        None
    }
    fn navigate(&mut self, key: Key) {
        let dialog = self.inspect.is_some() || self.help;
        if !dialog && self.tab == 1 {
            self.follow = false;
        }
        let step = if dialog {
            Terminal::size().0.saturating_sub(7).clamp(1, 16)
        } else {
            self.page[self.tab].max(1)
        };
        let pos = if dialog {
            &mut self.offset
        } else {
            &mut self.cursor[self.tab]
        };
        *pos = match key {
            Key::Home => 0,
            Key::End => usize::MAX,
            Key::PageUp => pos.saturating_sub(step),
            Key::PageDown => pos.saturating_add(step),
            Key::Up | Key::Text('k' | '\x10') => pos.saturating_sub(1),
            _ => pos.saturating_add(1),
        };
    }
    fn client_key(&mut self, key: Key) {
        use Key::*;
        let Some(rows) = &self.clients else { return };
        let last = rows.len().saturating_sub(1);
        match key {
            Escape | Text('4') => self.client_page = false,
            Up | Text('k') => self.client_pos = self.client_pos.saturating_sub(1),
            Down | Text('j') => self.client_pos = (self.client_pos + 1).min(last),
            Home => self.client_pos = 0,
            End => self.client_pos = last,
            Text(c @ ('a' | 'A' | 'd' | 'D')) if !self.pending && !self.stale && !self.draining => {
                let Some(row) = rows.get(self.client_pos) else {
                    return;
                };
                if row["id"] == self.client_id {
                    self.notice =
                        "Revoke this computer from another paired computer or the host".into();
                    return;
                }
                let pending = row["code"].is_string();
                let action = match (pending, c.to_ascii_lowercase()) {
                    (true, 'a') => "approve",
                    (true, 'd') => "reject",
                    (false, 'd') => "revoke",
                    _ => return,
                };
                let who = if pending {
                    field(row, "code")
                } else {
                    field(row, "name")
                };
                self.notice = format!("Y confirm · Esc cancel   {action} {who}");
                self.confirm = Some(Action::Client(
                    serde_json::json!({"action":action,"id":row["id"],"code":row["code"]}),
                ));
                self.draft_revision = Some(self.revision.clone());
            }
            _ => {}
        }
    }

    pub async fn console(&mut self, addr: &str, selection: Value) -> Result<()> {
        self.keys = Input::default();
        drop(self.term.take());
        let result = crate::console::from_dashboard(addr, selection).await;
        self.term = Some(Terminal::enter()?);
        self.previous.clear();
        self.rendered = None;
        match result {
            Ok(()) => self.message("Console detached"),
            Err(e) => self.message(&format!("Console: {}", clean(&e.to_string()))),
        }
        Ok(())
    }

    fn monitor_target(row: Option<&Value>) -> std::result::Result<&Value, &'static str> {
        let row = row.ok_or("No device selected")?;
        if row["kind"] != "serial"
            || row["published"] == false
            || row["state"] != "online"
            || row["pending"] == true
        {
            return Err("Choose an online serial interface");
        }
        let session = &row["console"]["session"];
        if !session.is_string() && row["operation"].is_string() {
            return Err("Busy · exclusive operation");
        }
        Ok(row)
    }

    pub fn tick(&mut self) -> Result<Option<Action>> {
        use Key::*;
        self.term.as_ref().unwrap().read(&mut self.keys)?;
        while let Some(key) = self.keys.next() {
            self.rendered = None;
            if let Some(action) = self.confirm.take() {
                self.notice.clear();
                if matches!(key, Text('y' | 'Y')) {
                    if self.draft_revision.as_ref() != Some(&self.revision)
                        || self.stale
                        || self.draining
                    {
                        self.message("State changed · refresh and try again");
                    } else {
                        return Ok(Some(action));
                    }
                }
                continue;
            }
            if self.prompt.is_some() && key != Text('\x03') {
                if let Some(a) = self.edit_key(key) {
                    if self.mode != Mode::Select
                        && (self.draft_revision.as_ref() != Some(&self.revision)
                            || self.stale
                            || self.draining)
                    {
                        self.finish_edit("State changed · reopen editor");
                        continue;
                    }
                    return Ok(Some(a));
                }
                self.clamp();
                continue;
            }
            if self.client_page && !matches!(key, Text('q' | 'Q' | '\x03' | 'r' | 'R')) {
                self.notice.clear();
                self.client_key(key);
                continue;
            }
            self.notice.clear();
            if matches!(
                key,
                Up | Down | PageUp | PageDown | Home | End | Text('j' | 'k' | '\x10' | '\x0e')
            ) {
                self.navigate(key);
                self.clamp();
                continue;
            }
            if self.help || self.inspect.is_some() {
                self.help = false;
                self.inspect = None;
                self.offset = 0;
                if !matches!(
                    key,
                    Next | Previous
                        | Text('1'..='3' | '\t' | '\x03' | 'd' | 't' | 'l' | 'D' | 'T' | 'L')
                ) {
                    continue;
                }
            }
            let select = self.mode == Mode::Select;
            match key {
                Text('q' | 'Q' | '\x03') => {
                    self.prompt = None;
                    if self.mode != Mode::Owner {
                        return Ok(Some(Action::Quit));
                    }
                    if !self.draining {
                        return Ok(Some(Action::Drain));
                    }
                    if !self.busy() {
                        return Ok(Some(Action::Quit));
                    }
                    self.notice = "Waiting for active operations".into();
                }
                Text('?') => {
                    self.help = true;
                    self.offset = 0;
                }
                Text('1' | 'd' | 'D') if !select => self.tab = 0,
                Text('2' | 't' | 'T') if !select => self.tab = 1,
                Text('3' | 'l' | 'L') if !select => self.tab = 2,
                Next | Text('\t') if !select => self.tab = (self.tab + 1) % 3,
                Previous if !select => self.tab = (self.tab + 2) % 3,
                Escape if self.tab == 0 && !self.filter.is_empty() => {
                    let id = self.device().map(|r| field(r, "id"));
                    self.filter.clear();
                    self.cursor[0] = self
                        .visible()
                        .iter()
                        .position(|r| Some(field(r, "id")) == id)
                        .unwrap_or_default();
                }
                Escape if select => return Ok(Some(Action::Quit)),
                Escape if self.tab == 1 => {
                    self.follow = true;
                    self.cursor[1] = 0;
                }
                Escape if self.tab == 2 => self.cursor[2] = 0,
                Text('/') => {
                    self.tab = 0;
                    self.prompt = Some(Prompt::Search(
                        std::mem::take(&mut self.filter),
                        self.cursor[0],
                    ));
                    self.cursor[0] = 0;
                }
                Text('4') if self.clients.is_some() => {
                    self.client_page = true;
                    self.client_pos = 0;
                }
                Text('m' | 'M')
                    if self.mode == Mode::Viewer
                        && self.tab == 0
                        && !self.pending
                        && !self.stale
                        && !self.draining =>
                {
                    match Self::monitor_target(self.device()) {
                        // The console rechecks this selection before opening the port.
                        Ok(row) => {
                            return Ok(Some(Action::Console(serde_json::json!({
                                "interface":row["id"],"instance":self.instance,
                                "identity":row["identity"],"session":row["console"]["session"]
                            }))));
                        }
                        Err(message) => self.message(message),
                    }
                }
                Text('x' | 'X')
                    if self.managed() && !self.pending && !self.stale && !self.draining =>
                {
                    self.draft_revision = Some(self.revision.clone());
                    self.confirm = Some(Action::Restart);
                    self.notice = "Restart LabDock service?  Y confirm · Esc cancel".into();
                }
                Text('p' | 'P')
                    if self.tab == 0
                        && self.publishable
                        && !self.pending
                        && !self.stale
                        && !self.draining =>
                {
                    if let Some(row) = self.device() {
                        let enabled = row["published"] == false;
                        let id = group(row);
                        self.notice = format!(
                            "{} USB device {}?  Y confirm · Esc cancel",
                            if enabled { "Enable" } else { "Pause" },
                            id
                        );
                        self.confirm = Some(Action::Publish(id, enabled));
                        self.draft_revision = Some(self.revision.clone());
                    }
                }
                Text('e' | 'E')
                    if self.tab == 0
                        && (self.mode != Mode::Viewer || self.managed())
                        && !self.pending
                        && !self.stale
                        && !self.draining =>
                {
                    self.draft_revision = Some(self.revision.clone());
                    if let Some(row) = self.device() {
                        self.prompt = Some(Prompt::Labels {
                            id: field(row, "id"),
                            alias: field(row, "alias"),
                            board: board_label(row),
                            editing_board: false,
                        });
                    } else {
                        self.notice = "No device selected".into()
                    }
                }
                Text('r' | 'R') => return Ok(Some(Action::Refresh)),
                Text('c' | 'C') if !select => {
                    let request = format!("\x1b]52;c;{}\x07", STANDARD.encode(&self.endpoint));
                    self.notice = if self.term.as_ref().unwrap().send(request)? {
                        "Copy requested (OSC 52)"
                    } else {
                        "Terminal busy · retry C"
                    }
                    .into();
                }
                Text('\r' | '\n') if self.tab == 1 => {
                    self.inspect = self.task().map(|r| field(r, "id"));
                    if self.inspect.is_some() {
                        self.follow = false;
                        self.offset = 0;
                    }
                }
                Text('\r' | '\n') if self.tab == 2 => {
                    self.inspect = self
                        .log
                        .get(self.cursor[2])
                        .map(|e| format!("{}  {}", e.at, e.message));
                    self.offset = 0;
                }
                Text(' ' | '\r' | '\n') if select => self.toggle_selection(),
                Text(' ') if self.tab == 0 => self.fold(),
                Text('i' | 'I' | '\r' | '\n') if self.tab == 0 => {
                    self.inspect = self.device().map(|r| field(r, "id"));
                    self.offset = 0;
                }
                Start | Text('s' | 'S') if select && !self.stale => {
                    if (1..=32).contains(&self.selected.len()) {
                        let mut aliases = BTreeSet::new();
                        if self
                            .rows
                            .iter()
                            .filter(|r| self.selected.contains(&field(r, "id")))
                            .any(|r| {
                                let alias = field(r, "alias");
                                !alias.is_empty()
                                    && (self.selected.contains(&alias) || !aliases.insert(alias))
                            })
                        {
                            self.notice =
                                "Conflicting alias · edit labels before publishing".into();
                            continue;
                        }
                        return Ok(Some(Action::Start));
                    }
                    self.notice = "Select 1 to 32 interfaces to start".into();
                }
                _ => {}
            }
            self.clamp()
        }
        self.draw()?;
        Ok(None)
    }
    fn busy(&self) -> bool {
        self.rows.iter().any(|r| r["operation"].is_string())
            || self
                .tasks
                .iter()
                .any(|r| matches!(r["state"].as_str(), Some("uploading" | "running")))
    }
    pub fn message(&mut self, text: &str) {
        self.notice = clean(text);
        self.event(text)
    }
}
pub async fn select(
    endpoint: &str,
    saved: &BTreeMap<String, LabelEdit>,
    edits: &mut BTreeMap<String, LabelEdit>,
) -> Result<Option<Vec<Value>>> {
    let mut panel = Panel::new(Mode::Select, endpoint)?;
    let mut tick = tokio::time::interval(Duration::from_millis(50));
    let mut refresh = true;
    loop {
        if refresh {
            refresh = false;
            let Ok(mut inventory) = crate::hardware::live::discover() else {
                panel.unavailable();
                continue;
            };
            for r in inventory["interfaces"].as_array_mut().unwrap() {
                if let Some(old) = panel.rows.iter().find(|o| o["id"] == r["id"]) {
                    r["alias"] = old["alias"].clone();
                    r["board"] = old["board"].clone();
                } else if let Some(value) = edits
                    .get(&field(r, "id"))
                    .or_else(|| saved.get(&field(r, "id")))
                {
                    r["alias"] = value.alias.clone().into();
                    r["board"] = value.board.clone().unwrap_or_default().into()
                }
            }
            for old in &panel.rows {
                if panel.selected.contains(&field(old, "id"))
                    && !inventory["interfaces"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .any(|r| r["id"] == old["id"])
                {
                    let mut offline = old.clone();
                    offline["state"] = "offline".into();
                    inventory["interfaces"]
                        .as_array_mut()
                        .unwrap()
                        .push(offline)
                }
            }
            panel.update(&inventory);
        }
        tick.tick().await;
        match panel.tick()? {
            Some(Action::Quit) => return Ok(None),
            Some(Action::Refresh) => refresh = true,
            Some(Action::Start) => {
                edits.retain(|id, _| panel.selected.contains(id));
                return Ok(Some(
                    panel
                        .rows
                        .into_iter()
                        .filter(|r| panel.selected.contains(&field(r, "id")))
                        .collect(),
                ));
            }
            Some(Action::Edit(id, value)) => {
                if panel.rows.iter().any(|r| r["id"] == value.alias) {
                    panel.message("alias matches an ID");
                    continue;
                }
                if let Some(r) = panel.rows.iter_mut().find(|r| r["id"] == id) {
                    r["alias"] = value.alias.clone().into();
                    r["board"] = value.board.clone().unwrap_or_default().into();
                    edits.insert(id, value);
                    panel.finish_edit("Labels staged for selected interfaces");
                }
            }
            _ => {}
        }
    }
}
