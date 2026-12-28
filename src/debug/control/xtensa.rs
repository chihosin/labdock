use super::*;
use crate::debug::xtensa::{Command, decision, progress, valid_snapshot};

fn register(s: &Value, n: usize) -> Option<u32> {
    let v = match n {
        0 | 144 => &s["pc"],
        1..=64 => {
            let base = s["windowbase"].as_u64()? as usize * 4;
            &s["registers"][(n - 1 + 64 - base) % 64]
        }
        69 => &s["windowbase"],
        70 => &s["windowstart"],
        73 | 151 => &s["ps"],
        167 => &s["cause"],
        169 => &s["prid"],
        212..=227 => &s["registers"][n - 212],
        _ => return None,
    };
    v.as_u64()?.try_into().ok()
}

pub(super) fn packet(s: &Value, number: Option<usize>) -> String {
    // Zephyr ESP32-S3 GDB has 228 raw registers. Q0 through Q7 are 128 bits.
    let mut data = String::new();
    let range = match number {
        Some(n) if n < 228 => n..=n,
        Some(_) => return "E01".into(),
        None => 0..=227,
    };
    for n in range {
        match register(s, n) {
            Some(value) => data.push_str(&hex(&value.to_le_bytes())),
            None => data.push_str(if (120..128).contains(&n) {
                "xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx"
            } else {
                "xxxxxxxx"
            }),
        }
    }
    data
}

#[derive(Default)]
struct Threads {
    selected: usize,
    resume: Option<usize>,
    last: usize,
}

impl Threads {
    fn packet(&mut self, cmd: &str, state: &Value, action: &mut Option<Command>) -> Option<String> {
        let core = &state["cores"][self.selected];
        match cmd {
            "?" | "\x03" => Some(format!("T05thread:{};", self.last + 1)),
            "qC" => Some(format!("QC{}", self.selected + 1)),
            "qfThreadInfo" => Some("m1,2".into()),
            "qsThreadInfo" => Some("l".into()),
            "qAttached" => Some("1".into()),
            "T1" | "T2" | "QStartNoAckMode" => Some("OK".into()),
            "Hg0" | "Hg1" | "Hg2" => {
                self.selected = match cmd {
                    "Hg2" => 1,
                    "Hg1" => 0,
                    _ => self.last,
                };
                Some("OK".into())
            }
            "Hc0" | "Hc-1" | "Hc1" | "Hc2" => {
                self.resume = match cmd {
                    "Hc1" => Some(0),
                    "Hc2" => Some(1),
                    _ => None,
                };
                Some("OK".into())
            }
            "g" => Some(packet(core, None)),
            "vCont?" => Some("vCont;s".into()),
            "s" | "vCont;s" | "vCont;s:1" | "vCont;s:2" => {
                let i = match cmd {
                    "vCont;s:1" => 0,
                    "vCont;s:2" => 1,
                    _ => self.resume.unwrap_or(self.selected),
                };
                if state["issued"][i].as_u64()? >= state["steps"][i].as_u64()? {
                    return Some("E01".into());
                }
                self.last = i;
                self.selected = i;
                *action = Some(Command::Step(i));
                None
            }
            "D" | "D;1" => {
                *action = Some(Command::Detach);
                None
            }
            _ if cmd.starts_with("qSupported") => Some("PacketSize=4000;QStartNoAckMode+".into()),
            _ if cmd.starts_with('p') => Some(
                usize::from_str_radix(&cmd[1..], 16)
                    .map(|n| packet(core, Some(n)))
                    .unwrap_or_else(|_| "E01".into()),
            ),
            _ if cmd.starts_with('m') => {
                let mut data = vec![];
                for cpu in state["cores"].as_array()? {
                    data.clear();
                    for w in cpu["spill"].as_array()? {
                        data.extend_from_slice(&(w.as_u64()? as u32).to_le_bytes());
                    }
                    if let Some(text) =
                        memory_read(cpu["sp"].as_u64()? as usize - 16, &data, &cmd[1..])
                    {
                        return Some(text);
                    }
                }
                Some("E01".into())
            }
            _ if cmd.starts_with(['H', 'T', 'P', 'G', 'M', 'X', 'Z', 'z', 's', 'c', 'k', 'R'])
                || cmd.starts_with("vCont;")
                || cmd.starts_with("vFlash")
                || cmd.starts_with("qRcmd") =>
            {
                Some("E01".into())
            }
            _ => Some(String::new()),
        }
    }
    async fn next(&mut self, client: &mut Gdb, state: &Value) -> Result<Value> {
        let stop = &state["stop"];
        if *stop != 1 {
            client
                .reply(&format!("T05thread:{};", self.last + 1))
                .await?;
        }
        loop {
            let b = client.local.read_u8().await?;
            let mut out = Vec::new();
            let mut action = None;
            client.parser.parse(b, &mut out, |packet| {
                self.packet(
                    std::str::from_utf8(packet).unwrap_or("invalid"),
                    state,
                    &mut action,
                )
            })?;
            client.local.write_all(&out).await?;
            match action {
                Some(Command::Step(core)) => {
                    return Ok(json!({"op":"step","stop":stop,"core":core}));
                }
                Some(Command::Detach) => return Ok(json!({"op":"detach","stop":stop})),
                None => {}
            }
        }
    }
}

