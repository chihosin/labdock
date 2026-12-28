use crate::{Result, network::request};
use serde_json::{Value, json};
use std::{fmt::Write, time::Duration};

fn field(v: &Value) -> String {
    match v {
        Value::String(text) => text.chars().filter(|c| !c.is_control()).take(80).collect(),
        Value::Number(n) => n.to_string(),
        _ => "-".into(),
    }
}

fn render(inv: &Value) -> Result<String> {
    let mut text = String::new();
    let rows = inv["interfaces"].as_array().ok_or("missing interfaces")?;
    let state = if inv["draining"] == true {
        "draining"
    } else {
        "accepting"
    };
    writeln!(text, "LabDock   {}   {state}", field(&inv["instance_id"]))?;
    writeln!(
        text,
        "\n{:<29} {:<10} {:<13} {:>10} {:>10}  Alias / Board",
        "Interface", "State", "Owner", "RX bytes", "TX bytes"
    )?;
    for row in rows {
        writeln!(
            text,
            "{:<29} {:<10} {:<13} {:>10} {:>10}  {} / {}",
            field(&row["id"]),
            if row["pending"] == true && !row["operation"].is_string() {
                "pending".into()
            } else {
                field(&row["state"])
            },
            field(&row["operation"]),
            field(&row["traffic"]["rx_bytes"]),
            field(&row["traffic"]["tx_bytes"]),
            field(&row["alias"]),
            field(&row["board"])
        )?;
        if let Some(c) = row.get("console") {
            writeln!(
                text,
                "    Writer: {}   Observers: {}   Baud: {}",
                field(&c["writer"]),
                c["observers"],
                c["settings"]["baudrate"]
            )?;
        }
    }
    writeln!(text, "\n{:<36} {:<29} State", "Recent tasks", "Interface")?;
    for key in ["tasks", "history"] {
        let Some(tasks) = inv[key].as_array() else {
            continue;
        };
        if key == "history" && !tasks.is_empty() {
            writeln!(text, "Previous instances")?;
        }
        for task in tasks {
            writeln!(
                text,
                "{:<36} {:<29} {}",
                field(&task["id"]),
                field(&task["interface"]),
                field(&task["state"])
            )?;
        }
    }
    Ok(text)
}

mod network;
use crate::{
    management,
    tui::{Action, Mode, Panel},
};
use tokio::sync::watch;

async fn query(
    addr: &str,
    body: Value,
    peer: &watch::Sender<Option<std::net::IpAddr>>,
) -> Result<Value> {
    let mut stream = crate::network::dial(addr).await?;
    let ip = Some(stream.peer_addr()?.ip());
    peer.send_if_modified(|old| {
        let changed = *old != ip;
        *old = ip;
        changed
    });
    let paired = match management::authenticate(&mut stream).await {
        Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => {
            return Ok(json!({"event":"error","code":"unpaired"}));
        }
        other => other?,
    };
    let request = if paired {
        json!({"v":1,"op":"dashboard","body":body})
    } else if body["method"] == "status" {
        json!({"v":1,"op":"list","include_tasks":true})
    } else {
        return Err("pairing required".into());
    };
    crate::wire::send(&mut stream, &request).await?;
    let mut reply = crate::wire::receive(&mut stream, 3).await?;
    reply["paired"] = json!(paired);
    Ok(reply)
}

struct Dashboard {
    ui: Panel,
    instance: String,
    restarting: bool,
    receipt: Option<&'static str>,
}

struct Change {
    body: Value,
    success: &'static str,
    restart: bool,
}

impl Dashboard {
    fn change(&mut self, action: Action) -> Option<Change> {
        let restart = matches!(action, Action::Restart);
        let (method, mut input, success) = match action {
            Action::Edit(id, edit) => (
                "labels",
                json!({"id":id,"alias":edit.alias,"board":edit.board}),
                "Labels saved",
            ),
            Action::Publish(id, enabled) => (
                "publication",
                json!({"id":id,"enabled":enabled}),
                if enabled {
                    "Device enabled"
                } else {
                    "Device paused"
                },
            ),
            Action::Client(input) => ("client", input, "Client updated"),
            Action::Restart => ("restart", json!({}), "Restart requested"),
            _ => return None,
        };
        input["revision"] = json!(self.ui.revision);
        self.ui.pending = true;
        self.ui.finish_edit("Sending request…");
        Some(Change {
            body: json!({"instance_id":self.instance,"method":method,"input":input}),
            success,
            restart,
        })
    }

