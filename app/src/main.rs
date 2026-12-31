mod convert;
mod phone;
mod progress;
mod strip;
mod tags;
mod transfer;
mod usb;

use anyhow::{Result, ensure};
use clap::{Args, Parser, Subcommand};
use convert::Options;
use phone::{List, Removed, Request};
use progress::count;
use std::io::{BufRead, IsTerminal, Write};
use std::path::PathBuf;
use std::process::ExitCode;
use transfer::{Job, Track};

/// Adds and removes music on iOS 6 devices over USB, without iTunes
#[derive(Parser)]
#[command(version, arg_required_else_help = true)]
struct Cli {
    /// Which phone, if several are connected: its name, model, or the start of its serial number
    #[arg(long, global = true, env = "MUSICADD_PHONE", hide_env_values = true)]
    phone: Option<String>,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Send music to the phone. Songs that are already there are skipped
    #[command(arg_required_else_help = true)]
    Add {
        /// Music files, or folders to search
        #[arg(required = true, value_name = "FILE|FOLDER")]
        paths: Vec<PathBuf>,
        #[command(flatten)]
        send: SendArgs,
    },
    /// Make the phone match your folders: send what's new, and delete what's gone
    ///
    /// Only deletes songs that musicadd put on the phone, and asks first.
    #[command(arg_required_else_help = true)]
    Sync {
        /// All the folders with music that belongs on the phone
        #[arg(required = true, value_name = "FOLDER")]
        paths: Vec<PathBuf>,
        /// Delete without asking
        #[arg(short, long)]
        yes: bool,
        #[command(flatten)]
        send: SendArgs,
    },
    /// List the phone's songs: ID, artist, album and title, separated by tabs
    List,
    /// Remove songs, and their files, from the phone
    #[command(arg_required_else_help = true)]
    Remove {
        /// Song IDs, from list
        #[arg(required = true, value_name = "ID", allow_negative_numbers = true)]
        ids: Vec<i64>,
    },
    /// Show the connected phones
    Phones,
}

#[derive(Args)]
struct SendArgs {
    /// Convert lossless music to Apple Lossless instead of AAC, which takes three to four times the space
    #[arg(long, conflicts_with = "shrink")]
    lossless: bool,
    /// Convert Apple Lossless files to AAC too, to save space
    #[arg(long)]
    shrink: bool,
    /// Keep the cover inside each song too. Music has its own copy, so this only takes space
    #[arg(long)]
    keep_art: bool,
    /// kbit/s for converted AAC
    #[arg(long, value_name = "N", default_value_t = 256, value_parser = clap::value_parser!(u32).range(64..=320))]
    bitrate: u32,
    /// Show what would happen, and change nothing
    #[arg(short = 'n', long)]
    dry_run: bool,
    /// Show each song as it is sent, and what the phone has added
    #[arg(short, long)]
    verbose: bool,
}

impl SendArgs {
    fn job(&self, sync: bool, yes: bool) -> Job {
        let options = Options { lossless: self.lossless, shrink: self.shrink, keep_art: self.keep_art, bitrate: self.bitrate };
        Job { options, verbose: self.verbose, dry_run: self.dry_run, sync, yes }
    }
}

fn main() -> ExitCode {
    match run(Cli::parse()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("error: {e:#}");
            ExitCode::FAILURE
        }
    }
}

fn run(cli: Cli) -> Result<()> {
    let phone = cli.phone.as_deref().filter(|p| !p.is_empty());
    match cli.command {
        Command::Add { paths, send } => transfer::run(&paths, &send.job(false, false), phone),
        Command::Sync { paths, yes, send } => transfer::run(&paths, &send.job(true, yes), phone),
        Command::List => {
            let songs: List = phone::ask(&mut *phone::connect(phone)?.0, &Request::List)?;
            let mut out = std::io::stdout().lock();
            for s in songs.songs {
                writeln!(out, "{}\t{}\t{}\t{}", s.id, s.artist, s.album, s.title)?;
            }
            Ok(())
        }
        Command::Remove { ids } => {
            let done: Removed = phone::ask(&mut *phone::connect(phone)?.0, &Request::Remove { ids: &ids })?;
            println!("Removed {}", count(done.removed, "song"));
            Ok(())
        }
        Command::Phones => {
            let phones = usb::phones()?;
            ensure!(!phones.is_empty(), phone::NO_PHONE);
            phones.iter().for_each(|p| println!("{p}"));
            Ok(())
        }
    }
}

/// Asks a question on the terminal, through stderr so that the output can still be piped. None if nobody is there to answer.
fn ask(question: &str) -> Result<Option<String>> {
    if !std::io::stdin().is_terminal() || !std::io::stderr().is_terminal() {
        return Ok(None);
    }
    eprint!("{question} ");
    let mut answer = String::new();
    std::io::stdin().lock().read_line(&mut answer)?;
    Ok(Some(answer.trim().to_lowercase()))
}

fn ask_yes(question: &str) -> Result<bool> {
    let answer = ask(&format!("{question} [y/N]"))?;
    ensure!(answer.is_some(), "deleting needs a yes: run this in a terminal, or add --yes");
    Ok(matches!(answer.as_deref(), Some("y" | "yes")))
}