pub(super) async fn dual(
    mut link: wire::DebugLink<'_>,
    instance: Uuid,
    grant: Uuid,
    interface: &str,
    limits: [u8; 2],
    mut listener: Option<TcpListener>,
) -> Result<()> {
    let mut client = None;
    let mut threads = Threads::default();
    let mut nonces = std::collections::HashSet::new();
    let mut issued = [0u8; 2];
    let mut previous: Option<(usize, [Value; 2])> = None;
    loop {
        let stop = 1 + issued[0] + issued[1];
        let state = link.read(20).await?;
        let cores: [Value; 2] = serde_json::from_value(state["cores"].clone())?;
        let nonce: Uuid = serde_json::from_value(state["nonce"].clone())?;
        if state["event"] != "stopped"
            || state["target"] != "esp32s3"
            || state["grant"] != grant.to_string()
            || state["instance_id"] != instance.to_string()
            || state["stop"] != stop
            || state["steps"] != json!(limits)
            || state["issued"] != json!(issued)
            || nonce.is_nil()
            || !nonces.insert(nonce)
            || cores[0]["watch"] != cores[1]["watch"]
            || (0..2).any(|i| !valid_snapshot(&cores[i], i, issued[i]))
        {
            return Err(wire::invalid().into());
        }
        if let Some((i, last)) = previous.take()
            && (last[i]["pc"] == cores[i]["pc"] || last[i ^ 1] != cores[i ^ 1])
        {
            return Err("unconfirmed step or sibling changed".into());
        }
        let next = async {
            if let Some(socket) = listener.take() {
                println!(
                    "{}",
                    json!({"host":"127.0.0.1","port":socket.local_addr()?.port(),"grant":grant,"stop":stop})
                );
                let (local, _) = socket.accept().await?;
                local.set_nodelay(true)?;
                client = Some(Gdb {
                    local,
                    parser: Parser::default(),
                });
            }
            match client.as_mut() {
                Some(gdb) => threads.next(gdb, &state).await,
                None => input(&state, true).await,
            }
        };
        let mut buf = [0];
        let command = tokio::select! {
            _=link.stream.peek(&mut buf)=>return Err(wire::invalid().into()),
            v=timeout(Duration::from_secs(10),next)=>v??,
        };
        let msg =
            json!({"v":1,"grant":grant,"instance_id":instance,"nonce":nonce,"command":command});
        let op = decision(&state, &msg).ok_or("invalid or over-budget S3 decision")?;
        link.write(&msg).await?;
        match op {
            Command::Step(i) => {
                issued[i] += 1;
                previous = Some((i, cores));
            }
            Command::Detach => break,
        }
    }
    let result = link.read(20).await?;
    let data = &result["data"];
    let samples: [[u32; 4]; 3] = serde_json::from_value(data["heartbeats"].clone())?;
    let dcr: [u32; 2] = serde_json::from_value(data["restored_dcr"].clone())?;
    if result["event"] != "debug_result"
        || result["action"] != "dual"
        || result["released"] != true
        || result["interface"] != interface
        || result["instance_id"] != instance.to_string()
        || result["grant"] != grant.to_string()
        || data["abandoned"] != false
        || data["running"] != true
        || data["idcodes"] != json!([0x120034e5, 0x120034e5])
        || data["steps"] != json!(issued)
        || data["stop"] != 1 + issued[0] + issued[1]
        || dcr.iter().any(|x| x & 0x00130007 != 0)
    {
        return Err(wire::invalid().into());
    }
    progress(samples[0], samples[1])?;
    progress(samples[1], samples[2])?;
    if let Some(gdb) = client.as_mut() {
        gdb.reply("OK").await?;
    }
    println!("{result}");
    Ok(())
}
