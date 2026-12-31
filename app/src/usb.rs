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
    name: String,
    model: String,
    ios: String,
}

impl Phone {
    pub fn new(serial: &str, id: u64, name: &str, board: &str, ios: &str) -> Self {
        Phone { serial: serial.into(), id, name: name.into(), model: model(board), ios: ios.into() }
    }

    /// The name people gave it, unless that says nothing new.
    pub fn describe(&self) -> String {
        let about = format!("{}, iOS {}", self.model, self.ios);
        if self.name.is_empty() || self.model.starts_with(&self.name) { about } else { format!("{} ({about})", self.name) }
    }

    pub fn matches(&self, want: &str) -> bool {
        let want = want.to_lowercase();
        // "iPhone" is every new iPhone's name, so a model counts as well as a name.
        self.name.to_lowercase() == want || self.model.to_lowercase() == want || self.serial.to_lowercase().starts_with(&want)
    }
}

impl std::fmt::Display for Phone {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(f, "{:<34}  {}", self.describe(), self.serial)
    }
}

/// Phones only give their board's name without pairing.
fn model(board: &str) -> String {
    match board.trim_end_matches("AP") {
        "N88" => "iPhone 3GS",
        "N90" | "N90B" | "N92" => "iPhone 4",
        "N94" => "iPhone 4S",
        "N41" | "N42" => "iPhone 5",
        "N81" => "iPod touch 4G",
        "N78" | "N78a" => "iPod touch 5G",
        "K93" | "K93a" | "K93A" | "K94" | "K95" => "iPad 2",
        "J1" | "J2" | "J2a" => "iPad 3",
        "P101" | "P102" | "P103" => "iPad 4",
        "P105" | "P106" | "P107" => "iPad mini",
        "J85m" | "J86m" | "J87m" => "iPad mini 3",
        "N71" | "N71m" => "iPhone 6s",
        "" => "unknown model",
        other => return other.into(),
    }
    .into()
}

/// Asks a phone about itself. Its lockdown service answers this much without pairing.
fn about(id: u64) -> Result<Dictionary> {
    const LOCKDOWN: u16 = 62078;
    let mut s = connect_to(id, LOCKDOWN)?;
    s.set_read_timeout(Some(std::time::Duration::from_secs(3)))?;
    let mut d = Dictionary::new();
    d.insert("Request".into(), "GetValue".into());
    d.insert("Label".into(), "musicadd".into());
    let mut body = Vec::new();
    Value::Dictionary(d).to_writer_xml(&mut body)?;
    s.write_all(&(body.len() as u32).to_be_bytes())?;
    s.write_all(&body)?;
    let mut n = [0; 4];
    s.read_exact(&mut n)?;
    let n = u32::from_be_bytes(n);
    ensure!(n < 1 << 20, "the phone sent something unexpected");
    let mut body = vec![0; n as usize];
    s.read_exact(&mut body)?;
    let mut reply = Value::from_reader_xml(&body[..])?.into_dictionary().context("the phone sent something unexpected")?;
    reply.remove("Value").and_then(Value::into_dictionary).context("the phone sent something unexpected")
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
        .filter_map(|p| {
            let (serial, id) = (p.get("SerialNumber")?.as_string()?, p.get("DeviceID")?.as_unsigned_integer()?);
            let about = about(id).unwrap_or_default();
            let text = |k: &str| about.get(k).and_then(Value::as_string).unwrap_or_default().to_owned();
            Some(Phone::new(serial, id, &text("DeviceName"), &text("HardwareModel"), &text("ProductVersion")))
        })
        .collect())
}

pub fn connect(phone: &Phone, port: u16) -> Result<UnixStream> {
    connect_to(phone.id, port).with_context(|| format!("can't talk to {}", phone.describe()))
}

fn connect_to(id: u64, port: u16) -> Result<UnixStream> {
    let mut s = UnixStream::connect(SOCKET)?;
    let reply = ask(&mut s, "Connect", &[("DeviceID", id), ("PortNumber", port.to_be().into())])?;
    match reply.get("Number").and_then(Value::as_unsigned_integer) {
        Some(0) => Ok(s),
        Some(3) => bail!("the musicadd package isn't installed on it"),
        n => bail!("usbmuxd couldn't connect to the phone (error {n:?})"),
    }
}
