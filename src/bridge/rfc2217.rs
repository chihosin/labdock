//! One loopback client, one lease. Keep byte data and Telnet negotiations
//! distinct, and acknowledge a change only after the device host confirms it.
use super::*;
use serde_json::Value;
use std::collections::VecDeque;

const IAC: u8 = 255;
const COM: u8 = 44;
const SE: u8 = 240;
const SB: u8 = 250;

#[derive(Default)]
struct Parser {
    data: Vec<u8>,
    escape: bool,
    option: Option<u8>,
    sub: Option<Vec<u8>>,
}

enum Part {
    Data(Vec<u8>),
    Option(u8, u8),
    Command(Vec<u8>),
}

impl Parser {
    fn flush(&mut self, queue: &mut VecDeque<Part>) {
        if !self.data.is_empty() {
            queue.push_back(Part::Data(std::mem::take(&mut self.data)));
        }
    }
    fn feed(&mut self, bytes: &[u8], queue: &mut VecDeque<Part>) -> Result<()> {
        for &b in bytes {
            if let Some(cmd) = self.option.take() {
                queue.push_back(Part::Option(cmd, b));
            } else if self.escape {
                self.escape = false;
                match b {
                    IAC => self.sub.as_mut().unwrap_or(&mut self.data).push(b),
                    SE => queue.push_back(Part::Command(self.sub.take().ok_or("unexpected SE")?)),
                    SB if self.sub.is_none() => {
                        self.flush(queue);
                        self.sub = Some(vec![]);
                    }
                    251..=254 if self.sub.is_none() => {
                        self.flush(queue);
                        self.option = Some(b);
                    }
                    241 => (),
                    _ => return Err("invalid Telnet command".into()),
                }
            } else if b == IAC {
                self.escape = true;
            } else {
                self.sub.as_mut().unwrap_or(&mut self.data).push(b);
            }
            if self.sub.as_ref().is_some_and(|v| v.len() > 64) {
                return Err("RFC2217 command too long".into());
            }
        }
        self.flush(queue);
        Ok(())
    }
}

fn escape(bytes: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(bytes.len());
    for &b in bytes {
        out.push(b);
        if b == IAC {
            out.push(b);
        }
    }
    out
}

fn command(data: &[u8]) -> Result<(Option<Value>, Vec<u8>)> {
    let [COM, op, args @ ..] = data else {
        return Err("invalid COM option".into());
    };
    let mut reply = vec![IAC, SB, COM, op.checked_add(100).ok_or("invalid option")?];
    let change = match (*op, args) {
        (1, [a, b, c, d]) => json!({"baudrate":u32::from_be_bytes([*a,*b,*c,*d])}),
        (2, [8]) => json!({"bytesize":8}),
        (3, [1]) => json!({"parity":"N"}),
        (3, [3]) => json!({"parity":"E"}),
        (4, [1]) => json!({"stopbits":1}),
        (5, [1]) => json!({"rtscts":false}),
        (5, [3]) => json!({"rtscts":true}),
        (5, [v @ (8 | 9)]) => json!({"dtr":*v==8}),
        (5, [v @ (11 | 12)]) => json!({"rts":*v==11}),
        (12, [v @ 1..=3]) => json!({"purge":v}),
        (10 | 11, [_]) => Value::Null,
        _ => return Err("unsupported RFC2217 setting".into()),
    };
    reply.extend(escape(args));
    reply.extend([IAC, SE]);
    let msg = if change.is_null() {
        None
    } else if let Some(buffers) = change.get("purge") {
        Some(json!({"op":"purge","buffers":buffers}))
    } else {
        Some(json!({"op":"configure","settings":change}))
    };
    Ok((msg, reply))
}

