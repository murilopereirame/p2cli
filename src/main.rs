//! p2cli: a command-line downloader for peer-to-file servers.

mod client;
mod config;
mod download;
mod retry;
mod ui;

use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use clap::builder::styling::{AnsiColor, Styles};
use clap::{Args, ColorChoice, Parser, Subcommand};
use console::{Term, style};
use signal_hook::consts::{SIGINT, SIGTERM};

use client::{Client, DownloadOptions, Entry};
use config::{Partial, Setting, Settings};
use download::{End, Job};
use ui::Mode;

const STYLES: Styles = Styles::styled()
    .header(AnsiColor::Cyan.on_default().bold())
    .usage(AnsiColor::Cyan.on_default().bold())
    .literal(AnsiColor::Green.on_default().bold())
    .placeholder(AnsiColor::Yellow.on_default());

const EXIT_FAILED: u8 = 1;
const EXIT_USAGE: u8 = 2;
/// 128 + SIGINT, as shells report it.
const EXIT_STOPPED: u8 = 130;

#[derive(Parser)]
#[command(
    name = "p2cli",
    version,
    about = "Download files from a peer-to-file server",
    styles = STYLES,
    arg_required_else_help = true,
    after_help = "Settings come from the flags, then P2F_URL, P2F_TOKEN, P2F_DEST, P2F_CA, P2F_DNS, \
                  P2F_RETRIES and P2F_RETRY_EXPIRE, then the config file \
                  (~/.config/p2cli/config.toml or /etc/p2cli/config.toml)."
)]
struct Cli {
    #[command(flatten)]
    global: Global,
    #[command(subcommand)]
    command: Command,
}

#[derive(Args)]
#[command(next_help_heading = "Global options")]
struct Global {
    /// Config file to use
    #[arg(short, long, global = true, value_name = "FILE")]
    config: Option<PathBuf>,
    /// Server address, such as https://files.example.com
    #[arg(short, long, global = true)]
    url: Option<String>,
    /// API token (other users can see flags; prefer P2F_TOKEN or the config file)
    #[arg(short, long, global = true)]
    token: Option<String>,
    /// Trust this CA or self-signed certificate (PEM) instead of the built-in list
    #[arg(long, global = true, value_name = "FILE")]
    ca: Option<PathBuf>,
    /// DNS server to use instead of the system's
    #[arg(long, global = true, value_name = "IP[:PORT]")]
    dns: Option<String>,
    /// When to use colors
    #[arg(long, global = true, value_name = "WHEN", default_value = "auto")]
    color: ColorChoice,
}

#[derive(Subcommand)]
enum Command {
    /// Download files or whole folders; an interrupted download continues
    Get(GetArgs),
    /// List a folder on the server
    Ls {
        /// Remote folder (the shared root if left out)
        #[arg(default_value = "")]
        path: String,
    },
    /// Save the server address and token in a config file
    Init {
        /// Replace an existing config file
        #[arg(short, long)]
        force: bool,
        /// Default download folder
        #[arg(short, long, value_name = "DIR")]
        dest: Option<String>,
    },
    /// Show the settings in use and where each one comes from
    Config,
}

#[derive(Args)]
struct GetArgs {
    /// Remote files or folders
    #[arg(required = true, value_name = "PATH")]
    paths: Vec<String>,
    /// Folder to save into [default: the config file's, or the current folder]
    #[arg(short, long, value_name = "DIR")]
    dest: Option<PathBuf>,
    /// Give up on a file after this many failed retries [default: 8]
    #[arg(long, value_name = "N")]
    retries: Option<u32>,
    /// Seconds until a failed try stops counting, 0 for never [default: 600]
    #[arg(long, value_name = "SECONDS")]
    retry_expire: Option<u64>,
    /// Connections that fetch one file at the same time, 1 to 16 [default: 4]
    #[arg(long, value_name = "N")]
    connections: Option<u32>,
    /// Reconnect when the server sends nothing for this many seconds
    #[arg(long, value_name = "SECONDS", default_value_t = 60, value_parser = clap::value_parser!(u32).range(1..=86400))]
    idle_timeout: u32,
    /// Skip the checksum of finished files
    #[arg(long)]
    no_verify: bool,
    /// Download a damaged file again from the start instead of repairing it
    #[arg(long)]
    no_repair: bool,
    /// Print only errors
    #[arg(short, long)]
    quiet: bool,
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    match cli.global.color {
        ColorChoice::Auto => {}
        choice => {
            console::set_colors_enabled(choice == ColorChoice::Always);
            console::set_colors_enabled_stderr(choice == ColorChoice::Always);
        }
    }
    match run(cli) {
        Ok(code) => code,
        Err(Failure { code, message }) => {
            ui::error(&message);
            ExitCode::from(code)
        }
    }
}

struct Failure {
    code: u8,
    message: String,
}

fn usage(message: String) -> Failure {
    Failure { code: EXIT_USAGE, message }
}

fn failed(message: impl ToString) -> Failure {
    Failure { code: EXIT_FAILED, message: message.to_string() }
}

