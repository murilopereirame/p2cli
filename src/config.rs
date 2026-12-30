//! Settings: command line, then environment, then config file, then defaults.

use std::env;
use std::fmt;
use std::fs;
use std::io::Write;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::Deserialize;

pub const DEFAULT_RETRIES: u32 = 8;
pub const DEFAULT_RETRY_EXPIRE: u64 = 600;
pub const DEFAULT_CONNECTIONS: u32 = 4;
pub const MAX_CONNECTIONS: u32 = 16;
pub const SYSTEM_CONFIG: &str = "/etc/p2cli/config.toml";

/// Every setting is optional here; both the config file and the command line
/// fill one of these. The keys are the same as in the P2PS and P5F config.
#[derive(Debug, Default, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Partial {
    pub url: Option<String>,
    pub token: Option<String>,
    pub dest: Option<PathBuf>,
    pub ca: Option<PathBuf>,
    pub dns: Option<String>,
    pub retries: Option<u32>,
    pub retry_expire: Option<u64>,
    pub connections: Option<u32>,
}

/// Where a value came from, for `p2cli config`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    Flag,
    Env,
    File,
    Default,
}

impl fmt::Display for Source {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Source::Flag => "command line",
            Source::Env => "environment",
            Source::File => "config file",
            Source::Default => "default",
        })
    }
}

#[derive(Debug, Clone)]
pub struct Setting<T> {
    pub value: T,
    pub source: Source,
}

#[derive(Debug)]
pub struct Settings {
    pub file: Option<PathBuf>,
    pub url: Option<Setting<String>>,
    pub token: Option<Setting<String>>,
    pub dest: Setting<PathBuf>,
    pub ca: Option<Setting<PathBuf>>,
    pub dns: Option<Setting<String>>,
    pub retries: Setting<u32>,
    pub retry_expire: Setting<u64>,
    pub connections: Setting<u32>,
}

impl Settings {
    /// Read the config file and merge everything. `config` is --config.
    pub fn load(config: Option<&Path>, flags: Partial) -> Result<Self, String> {
        let var = |name: &str| env::var(name).ok().filter(|v| !v.is_empty());
        let file = find_file(config, &var)?;
        let from_file = match &file {
            Some(path) => read_file(path)?,
            None => Partial::default(),
        };
        let settings = merge(file, flags, from_env(&var)?, from_file);
        if !(1..=MAX_CONNECTIONS).contains(&settings.connections.value) {
            return Err(format!(
                "connections must be 1 to {MAX_CONNECTIONS}, got {} ({})",
                settings.connections.value, settings.connections.source
            ));
        }
        Ok(settings)
    }

    pub fn require_url(&self) -> Result<&str, String> {
        self.url.as_ref().map(|s| s.value.as_str()).ok_or_else(|| missing("server URL", "--url", "P2F_URL"))
    }

    pub fn require_token(&self) -> Result<&str, String> {
        self.token
            .as_ref()
            .map(|s| s.value.as_str())
            .ok_or_else(|| missing("API token", "--token", "P2F_TOKEN"))
    }

    pub fn retry_window(&self) -> Duration {
        Duration::from_secs(self.retry_expire.value)
    }
}

fn missing(what: &str, flag: &str, var: &str) -> String {
    format!("no {what} set. Run 'p2cli init' to save one, pass {flag}, or set {var}.")
}