pub(super) async fn serve(
    mut local: TcpStream,
    remote: impl AsyncRead + AsyncWrite + Unpin,
) -> Result<()> {
    let (mut rx, mut tx) = tokio::io::split(remote);
    let mut queue = VecDeque::new();
    let mut parser = Parser::default();
    let mut block = [0; 8192];
    let mut seq = 0u64;
    let mut pending: Option<Vec<u8>> = None;
    let mut heartbeat = interval(Duration::from_secs(10));
    let mut deadline = tokio::time::Instant::now();
    let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
    let mut stop = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::interrupt())?;
    // Request binary in both directions. pySerial also offers option 44.
    local.write_all(&[IAC, 251, 0, IAC, 253, 0]).await?;
    let result: Result<()> = async { loop {
        let receive = trace::receive(&mut rx, 45);
        tokio::pin!(receive);
        let frame = loop {
            while pending.is_none() && !queue.is_empty() {
                let (request, reply) = match queue.pop_front().unwrap() {
                    Part::Data(bytes) => {
                        trace::mark(Tx,trace::Stage::WriteBuilt,bytes.len(),Some(seq+1));
                        (Some(json!({"op":"write","data":STANDARD.encode(bytes)})), vec![])
                    },
                    Part::Command(payload) => command(&payload)?,
                    Part::Option(kind, option) => {
                        let response = match (kind, option) {
                            (251 | 253, 0) => continue,
                            (251, COM | 3) => 253,
                            (253, COM | 3 | 1) => 251,
                            (251, _) => 254,
                            (253, _) => 252,
                            _ => continue,
                        };
                        (None, vec![IAC, response, option])
                    }
                };
                if let Some(mut req) = request {
                    seq += 1;
                    req["id"] = json!(seq);
                    req["v"] = json!(1);
                    pending = Some(reply);
                    trace::queue(1,0,queue.len());
                    trace::send(&mut tx, &req).await?;
                    deadline = tokio::time::Instant::now() + Duration::from_secs(15);
                } else {
                    timeout(Duration::from_secs(5), local.write_all(&reply)).await??;
                }
            }
            tokio::select! {
                result=&mut receive=>break result?,
                _=tokio::time::sleep_until(deadline),if pending.is_some()=>return Err("delivery_unknown".into()),
                _=heartbeat.tick()=>trace::send(&mut tx,&json!({"op":"ping","v":1})).await?,
                _=term.recv()=>return Ok(()),
                _=stop.recv()=>return Ok(()),
                n=local.read(&mut block), if pending.is_none()=>{
                    let n=n?;
                    if n==0{return Ok(());}
                    trace::mark(Tx,trace::Stage::LocalRead,n,None);
                    parser.feed(&block[..n],&mut queue)?;
                    trace::queue(0,0,queue.len());
                }
            }
        };
        match frame["event"].as_str() {
            Some("pong") => (),
            Some("data") => {
                let bytes = STANDARD.decode(frame["data"].as_str().ok_or("missing data")?)?;
                trace::mark(Rx,trace::Stage::DataReady,bytes.len(),None);
                trace::local(&mut local,&escape(&bytes),5).await?;
            }
            Some("ack") if frame["id"] == seq => {
                let reply = pending.take().ok_or("unexpected ACK")?;
                trace::ack(seq,deadline - Duration::from_secs(15));
                timeout(Duration::from_secs(5), local.write_all(&reply)).await??;
            }
            Some("error") if frame["code"] != "delivery_unknown" => {pending = None; return Err(frame.to_string().into())},
            _ => return Err("unexpected RFC2217 stream event".into()),
        }
    }}.await;
    if pending.is_some() {
        trace::mark(Tx, trace::Stage::DeliveryUnknown, 0, None);
        return Err("delivery_unknown".into());
    }
    if result.is_ok() {
        trace::mark(Tx, trace::Stage::Closed, 0, None);
    }
    result
}

#[test]
fn telnet_fragmentation_and_line_controls() {
    let mut parser = Parser::default();
    let mut q = VecDeque::new();
    for b in [IAC, IAC, IAC, SB, COM, 5, 8, IAC, SE] {
        parser.feed(&[b], &mut q).unwrap();
    }
    assert!(matches!(q.pop_front(),Some(Part::Data(d)) if d==[255]));
    let Some(Part::Command(data)) = q.pop_front() else {
        panic!()
    };
    let (msg, reply) = command(&data).unwrap();
    assert_eq!(msg.unwrap()["settings"], json!({"dtr":true}));
    assert_eq!(reply, [IAC, SB, COM, 105, 8, IAC, SE]);
    assert!(command(&[COM, 5, 99]).is_err());
    assert_eq!(escape(&[1, 255, 2]), [1, 255, 255, 2]);
}