fn run(cli: Cli) -> Result<ExitCode, Failure> {
    let global = cli.global;
    let mut flags = Partial {
        url: global.url,
        token: global.token,
        ca: global.ca,
        dns: global.dns,
        ..Partial::default()
    };
    let config = global.config.as_deref();
    match cli.command {
        Command::Init { force, dest } => init(config, flags, dest, force),
        Command::Config => {
            show_config(&Settings::load(config, flags).map_err(usage)?);
            Ok(ExitCode::SUCCESS)
        }
        Command::Ls { path } => {
            let settings = Settings::load(config, flags).map_err(usage)?;
            ls(&settings, path.trim_matches('/'))
        }
        Command::Get(args) => {
            flags.dest = args.dest.clone();
            flags.retries = args.retries;
            flags.retry_expire = args.retry_expire;
            flags.connections = args.connections;
            get(&Settings::load(config, flags).map_err(usage)?, &args)
        }
    }
}

fn connect(settings: &Settings) -> Result<Client, Failure> {
    let url = settings.require_url().map_err(usage)?;
    let token = settings.require_token().map_err(usage)?;
    if let Some(file) = &settings.file
        && settings.token.as_ref().is_some_and(|t| t.source == config::Source::File)
        && config::is_exposed(file)
    {
        ui::warn(&format!("other users can read your token. Run: chmod 600 {}", file.display()));
    }
    open(
        url,
        token,
        settings.ca.as_ref().map(|s| s.value.as_path()),
        settings.dns.as_ref().map(|s| s.value.as_str()),
    )
}

fn open(url: &str, token: &str, ca: Option<&Path>, dns: Option<&str>) -> Result<Client, Failure> {
    let bad = |e: client::Error| usage(e.to_string());
    if let Some(dns) = dns {
        client::set_dns_server(dns).map_err(bad)?;
    }
    let mut client = Client::new(url.trim(), token.trim()).map_err(bad)?;
    if let Some(ca) = ca {
        client.set_ca_file(ca).map_err(bad)?;
    }
    Ok(client)
}

fn get(settings: &Settings, args: &GetArgs) -> Result<ExitCode, Failure> {
    let mut client = connect(settings)?;
    let stop = Arc::new(AtomicBool::new(false));
    // The first Ctrl-C (or SIGTERM) stops cleanly; a second one quits at once,
    // for when the network is blocked. SIGHUP is left alone, so nohup works.
    for signal in [SIGINT, SIGTERM] {
        signal_hook::flag::register_conditional_shutdown(signal, EXIT_STOPPED.into(), Arc::clone(&stop))
            .and_then(|_| signal_hook::flag::register(signal, Arc::clone(&stop)))
            .map_err(|e| failed(format!("cannot handle signals: {e}")))?;
    }
    let job = Job {
        paths: &args.paths,
        dest: &settings.dest.value,
        options: DownloadOptions {
            verify: !args.no_verify,
            repair: !args.no_repair,
            idle_timeout_ms: args.idle_timeout as i32 * 1000,
            connections: settings.connections.value,
        },
        retries: settings.retries.value,
        retry_window: settings.retry_window(),
        mode: Mode::detect(args.quiet),
    };
    Ok(match download::run(&mut client, &job, &stop).map_err(failed)? {
        End::AllDone => ExitCode::SUCCESS,
        End::SomeFailed => ExitCode::from(EXIT_FAILED),
        End::Stopped => ExitCode::from(EXIT_STOPPED),
    })
}

fn ls(settings: &Settings, path: &str) -> Result<ExitCode, Failure> {
    let mut entries = connect(settings)?.list(path).map_err(|e| {
        let shown = if path.is_empty() { "/" } else { path };
        failed(format!("{}: {e}", ui::clean(shown)))
    })?;
    entries.sort_by(|a, b| b.is_dir.cmp(&a.is_dir).then_with(|| a.name.cmp(&b.name)));
    match print_entries(&entries, Term::stdout().is_term()) {
        // `p2cli ls | head` closes the pipe early; that is fine.
        Err(e) if e.kind() != io::ErrorKind::BrokenPipe => Err(failed(e)),
        _ => Ok(ExitCode::SUCCESS),
    }
}

/// A table on a terminal; in a pipe, one name per line like the real ls.
fn print_entries(entries: &[Entry], table: bool) -> io::Result<()> {
    let mut out = io::stdout().lock();
    if !table {
        for e in entries {
            writeln!(out, "{}{}", e.name, if e.is_dir { "/" } else { "" })?;
        }
        return Ok(());
    }
    let sizes: Vec<String> =
        entries.iter().map(|e| if e.is_dir { "-".to_owned() } else { ui::size(e.size) }).collect();
    let width = sizes.iter().map(String::len).max().unwrap_or(0);
    for (e, size) in entries.iter().zip(&sizes) {
        let name = ui::clean(&e.name);
        let name = if e.is_dir { style(format!("{name}/")).blue().bold() } else { style(name) };
        writeln!(out, "  {}  {name}", style(format!("{size:>width$}")).dim())?;
    }
    let dirs = entries.iter().filter(|e| e.is_dir).count();
    let total = entries.iter().map(|e| e.size).sum();
    let summary = if entries.is_empty() {
        "empty folder".to_owned()
    } else {
        format!(
            "{} · {} · {}",
            ui::count(dirs, "folder"),
            ui::count(entries.len() - dirs, "file"),
            ui::size(total)
        )
    };
    writeln!(out, "  {}", style(summary).dim())
}

