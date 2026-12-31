//! Connects to a port on a phone through usbmuxd, the service that already looks after iPhones on Linux and macOS.
//! Messages are a 16-byte little-endian header (length, version 1, type 8, tag) and an XML plist.

use anyhow::{Context, Result, bail, ensure};
use plist::{Dictionary, Value};
use std::io::{Read, Write};
use std::os::unix::net::UnixStream;

const SOCKET: &str = "/var/run/usbmuxd";

fn ask(s: &mut UnixStream, kind: &str, extra: &[(&str, u64)]) -> Result<Dictionary> {
    let mut d = Dictionary::new();
    d.insert("MessageType".into(), kind.into());
    d.insert("ClientVersionString".into(), "musicadd".into());
    d.insert("ProgName".into(), "musicadd".into());
    for (k, v) in extra {
        d.insert((*k).into(), (*v).into());
    }
    let mut body = Vec::new();
    Value::Dictionary(d).to_writer_xml(&mut body)?;
    let mut message = Vec::new();
    for n in [body.len() as u32 + 16, 1, 8, 1] {
        message.extend(n.to_le_bytes());
    }
    message.extend(body);
    s.write_all(&message)?;

    let mut head = [0; 16];
    s.read_exact(&mut head)?;
    let n = u32::from_le_bytes(head[..4].try_into()?);
    ensure!((16..1 << 24).contains(&n), "usbmuxd sent something unexpected");
    let mut body = vec![0; n as usize - 16];
    s.read_exact(&mut body)?;
    Value::from_reader_xml(&body[..])?.into_dictionary().context("usbmuxd sent something unexpected")
}

pub struct Phone {
    pub serial: String,
    id: u64,
}

/// Phones on a cable. usbmuxd can also list phones on Wi-Fi, which can't reach our port.
pub fn phones() -> Result<Vec<Phone>> {
    let mut s = UnixStream::connect(SOCKET).context("usbmuxd isn't running, so phones can't be reached over USB")?;
    let reply = ask(&mut s, "ListDevices", &[])?;
    let list = reply.get("DeviceList").and_then(Value::as_array).context("usbmuxd didn't list any devices")?;
    Ok(list
        .iter()
        .filter_map(|d| d.as_dictionary()?.get("Properties")?.as_dictionary())
        .filter(|p| p.get("ConnectionType").and_then(Value::as_string) == Some("USB"))
        .filter_map(|p| Some(Phone { serial: p.get("SerialNumber")?.as_string()?.into(), id: p.get("DeviceID")?.as_unsigned_integer()? }))
        .collect())
}

pub fn connect(phone: &Phone, port: u16) -> Result<UnixStream> {
    let mut s = UnixStream::connect(SOCKET)?;
    let reply = ask(&mut s, "Connect", &[("DeviceID", phone.id), ("PortNumber", port.to_be().into())])?;
    match reply.get("Number").and_then(Value::as_unsigned_integer) {
        Some(0) => Ok(s),
        Some(3) => bail!("the phone isn't answering: is the musicadd package installed on it?"),
        n => bail!("usbmuxd couldn't connect to the phone (error {n:?})"),
    }
}
