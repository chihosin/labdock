//! A terminal can return to the dashboard. Never leave a detached blocking
//! stdin reader behind after socket loss or Ctrl+].
use super::{
    Capture, Keyboard, Wiring,
    reconnect::{Link, device_gap},
    shortcut,
};
use crate::{Result, wire};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::{Value, json};
use std::{
    io::{self, Write},
    time::Duration,
};
use tokio::{
    net::TcpStream,
    time::{Instant, interval, sleep_until},
};

pub(super) fn read_key() -> io::Result<Option<u8>> {
    let mut fd = libc::pollfd {
        fd: 0,
        events: libc::POLLIN,
        revents: 0,
    };
    let mut key = 0u8;
    match unsafe { libc::poll(&mut fd, 1, 0) } {
        0 => Ok(None),
        1 if unsafe { libc::read(0, (&mut key as *mut u8).cast(), 1) } == 1 => Ok(Some(key)),
        1 => Ok(Some(0x1d)),
        _ => Err(io::Error::last_os_error()),
    }
}

fn discard_input() -> io::Result<()> {
    if unsafe { libc::tcflush(0, libc::TCIFLUSH) } != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

fn display(frame: &Value) {
    let writer = frame["writer"].as_str().unwrap_or("free");
    let role = if frame["can_write"] == true {
        "Interactive"
    } else {
        "Watching"
    };
    eprintln!(
        "\n[{role} · Writer: {writer} · Observers: {}]  Ctrl+T W request/release · Ctrl+T H history · Ctrl+] detach",
        frame["observers"]
    );
    if let Some(name) = frame["requester"].as_str() {
        if frame["can_write"] == true {
            eprintln!("{name} requests input · Ctrl+T Y accept / N deny");
        } else if frame["requested"] == true {
            eprintln!("Waiting for input · Ctrl+T W cancel");
        }
    }
}

fn command(key: u8, prefix: &mut bool, state: &Value, id: u64, wiring: Wiring) -> Option<Value> {
    let writer = state["can_write"] == true;
    let mut msg = if *prefix {
        *prefix = false;
        match key.to_ascii_lowercase() {
            b'h' => json!({"v":1,"op":"replay"}),
            b'w' => {
                json!({"v":1,"op":"writer","action":if writer{"release"}else if state["requested"]==true{"cancel"}else{"request"}})
            }
            b'y' | b'n' if writer && state["request_id"].is_string() => {
                json!({"v":1,"op":"writer","action":if key.eq_ignore_ascii_case(&b'y'){"accept"}else{"deny"},"request_id":state["request_id"]})
            }
            _ if writer => shortcut(key, id, wiring)?,
            _ => return None,
        }
    } else if key == 20 {
        *prefix = true;
        return None;
    } else if writer {
        json!({"v":1,"op":"write","id":id,"data":STANDARD.encode([key])})
    } else {
        return None;
    };
    msg["epoch"] = state["epoch"].clone();
    msg["session"] = state["session"].clone();
    Some(msg)
}

pub(super) async fn run(
    mut stream: TcpStream,
    keyboard: bool,
    structured: bool,
    wiring: Wiring,
    duration: Option<Duration>,
    mut transcript: Option<Capture>,
    mut link: Link<'_>,
) -> Result<()> {
    let mut state = wire::receive(&mut stream, 10).await?;
    if state["event"] != "console" {
        return Err("console unavailable".into());
    }
    let fullscreen = keyboard && !structured && crate::tui::interactive();
    let _terminal = keyboard
        .then(|| Keyboard::enter(true, fullscreen))
        .transpose()?;
    let mut view = fullscreen
        .then(|| crate::tui::ConsoleView::enter(link.row))
        .transpose()?;
    let mut redraw = interval(Duration::from_millis(33));
    redraw.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    if structured {
        println!("{state}")
    } else if !fullscreen {
        display(&state)
    }
    let mut interrupt = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::interrupt())?;
    let mut terminate = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
    let mut ping = interval(Duration::from_secs(10));
    ping.tick().await;
    let mut browsing = false;
    let mut prefix = false;
    let mut seq = 0u64;
    let mut input = interval(Duration::from_millis(5));
    input.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let deadline = duration.map(|d| Instant::now() + d);
    let mut pending = None;
    let mut wait = None;
    let (mut rx, mut tx) = stream.into_split();
    let mut offline = false;
    let mut resetting = false;
    // Some boards reset on open. Bound consecutive short-lived sessions.
    let mut opened = Instant::now();
    let mut rapid_losses = 0;
    let result: Result<()> = async {
        loop {
            let frame = {
                let receive = wire::receive(&mut rx, 45);
                tokio::pin!(receive);
                loop {
                    tokio::select! {
                        msg=&mut receive=>break msg?,
                        _=interrupt.recv()=>return Ok(()),
                        _=terminate.recv()=>return Ok(()),
                        _=sleep_until(deadline.unwrap_or_else(Instant::now)),if deadline.is_some()=>return Ok(()),
                        _=sleep_until(wait.unwrap_or_else(Instant::now)),if wait.is_some()=>return Err("console timeout".into()),
                        _=ping.tick()=>wire::send(&mut tx,&json!({"v":1,"op":"ping"})).await?,
                        _=redraw.tick(),if fullscreen=> {
                            if let Some(ui)=&mut view {ui.render(&state,prefix)?;}
                        }
                        _=input.tick(),if keyboard && wait.is_none()=>{
                            while let Some(key)=read_key()?{
                                if key==0x1d{return Ok(())}
                                if let Some(ui)=&mut view{
                                    if ui.history_key(key){continue;}
                                    if !prefix && state["can_write"]!=true {
                                        match ui.observer_key(key) {
                                            Some(b'q'|b'Q')=>return Ok(()),
                                            Some(b'w'|b'W'|b'h'|b'H')=>prefix=true,
                                            Some(20)=>{},
                                            _=>continue,
                                        }
                                    }
                                    if prefix||key==20{ui.changed();}
                                }
                                let Some(msg)=command(key,&mut prefix,&state,seq+1,wiring) else {continue};
                                browsing = msg["op"] == "replay";
                                resetting = msg["op"] == "control" && msg["control"]["action"]=="reset";
                                if msg["op"]!="writer" && msg["op"]!="replay"{seq+=1;pending=Some(seq);}
                                wait=Some(Instant::now()+Duration::from_secs(15));
                                wire::send(&mut tx,&msg).await?;
                                break;
                            }
                        }
                    }
                }
            };
            // A client can send as soon as it sees can_write.
            if keyboard && frame["event"] == "console" && state["epoch"] != frame["epoch"] {
                prefix = false;
                if let Some(ui) = &mut view {ui.clear_keys();}
                discard_input()?;
            }
            if structured {
                println!("{frame}")
            }
            let reset_lost = resetting
                && pending.is_some()
                && frame["event"] == "error"
                && frame["code"] == "identity";
            if (device_gap(&frame) || reset_lost)
                && link.row["strong_identity"] == true
                && (pending.is_none() || resetting)
            {
                if opened.elapsed() >= Duration::from_secs(15) {
                    rapid_losses = 0;
                }
                rapid_losses += 1;
                if rapid_losses > 3 {
                    return Err("repeated disconnects, check device".into());
                }
                let uncertain = pending.take().is_some();
                wait = None;
                offline = true;
                let resumed = tokio::select! {
                    _=interrupt.recv()=>return Ok(()),
                    _=terminate.recv()=>return Ok(()),
                    _=sleep_until(deadline.unwrap_or_else(Instant::now)),if deadline.is_some()=>return Ok(()),
                    result=link.recover(&state, structured, keyboard, &mut view, uncertain)=>result?,
                };
                let Some((next, next_state, row)) = resumed else {
                    return Ok(());
                };
                (rx, tx) = next.into_split();
                offline = false;
                opened = Instant::now();
                state = next_state;
                prefix = false;
                resetting = false;
                browsing = false;
                if keyboard {
                    discard_input()?;
                }
                if let Some(ui) = &mut view {
                    ui.reconnected(&row, uncertain);
                } else if structured {
                    println!("{state}");
                } else {
                    eprintln!("Reconnected · output may be missing");
                    display(&state);
                }
                continue;
            }
            match frame["event"].as_str() {
                Some("console") => {
                    state = frame;
                    if pending.is_none() {
                        wait = None;
                    }
                    if let Some(ui) = &mut view {
                        ui.changed();
                    } else if !structured {
                        display(&state)
                    }
                }
                Some("ack") if pending.is_some() && frame["id"].as_u64() == pending => {
                    pending = None;
                    wait = None;
                    if !structured
                        && let Some(report) = frame.get("control").or_else(|| frame.get("settings"))
                    {
                        if let Some(ui) = &mut view {
                            let note = match report["action"].as_str() {
                                Some("reset") => "Reset sent".to_owned(),
                                Some("bootloader") => "Bootloader requested".to_owned(),
                                _ => format!("DTR {}   RTS {}", report["dtr"], report["rts"]),
                            };
                            ui.note(note);
                        } else {
                            eprintln!("{report}");
                        }
                    }
                }
                Some("denied") | Some("error")
                    if (frame["event"] == "denied" || frame["code"] == "busy")
                        && (pending.is_none() || frame["id"].as_u64() == pending) =>
                {
                    wait = None;
                    pending = None;
                    if !structured {
                        let note = format!("Request denied: {}", frame["code"]);
                        if let Some(ui) = &mut view {
                            ui.note(note);
                        } else {
                            eprintln!("{note}");
                        }
                    }
                }
                Some("history") => {
                    if pending.is_none() {
                        wait = None;
                    }
                    if !structured {
                        let bytes =
                            STANDARD.decode(frame["data"].as_str().ok_or("invalid history")?)?;
                        if let Some(ui) = &mut view {
                            if browsing {
                                ui.history(&bytes, frame["truncated"] == true);
                            } else {
                                // --watch --replay is a continuous view. Only an
                                // explicit keyboard request pauses the display.
                                ui.data(&bytes);
                                ui.note(format!("Caught up · {} B", bytes.len()));
                            }
                            continue;
                        }
                        let text: String = String::from_utf8_lossy(&bytes)
                            .chars()
                            .filter(|c| !c.is_control() || matches!(c, '\n' | '\t'))
                            .collect();
                        eprintln!(
                            "\n[History · {} bytes{}]",
                            bytes.len(),
                            if frame["truncated"] == true {
                                " · truncated"
                            } else {
                                ""
                            }
                        );
                        println!("{text}");
                        eprintln!("[Live]");
                    }
                }
                Some("data") => {
                    let data = STANDARD.decode(frame["data"].as_str().ok_or("invalid data")?)?;
                    if let Some(ui) = &mut view {
                        ui.data(&data);
                    } else if !structured {
                        let mut out = io::stdout().lock();
                        out.write_all(&data)?;
                        out.flush()?;
                    }
                    if let Some(log) = &mut transcript {
                        log.append(&data)?;
                    }
                }
                Some("pong") => {}
                _ => return Err(format!("console ended: {frame}").into()),
            }
        }
    }.await;
    if pending.is_some() {
        return Err("delivery_unknown".into());
    }
    result?;
    if offline {
        return Ok(());
    }
    wire::send(&mut tx, &json!({"v":1,"op":"close"})).await?;
    tokio::time::timeout(
        Duration::from_secs(3),
        tokio::io::copy(&mut rx, &mut tokio::io::sink()),
    )
    .await??;
    Ok(())
}