fn show_config(s: &Settings) {
    fn row(name: &str, value: Option<(String, config::Source)>) {
        let name = style(format!("{name:<13}")).cyan();
        match value {
            Some((value, source)) => println!("  {name} {value}  {}", style(format!("({source})")).dim()),
            None => println!("  {name} {}", style("not set").dim()),
        }
    }
    fn text<T>(s: &Setting<T>, show: impl Fn(&T) -> String) -> Option<(String, config::Source)> {
        Some((show(&s.value), s.source))
    }
    match &s.file {
        Some(path) => println!("{} {}", style("Config file").bold(), path.display()),
        None => println!("{} none (run 'p2cli init' to make one)", style("Config file").bold()),
    }
    row("url", s.url.as_ref().and_then(|v| text(v, String::clone)));
    row("token", s.token.as_ref().and_then(|v| text(v, |t| mask(t))));
    row("dest", text(&s.dest, |p| p.display().to_string()));
    row("ca", s.ca.as_ref().and_then(|v| text(v, |p| p.display().to_string())));
    row("dns", s.dns.as_ref().and_then(|v| text(v, String::clone)));
    row("retries", text(&s.retries, u32::to_string));
    row("retry_expire", text(&s.retry_expire, u64::to_string));
    row("connections", text(&s.connections, u32::to_string));
    println!("  {}", style(format!("p2f-lib {}", client::library_version())).dim());
}

/// Enough of the token to tell two apart, not enough to use it.
fn mask(token: &str) -> String {
    let shown: String = token.chars().take(8).collect();
    if token.chars().count() > 16 { format!("{shown}…") } else { "…".to_owned() }
}

fn init(
    config: Option<&Path>,
    flags: Partial,
    dest: Option<String>,
    force: bool,
) -> Result<ExitCode, Failure> {
    let path = match config {
        Some(path) => path.to_path_buf(),
        None => config::user_file().ok_or_else(|| usage("HOME is not set; pass --config FILE".to_owned()))?,
    };
    if path.exists() && !force {
        return Err(usage(format!("{} already exists. Pass --force to replace it.", path.display())));
    }
    let interactive = Term::stderr().is_term() && io::IsTerminal::is_terminal(&io::stdin());
    let ask = |given: Option<String>, label: &str, flag: &str, default: Option<&str>, secret: bool| {
        if let Some(value) = given {
            return Ok(value);
        }
        if !interactive {
            return default
                .map(str::to_owned)
                .ok_or_else(|| usage(format!("pass {flag} (there is no terminal to ask on)")));
        }
        prompt(label, default, secret).map_err(failed)
    };
    let url = ask(flags.url, "Server URL", "--url", None, false)?;
    let token = ask(flags.token, "API token", "--token", None, true)?;
    let dest = ask(dest, "Download folder", "--dest", Some("."), false)?;

    // Check before saving, but save anyway when the server is only offline.
    let mut client = open(&url, &token, flags.ca.as_deref(), flags.dns.as_deref())?;
    match client.list("") {
        Ok(_) => eprintln!("{} connected to {url}", style("✓").for_stderr().green().bold()),
        Err(e) if e.status == 401 => return Err(failed("the server refused this token")),
        Err(e) => ui::warn(&format!("could not reach the server ({e}); saving anyway")),
    }
    // The file is used from any folder, so a relative path would break.
    let ca = flags.ca.map(std::path::absolute).transpose().map_err(failed)?;
    let ca = ca.as_ref().map(|p| p.to_string_lossy());
    let new = config::NewFile {
        url: url.trim(),
        token: token.trim(),
        dest: &dest,
        ca: ca.as_deref(),
        dns: flags.dns.as_deref(),
    };
    config::write_file(&path, &new).map_err(failed)?;
    eprintln!("{} saved {}", style("✓").for_stderr().green().bold(), path.display());
    Ok(ExitCode::SUCCESS)
}

fn prompt(label: &str, default: Option<&str>, secret: bool) -> io::Result<String> {
    let term = Term::stderr();
    loop {
        let hint = default.map(|d| format!(" [{d}]")).unwrap_or_default();
        term.write_str(&format!("{}{hint}: ", style(label).for_stderr().bold()))?;
        let answer = if secret { term.read_secure_line()? } else { term.read_line()? };
        match (answer.trim(), default) {
            ("", Some(default)) => return Ok(default.to_owned()),
            ("", None) => {}
            (answer, _) => return Ok(answer.to_owned()),
        }
    }
}