fn merge(file: Option<PathBuf>, flags: Partial, env: Partial, conf: Partial) -> Settings {
    fn pick<T>(flag: Option<T>, env: Option<T>, conf: Option<T>) -> Option<Setting<T>> {
        let set = |source| move |value| Setting { value, source };
        flag.map(set(Source::Flag))
            .or_else(|| env.map(set(Source::Env)))
            .or_else(|| conf.map(set(Source::File)))
    }
    fn or<T>(setting: Option<Setting<T>>, value: T) -> Setting<T> {
        setting.unwrap_or(Setting { value, source: Source::Default })
    }
    Settings {
        file,
        url: pick(flags.url, env.url, conf.url),
        token: pick(flags.token, env.token, conf.token),
        dest: or(pick(flags.dest, env.dest, conf.dest), PathBuf::from(".")),
        ca: pick(flags.ca, env.ca, conf.ca),
        dns: pick(flags.dns, env.dns, conf.dns),
        retries: or(pick(flags.retries, env.retries, conf.retries), DEFAULT_RETRIES),
        retry_expire: or(pick(flags.retry_expire, env.retry_expire, conf.retry_expire), DEFAULT_RETRY_EXPIRE),
        connections: or(pick(flags.connections, env.connections, conf.connections), DEFAULT_CONNECTIONS),
    }
}

fn from_env(var: &dyn Fn(&str) -> Option<String>) -> Result<Partial, String> {
    fn number<T: std::str::FromStr>(name: &str, value: Option<String>) -> Result<Option<T>, String> {
        value.map(|v| v.parse().map_err(|_| format!("{name} must be a whole number, got '{v}'"))).transpose()
    }
    Ok(Partial {
        url: var("P2F_URL"),
        token: var("P2F_TOKEN"),
        dest: var("P2F_DEST").map(PathBuf::from),
        ca: var("P2F_CA").map(PathBuf::from),
        dns: var("P2F_DNS"),
        retries: number("P2F_RETRIES", var("P2F_RETRIES"))?,
        retry_expire: number("P2F_RETRY_EXPIRE", var("P2F_RETRY_EXPIRE"))?,
        connections: number("P2F_CONNECTIONS", var("P2F_CONNECTIONS"))?,
    })
}

/// --config, then P2F_CONFIG (both must exist), then the user's file, then
/// the system one.
fn find_file(config: Option<&Path>, var: &dyn Fn(&str) -> Option<String>) -> Result<Option<PathBuf>, String> {
    if let Some(path) = config.map(Path::to_path_buf).or_else(|| var("P2F_CONFIG").map(PathBuf::from)) {
        if !path.exists() {
            return Err(format!("config file {} does not exist", path.display()));
        }
        return Ok(Some(path));
    }
    Ok(user_file().into_iter().chain([PathBuf::from(SYSTEM_CONFIG)]).find(|p| p.exists()))
}

/// ~/.config/p2cli/config.toml, or under XDG_CONFIG_HOME.
pub fn user_file() -> Option<PathBuf> {
    let dir = match env::var_os("XDG_CONFIG_HOME").filter(|v| !v.is_empty()) {
        Some(dir) => PathBuf::from(dir),
        None => home()?.join(".config"),
    };
    Some(dir.join("p2cli/config.toml"))
}

fn home() -> Option<PathBuf> {
    env::var_os("HOME").filter(|v| !v.is_empty()).map(PathBuf::from)
}

fn read_file(path: &Path) -> Result<Partial, String> {
    let text = fs::read_to_string(path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    let mut partial = parse(&text).map_err(|e| format!("in {}:\n{e}", path.display()))?;
    // The shell expands ~ on the command line, but nothing does in a file.
    partial.dest = partial.dest.map(expand_home);
    partial.ca = partial.ca.map(expand_home);
    Ok(partial)
}

fn parse(text: &str) -> Result<Partial, String> {
    toml::from_str(text).map_err(|e| e.to_string().trim_end().to_owned())
}

pub fn expand_home(path: PathBuf) -> PathBuf {
    match (path.strip_prefix("~"), home()) {
        (Ok(rest), Some(home)) => home.join(rest),
        _ => path,
    }
}

/// True when users other than the owner can read the file (it has a token).
pub fn is_exposed(path: &Path) -> bool {
    fs::metadata(path).is_ok_and(|m| m.permissions().mode() & 0o077 != 0)
}

/// What `p2cli init` saves.
pub struct NewFile<'a> {
    pub url: &'a str,
    pub token: &'a str,
    pub dest: &'a str,
    pub ca: Option<&'a str>,
    pub dns: Option<&'a str>,
}