    fn receipt(&mut self, change: &Change, reply: Option<Value>) {
        // Acknowledgement can precede the refreshed inventory by a round
        // trip. Show completion only when the next edit can use its revision.
        self.receipt = Some(match reply {
            None => "No acknowledgement · verify result before retrying",
            Some(reply) if reply["ok"] == true => {
                if change.restart {
                    self.restarting = true;
                    self.ui.message("Restart requested · reconnecting…");
                    return;
                }
                change.success
            }
            Some(reply) => match reply["error"].as_str() {
                Some("busy") => "Busy · active operation, draining or unresolved task",
                Some("conflict" | "instance_changed") => "State changed · refresh and try again",
                Some("invalid_labels") => "Invalid or conflicting alias / board",
                _ => "Change rejected · check service state",
            },
        });
        self.ui.message("Refreshing device state…");
    }

    fn update(&mut self, mut inv: Value) {
        self.ui.unpaired = matches!(inv["code"].as_str(), Some("unpaired" | "pairing_required"));
        if self.ui.unpaired {
            self.ui.revision(String::new());
            self.ui.publishable = false;
            self.ui
                .update(&json!({"interfaces":[],"instance_id":self.instance}));
            self.ui.unavailable();
            return;
        }
        let managed = inv["paired"] == true;
        let failed = managed && inv["event"] == "discovery_failed";
        if !failed && (inv["event"] != "inventory" || !inv["interfaces"].is_array()) {
            self.ui.unavailable();
            return;
        }
        let current = inv["instance_id"].as_str().unwrap_or_default();
        if self.restarting && current != self.instance {
            self.ui.message("Service restarted");
            self.restarting = false;
        }
        self.instance = current.into();
        self.ui.pending = self.restarting;
        if let Some(receipt) = self.receipt.take() {
            self.ui.message(receipt);
        }
        if !managed {
            self.ui.revision(String::new());
            self.ui.publishable = false;
            inv.as_object_mut().unwrap().remove("clients");
        } else {
            self.ui
                .revision(inv["revision"].as_str().unwrap_or_default().into());
            self.ui.publishable = !self.ui.revision.is_empty();
        }
        if failed {
            inv["interfaces"] = json!([]);
            self.ui.scan_failed(true);
        } else {
            self.ui.scan_failed(false);
        }
        self.ui.update(&inv);
    }
}

async fn interactive(addr: &str) -> Result<()> {
    let mut dashboard = Dashboard {
        ui: Panel::new(Mode::Viewer, addr)?,
        instance: String::new(),
        restarting: false,
        receipt: None,
    };
    let mut tick = tokio::time::interval(Duration::from_millis(50));
    let (peer, rx) = watch::channel(None);
    let network = network::observe(rx);
    let mut change: Option<Change> = None;
    loop {
        let body = change
            .as_mut()
            .map(|c| c.body.take())
            .unwrap_or_else(|| json!({"method":"status"}));
        let poll = tokio::time::timeout(Duration::from_secs(4), query(addr, body, &peer));
        tokio::pin!(poll);
        let mut refreshed = false;
        let next = tokio::time::sleep(Duration::from_secs(1));
        tokio::pin!(next);
        loop {
            tokio::select! {
                result = &mut poll, if !refreshed => {
                    let reply = result.ok().and_then(Result::ok);
                    if let Some(sent) = change.take() {
                        dashboard.receipt(&sent,reply);
                        break;
                    }
                    if let Some(inv) = reply {
                        dashboard.update(inv);
                    } else {
                        dashboard.ui.unavailable();
                    }
                    refreshed = true;
                }
                _ = &mut next, if refreshed => break,
                _ = tick.tick() => {
                    dashboard.ui.path(network.borrow().clone());
                    match dashboard.ui.tick()? {
                        Some(Action::Console(selection)) if change.is_none()=>{
                            dashboard.ui.console(addr,selection).await?;
                            break;
                        }
                        Some(Action::Quit) => return Ok(()),
                        Some(Action::Refresh) if change.is_none() => break,
                        Some(action) if change.is_none() => {
                            change = dashboard.change(action);
                            if change.is_some() {break}
                        }
                        _ => {}
                    }
                }
            }
        }
    }
}

pub async fn run(addr: &str, once: bool, structured: bool) -> Result<()> {
    if !once && !structured && crate::tui::interactive() {
        return interactive(addr).await;
    }
    let mut refresh = tokio::time::interval(Duration::from_secs(1));
    refresh.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        let inv = tokio::select! {
            _=tokio::signal::ctrl_c()=>return Ok(()),
            value=async{
                refresh.tick().await;
                request(addr,json!({"v":1,"op":"list","include_tasks":true})).await
            }=>value?,
        };
        if inv["event"] != "inventory" {
            return Err("invalid inventory".into());
        }
        if structured {
            println!("{inv}")
        } else {
            let frame = render(&inv)?;
            println!("{frame}")
        }
        if once {
            return Ok(());
        }
    }
}
