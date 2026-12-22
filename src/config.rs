use serde::Deserialize;
use std::path::{Path, PathBuf};

/// Everything that changes from one client to the next, read from `client.toml`.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    pub client: Client,
    #[serde(default)]
    pub colors: Colors,
    #[serde(default)]
    pub server: Server,
    #[serde(default)]
    pub apps: Apps,
    #[serde(default)]
    pub crm: Crm,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Client {
    pub name: String,
    #[serde(default)]
    pub tagline: String,
    /// Image path, relative to the settings file.
    pub logo: Option<PathBuf>,
    /// Time zone for dates on the pages, like "+05:30".
    #[serde(default)]
    pub utc_offset: UtcOffset,
}

/// Minutes ahead of UTC.
#[derive(Debug, Clone, Copy, Default, Deserialize)]
#[serde(try_from = "String")]
pub struct UtcOffset(pub i64);

impl TryFrom<String> for UtcOffset {
    type Error = String;
    fn try_from(text: String) -> Result<Self, String> {
        let bad = || format!("utc_offset must look like +05:30, got {text:?}");
        let (sign, rest) = match text.as_bytes().first() {
            Some(b'+') => (1, &text[1..]),
            Some(b'-') => (-1, &text[1..]),
            _ => return Err(bad()),
        };
        let (hours, minutes) = rest.split_once(':').ok_or_else(bad)?;
        let digits = |s: &str| if s.len() == 2 { s.parse::<u8>().ok() } else { None };
        match (digits(hours), digits(minutes)) {
            (Some(h), Some(m)) if h <= 14 && m < 60 => Ok(Self(sign * (i64::from(h) * 60 + i64::from(m)))),
            _ => Err(bad()),
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Colors {
    pub primary: String,
    pub sidebar: String,
}

impl Default for Colors {
    fn default() -> Self {
        Self { primary: "#2563eb".into(), sidebar: "#101828".into() }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Server {
    pub address: String,
    pub data_file: PathBuf,
    /// Turn on when the site is served over HTTPS.
    pub secure_cookies: bool,
}

impl Default for Server {
    fn default() -> Self {
        Self { address: "127.0.0.1:8080".into(), data_file: "data/app.redb".into(), secure_cookies: false }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Apps {
    pub invoices: bool,
    pub crm: bool,
}

impl Apps {
    pub fn use_clients(&self) -> bool {
        let users = [
            self.crm,
            self.invoices,
        ];
        users.contains(&true)
    }

}

impl Default for Apps {
    fn default() -> Self {
        Self {
            invoices: true,
            crm: true,
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Crm {
    /// The steps an open deal goes through, in order.
    pub stages: Vec<String>,
}

impl Default for Crm {
    fn default() -> Self {
        Self { stages: ["New", "Contacted", "Proposal sent", "Negotiation"].map(String::from).into() }
    }
}

impl Crm {
    fn check(&self) -> Result<(), String> {
        let stages = &self.stages;
        let is_good = |(i, s): (usize, &String)| s.trim() == s && (1..=30).contains(&s.chars().count()) && !stages[..i].contains(s);
        if (1..=8).contains(&stages.len()) && stages.iter().enumerate().all(is_good) { return Ok(()) }
        Err("crm.stages must be 1 to 8 different names of at most 30 characters".into())
    }
}

pub struct Logo {
    pub content_type: &'static str,
    pub bytes: Vec<u8>,
}

impl Config {
    pub fn parse(text: &str) -> Result<Self, String> {
        let config: Self = toml::from_str(text).map_err(|e| e.to_string())?;
        if config.client.name.trim().is_empty() {
            return Err("client.name must not be empty".into());
        }
        for (key, value) in [("primary", &config.colors.primary), ("sidebar", &config.colors.sidebar)] {
            let hex = value.strip_prefix('#').unwrap_or("");
            if hex.len() != 6 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
                return Err(format!("colors.{key} must look like #2563eb, got {value:?}"));
            }
        }
        config.crm.check()?;
        Ok(config)
    }

    /// Reads the file and makes its relative paths relative to its own folder.
    pub fn load(path: &Path) -> Result<(Self, Option<Logo>), String> {
        let text = std::fs::read_to_string(path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
        let mut config = Self::parse(&text).map_err(|e| format!("{}: {e}", path.display()))?;
        let folder = path.parent().unwrap_or(Path::new(""));
        config.server.data_file = folder.join(&config.server.data_file);
        let logo = match &config.client.logo {
            None => None,
            Some(file) => Some(Logo::load(&folder.join(file))?),
        };
        Ok((config, logo))
    }
}

impl Logo {
    fn load(path: &Path) -> Result<Self, String> {
        let extension = path.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
        let content_type = match extension.as_str() {
            "svg" => "image/svg+xml",
            "png" => "image/png",
            "jpg" | "jpeg" => "image/jpeg",
            "webp" => "image/webp",
            _ => return Err(format!("client.logo must be svg, png, jpg or webp: {}", path.display())),
        };
        let bytes = std::fs::read(path).map_err(|e| format!("cannot read logo {}: {e}", path.display()))?;
        Ok(Self { content_type, bytes })
    }
}
