use super::Service;
use crate::{
    Result,
    tui::{Action, Mode, Panel},
};
use serde_json::{Value, json};
use std::{
    sync::atomic::Ordering,
    time::{Duration, Instant},
};

impl Service {
    pub(super) fn task_lists(&self) -> Value {
        let mut lists = json!({"tasks":self.jobs.as_ref().map(|j|j.recent()).unwrap_or_default()});
        if self.physical && self.state.is_some() {
            lists["history"] = json!(&*self.history);
        }
        lists
    }

    pub(super) fn snapshot(self) -> Option<Value> {
        let tasks = self.task_lists();
        let draining = self.draining.load(Ordering::Acquire);
        if self.physical {
            crate::hardware::live::snapshot(
                &self.endpoints,
                self.instance,
                draining,
                self.grants,
                tasks,
            )
            .ok()
        } else {
            Some(
                json!({"interfaces":self.endpoints.list(),"draining":draining,"tasks":tasks["tasks"]}),
            )
        }
    }
}

pub(super) struct Operator {
    panel: Panel,
    scan: Option<tokio::task::JoinHandle<Option<Value>>>,
    next: Instant,
    revision: String,
}

impl Operator {
    pub(super) fn new(addr: &str) -> Result<Self> {
        Ok(Self {
            panel: Panel::new(Mode::Owner, addr)?,
            scan: None,
            next: Instant::now(),
            revision: String::new(),
        })
    }

    // Discovery may wait for the OS. Keep accepting data and process keyboard
    // events while one snapshot is outstanding.
    pub(super) async fn tick(
        &mut self,
        service: &mut Service,
        manager: &mut super::admin::Manager,
    ) -> Result<bool> {
        if self.scan.as_ref().is_some_and(|task| task.is_finished()) {
            let snapshot = self.scan.take().unwrap().await?;
            if let Some(mut inv) = snapshot {
                if let Some(access) = &service.access {
                    inv["clients"] = access.view();
                }
                self.panel.publishable = service.physical && service.state.is_some();
                self.panel.revision(self.revision.clone());
                self.panel.update(&inv)
            } else {
                self.panel.unavailable()
            }
        }
        if self.scan.is_none() && Instant::now() >= self.next {
            self.revision = manager.revision.to_string();
            let current = service.clone();
            self.scan = Some(tokio::task::spawn_blocking(move || current.snapshot()));
            self.next = Instant::now() + Duration::from_secs(1);
        }
        let Some(action) = self.panel.tick()? else {
            return Ok(false);
        };
        self.next = Instant::now();
        match action {
            Action::Quit => {
                if service.draining.load(Ordering::Acquire)
                    && service
                        .endpoints
                        .list()
                        .as_array()
                        .unwrap()
                        .iter()
                        .all(|v| v["operation"].is_null())
                {
                    return Ok(true);
                }
                self.panel.message("Waiting for active operations");
            }
            Action::Drain => service.freeze(),
            Action::Client(..) | Action::Edit(..) | Action::Publish(..)
                if self.panel.revision != manager.revision.to_string() =>
            {
                self.panel.finish_edit("State changed · try again")
            }
            Action::Client(mut input) => {
                input["revision"] = json!(self.panel.revision);
                let reply = manager.client(service, input);
                self.panel.message(if reply["ok"] == true {
                    "Client updated"
                } else {
                    reply["error"].as_str().unwrap_or("Request rejected")
                });
            }
            Action::Publish(id, enabled) => match manager.toggle(service, &id, enabled) {
                Ok(()) => self.panel.message(if enabled {
                    "Device enabled"
                } else {
                    "Device paused"
                }),
                Err(e) => self.panel.message(e),
            },
            Action::Edit(id, alias) => match service.edit(id, alias) {
                Ok(()) => {
                    manager.changed("labels");
                    self.panel.finish_edit(if service.state.is_some() {
                        "Alias saved"
                    } else {
                        "Session alias changed"
                    })
                }
                Err(e) => self.panel.message(&e.to_string()),
            },
            Action::Console(_) | Action::Restart | Action::Start | Action::Refresh => {}
        }
        Ok(false)
    }
}
