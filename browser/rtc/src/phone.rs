//! Single phone, fixed peer address, no cookie, no HTTP client. The parent
//! validates each command against its own home, session and browser policy.
use super::{MAX_REPLY, Reply, Request, Result, Session, original};
use std::io::{self, Read, Write};
use std::net::{Ipv4Addr, SocketAddrV4, UdpSocket};

fn read(limit: usize) -> Result<Vec<u8>> {
    let mut size = [0; 4];
    io::stdin().read_exact(&mut size)?;
    let len = u32::from_be_bytes(size) as usize;
    if len > limit {
        return Err("large packet".into());
    }
    let mut bytes = vec![0; len];
    io::stdin().read_exact(&mut bytes)?;
    Ok(bytes)
}

pub fn write(value: &impl serde::Serialize) -> Result<()> {
    let bytes = serde_json::to_vec(value)?;
    let mut out = io::stdout().lock();
    out.write_all(&u32::try_from(bytes.len())?.to_be_bytes())?;
    out.write_all(&bytes)?;
    out.flush()?;
    Ok(())
}

pub fn start() -> Result<()> {
    let (bind, phone, offers): (SocketAddrV4, Ipv4Addr, Vec<serde_json::Value>) = serde_json::from_slice(&read(32768)?)?;
    let private = |ip: Ipv4Addr| ip.is_private() || ip.is_loopback();
    if !private(phone) || !private(*bind.ip()) || bind.ip().is_loopback() != phone.is_loopback() || offers.len() != 6 {
        return Err("unexpected group".into());
    }
    // Docker publishes the same UDP port on the private host address. Keep
    // loopback fixtures local. Every packet still has to match the phone.
    let local = if bind.ip().is_loopback() { *bind.ip() } else { Ipv4Addr::UNSPECIFIED };
    original::run(UdpSocket::bind((local, bind.port()))?, Session { phone }, offers, bind.into())
}

pub fn call(request: Request) -> Result<Reply> {
    // Don't interleave a picture and control when their blocking jobs overlap.
    static PIPE: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _turn = PIPE.lock().map_err(|_| "closed")?;
    write(&(request.lane, &request.gesture))?;
    let mut code = [0; 2];
    io::stdin().read_exact(&mut code)?;
    let status = u16::from_be_bytes(code);
    let body = read(MAX_REPLY)?;
    if status == 200 && request.gesture["action"] == "picture" && !body.is_empty() {
        return Ok(Reply::Picture { id: request.id, body, compact: false });
    }
    let message = serde_json::to_string(&(request.id, status, std::str::from_utf8(&body)?))?;
    if message.len() > 16384 {
        return Err("large reply".into());
    }
    Ok(Reply::Control(message))
}
