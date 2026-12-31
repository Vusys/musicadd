//! The conversation with `musicadd serve` on the phone. phone/main.m describes the messages.

use crate::usb::{self, Phone};
use anyhow::{Context, Result, anyhow, bail, ensure};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::io::{Read, Write};
use std::net::{Shutdown, TcpStream};

pub const PORT: u16 = 26006;

pub trait Link: Read + Write + Send {
    fn split(&self) -> Result<Box<dyn Link>>;
    /// Ends the conversation for both halves. Dropping one half isn't enough.
    fn hang_up(&self);
}
impl Link for std::os::unix::net::UnixStream {
    fn split(&self) -> Result<Box<dyn Link>> {
        Ok(Box::new(self.try_clone()?))
    }
    fn hang_up(&self) {
        let _ = self.shutdown(Shutdown::Write);
    }
}
impl Link for TcpStream {
    fn split(&self) -> Result<Box<dyn Link>> {
        Ok(Box::new(self.try_clone()?))
    }
    fn hang_up(&self) {
        let _ = self.shutdown(Shutdown::Write);
    }
}

#[derive(Serialize)]
#[serde(tag = "op", rename_all = "lowercase")]
pub enum Request<'a> {
    Hello,
    List,
    Add { songs: Vec<&'a Song>, covers: Vec<u64> },
    Remove { ids: &'a [i64] },
}

#[derive(Deserialize)]
pub struct Hello {
    pub version: u32,
    pub free: u64,
    pub ios: String,
    pub model: String,
}

#[derive(Deserialize)]
pub struct Entry {
    pub id: i64,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub track: u32,
    pub disc: u32,
    /// Under /var/mobile/Media.
    pub path: String,
}

#[derive(Deserialize)]
pub struct List {
    pub songs: Vec<Entry>,
}

#[derive(Deserialize)]
pub struct Added {
    pub added: usize,
    pub ms: u64,
}

#[derive(Deserialize)]
pub struct Removed {
    pub removed: usize,
}

/// A song as the phone wants it. Empty fields are left out.
#[derive(Serialize, Default, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct Song {
    pub title: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub artist: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub album: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub album_artist: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub genre: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub composer: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub track: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub track_count: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub disc: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub disc_count: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub year: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cover: Option<u32>,
    pub compilation: bool,
    pub ms: u64,
    pub bytes: u64,
    pub ext: &'static str,
    pub kind: &'static str,
}

pub const NO_PHONE: &str = "no phone found. Is it plugged in, and switched on?";

/// Connects to the phone that `want` describes, or the only one there is, or asks. Also returns how to call it.
/// MUSICADD_ADDR=host:port connects elsewhere instead, which is how the VM is tested.
pub fn connect(want: Option<&str>) -> Result<(Box<dyn Link>, Option<String>)> {
    if let Ok(addr) = std::env::var("MUSICADD_ADDR") {
        return Ok((Box::new(TcpStream::connect(&addr).with_context(|| format!("can't connect to {addr}"))?), None));
    }
    let phones = usb::phones()?;
    let phone = choose(&phones, want)?;
    Ok((Box::new(usb::connect(phone, PORT)?), Some(phone.describe())))
}

fn choose<'a>(phones: &'a [Phone], want: Option<&str>) -> Result<&'a Phone> {
    let list = |phones: &[&Phone]| phones.iter().enumerate().map(|(i, p)| format!("\n  {}  {p}", i + 1)).collect::<String>();
    let all: Vec<&Phone> = phones.iter().collect();
    ensure!(!all.is_empty(), NO_PHONE);
    let fit: Vec<&Phone> = match want {
        Some(w) => all.iter().copied().filter(|p| p.matches(w)).collect(),
        None => all.clone(),
    };
    match (&fit[..], want) {
        ([one], _) => return Ok(one),
        ([], w) => bail!("no phone matches {:?}. Connected:{}", w.unwrap_or_default(), list(&all)),
        _ => {}
    }
    eprintln!("{} phones are connected:{}", fit.len(), list(&fit));
    let Some(answer) = crate::ask(&format!("Which one? [1-{}]", fit.len()))? else {
        bail!("choose one with --phone, for example --phone {}", &fit[0].serial[..fit[0].serial.len().min(6)]);
    };
    let n = answer.parse::<usize>().ok().and_then(|n| n.checked_sub(1));
    n.and_then(|n| fit.get(n).copied()).context("that isn't one of them")
}

pub fn send(link: &mut (impl Write + ?Sized), request: &Request) -> Result<()> {
    let mut body = Vec::new();
    plist::to_writer_binary(&mut body, request)?;
    link.write_all(&(body.len() as u32).to_be_bytes())?;
    link.write_all(&body)?;
    Ok(())
}

/// The outer error means the connection is over, the inner one that the phone turned down this request.
pub fn receive<T: DeserializeOwned>(link: &mut (impl Read + ?Sized)) -> Result<Result<T>> {
    #[derive(Deserialize)]
    struct Refusal {
        error: String,
        #[serde(default)]
        fatal: bool,
    }
    let mut n = [0; 4];
    link.read_exact(&mut n).context("the phone closed the connection")?;
    let n = u32::from_be_bytes(n) as usize;
    ensure!(n < 256 << 20, "the phone sent something unexpected");
    let mut body = vec![0; n];
    link.read_exact(&mut body).context("the phone closed the connection")?;
    if let Ok(r) = plist::from_bytes::<Refusal>(&body) {
        let e = anyhow!("the phone says: {}", r.error);
        return if r.fatal { Err(e) } else { Ok(Err(e)) };
    }
    Ok(Ok(plist::from_bytes(&body).context("the phone sent something unexpected")?))
}

pub fn ask<T: DeserializeOwned>(link: &mut dyn Link, request: &Request) -> Result<T> {
    send(link, request)?;
    receive(link)?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn choosing_a_phone() {
        let phone = |serial: &str, name: &str, board: &str| Phone::new(serial, 1, name, board, "6.0");
        let phones = [phone("aaa111", "iPhone", "N94AP"), phone("bbb222", "Bob's 5", "N41AP")];
        let pick = |w: &str| choose(&phones, Some(w)).map(|p| p.serial.as_str()).map_err(|e| e.to_string());
        assert_eq!(pick("iphone 5").unwrap(), "bbb222");
        assert_eq!(pick("iPhone 4s").unwrap(), "aaa111");
        assert_eq!(pick("bob's 5").unwrap(), "bbb222");
        assert_eq!(pick("BBB").unwrap(), "bbb222");
        assert!(pick("ipad").unwrap_err().contains("iPhone 4S"));
        assert_eq!(choose(&phones[..1], None).unwrap().serial, "aaa111");
        assert!(choose(&[], None).is_err());
    }
}