/// Write a new config file that only the owner can read.
pub fn write_file(path: &Path, new: &NewFile) -> Result<(), String> {
    let fail = |e: std::io::Error| format!("cannot write {}: {e}", path.display());
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir).map_err(fail)?;
    }
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(path)
        .map_err(fail)?;
    // `mode` only applies to a new file; an existing one may be readable.
    file.set_permissions(fs::Permissions::from_mode(0o600)).map_err(fail)?;
    file.write_all(render(new).as_bytes()).map_err(fail)
}

fn render(new: &NewFile) -> String {
    let quote = |s: &str| toml::Value::from(s).to_string();
    // An unset one stays in the file as a commented example.
    let line = |key: &str, value: Option<&str>, example: &str| match value {
        Some(value) => format!("{key} = {}", quote(value)),
        None => format!("# {key} = {}", quote(example)),
    };
    let ca = line("ca", new.ca, "~/p2f-ca.pem");
    let dns = line("dns", new.dns, "10.0.0.1");
    format!(
        "# p2cli settings. Flags and P2F_* environment variables win over this file.\n\
         url = {}\n\
         token = {}\n\
         dest = {}\n\
         \n\
         # Trust this CA (or self-signed certificate) instead of the built-in list.\n\
         {ca}\n\
         # Use this DNS server instead of the system's.\n\
         {dns}\n\
         # Give up when a file fails more than this many times within retry_expire seconds.\n\
         # retries = {DEFAULT_RETRIES}\n\
         # retry_expire = {DEFAULT_RETRY_EXPIRE}\n\
         # Fetch one file over this many connections at the same time (1 to {MAX_CONNECTIONS}).\n\
         # connections = {DEFAULT_CONNECTIONS}\n",
        quote(new.url),
        quote(new.token),
        quote(new.dest),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flag_beats_env_beats_file_beats_default() {
        let part = |url: Option<&str>, dns: Option<&str>, retries| Partial {
            url: url.map(Into::into),
            dns: dns.map(Into::into),
            retries,
            ..Partial::default()
        };
        let s = merge(
            None,
            part(Some("flag"), None, None),
            part(Some("env"), Some("env"), None),
            part(Some("file"), Some("file"), Some(3)),
        );
        let url = s.url.unwrap();
        assert_eq!((url.value.as_str(), url.source), ("flag", Source::Flag));
        let dns = s.dns.unwrap();
        assert_eq!((dns.value.as_str(), dns.source), ("env", Source::Env));
        assert_eq!((s.retries.value, s.retries.source), (3, Source::File));
        assert_eq!((s.retry_expire.value, s.retry_expire.source), (600, Source::Default));
        assert!(s.token.is_none());
    }

    #[test]
    fn unknown_keys_are_an_error() {
        assert!(parse("tokn = \"x\"").unwrap_err().contains("tokn"));
    }

    #[test]
    fn rendered_file_reads_back() {
        let odd = "p2f_\"quoted\\ #";
        let p = parse(&render(&NewFile {
            url: "http://h:1",
            token: odd,
            dest: "/srv/a b",
            ca: Some("/ca.pem"),
            dns: None,
        }))
        .unwrap();
        assert_eq!(p.url.as_deref(), Some("http://h:1"));
        assert_eq!(p.token.as_deref(), Some(odd));
        assert_eq!(p.dest, Some(PathBuf::from("/srv/a b")));
        assert_eq!(p.ca, Some(PathBuf::from("/ca.pem")));
        assert_eq!((p.dns, p.retries), (None, None));
    }

    #[test]
    fn bad_number_in_env() {
        let var = |name: &str| (name == "P2F_RETRIES").then(|| "many".to_owned());
        assert!(from_env(&var).unwrap_err().contains("P2F_RETRIES"));
    }
}
