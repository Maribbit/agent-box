use std::collections::HashSet;
use std::fs;
use std::path::Path;

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::paths::unit_name_for_id;

pub const DEFAULT_MEMORY_MAX_BYTES: u64 = 4 * 1024 * 1024 * 1024; // 4G
pub const DEFAULT_MEMORY_SWAP_MAX_BYTES: u64 = 0;
pub const DEFAULT_TASKS_MAX: u64 = 256;
pub const DEFAULT_WARN_RATIO: f64 = 0.75;

#[derive(Debug, Error)]
pub enum ConfigError {
    #[error("failed to read config file {path}: {source}")]
    Io {
        path: String,
        #[source]
        source: std::io::Error,
    },
    #[error("invalid TOML in config file {path}: {source}")]
    Toml {
        path: String,
        #[source]
        source: toml::de::Error,
    },
    #[error("invalid `{field}` value `{value}`: {reason}")]
    InvalidField {
        field: &'static str,
        value: String,
        reason: &'static str,
    },
    #[error("invalid policy combination: {0}")]
    InvalidCombination(String),
    #[error(
        "invalid session name `{0}`: must be 1..=64 chars of [A-Za-z0-9._-] without `/` or `..`"
    )]
    InvalidSessionName(String),
    #[error("session `{0}` already exists")]
    SessionExists(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum OomPolicy {
    #[default]
    Continue,
    Kill,
}

impl OomPolicy {
    pub fn as_str(self) -> &'static str {
        match self {
            OomPolicy::Continue => "continue",
            OomPolicy::Kill => "kill",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, ConfigError> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "continue" => Ok(OomPolicy::Continue),
            "kill" => Ok(OomPolicy::Kill),
            _ => Err(ConfigError::InvalidField {
                field: "oom_policy",
                value: raw.to_string(),
                reason: "expected `continue` or `kill`",
            }),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum NestedPolicy {
    #[default]
    Passthrough,
    Deny,
}

impl NestedPolicy {
    pub fn as_str(self) -> &'static str {
        match self {
            NestedPolicy::Passthrough => "passthrough",
            NestedPolicy::Deny => "deny",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, ConfigError> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "passthrough" => Ok(NestedPolicy::Passthrough),
            "deny" => Ok(NestedPolicy::Deny),
            _ => Err(ConfigError::InvalidField {
                field: "nested_policy",
                value: raw.to_string(),
                reason: "expected `passthrough` or `deny`",
            }),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct EffectivePolicy {
    pub memory_max_bytes: u64,
    pub memory_swap_max_bytes: u64,
    pub memory_high_bytes: Option<u64>,
    pub oom_policy: OomPolicy,
    pub tasks_max: u64,
    pub cpu_quota: Option<String>,
    pub warn_ratio: f64,
    pub nested_policy: NestedPolicy,
}

impl Default for EffectivePolicy {
    fn default() -> Self {
        Self {
            memory_max_bytes: DEFAULT_MEMORY_MAX_BYTES,
            memory_swap_max_bytes: DEFAULT_MEMORY_SWAP_MAX_BYTES,
            memory_high_bytes: None,
            oom_policy: OomPolicy::Continue,
            tasks_max: DEFAULT_TASKS_MAX,
            cpu_quota: None,
            warn_ratio: DEFAULT_WARN_RATIO,
            nested_policy: NestedPolicy::Passthrough,
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct CliOverrides {
    pub memory_max: Option<String>,
    pub memory_swap_max: Option<String>,
    pub memory_high: Option<String>,
    pub tasks_max: Option<u64>,
    pub cpu_quota: Option<String>,
    pub oom_policy: Option<String>,
    pub nested_policy: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
struct RawConfigFile {
    #[serde(default)]
    defaults: RawDefaults,
}

#[derive(Debug, Default, Deserialize)]
struct RawDefaults {
    memory_max: Option<String>,
    memory_swap_max: Option<String>,
    memory_high: Option<String>,
    oom_policy: Option<String>,
    tasks_max: Option<u64>,
    cpu_quota: Option<String>,
    warn_ratio: Option<f64>,
    nested_policy: Option<String>,
}

/// Parses byte size string (`0`, `512m`, `2G`, `1TiB`, etc.) into bytes.
pub fn parse_byte_size(
    raw: &str,
    allow_zero: bool,
    field: &'static str,
) -> Result<u64, ConfigError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(ConfigError::InvalidField {
            field,
            value: raw.to_string(),
            reason: "empty size string",
        });
    }

    let split_idx = trimmed
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(trimmed.len());
    let (num_part, unit_part) = trimmed.split_at(split_idx);
    if num_part.is_empty() {
        return Err(ConfigError::InvalidField {
            field,
            value: raw.to_string(),
            reason: "expected non-negative integer prefix",
        });
    }

    let base: u64 = num_part.parse().map_err(|_| ConfigError::InvalidField {
        field,
        value: raw.to_string(),
        reason: "invalid integer quantity",
    })?;

    let multiplier: u64 = match unit_part.trim().to_ascii_lowercase().as_str() {
        "" | "b" => 1,
        "k" | "ki" | "kb" | "kib" => 1024,
        "m" | "mi" | "mb" | "mib" => 1024_u64.pow(2),
        "g" | "gi" | "gb" | "gib" => 1024_u64.pow(3),
        "t" | "ti" | "tb" | "tib" => 1024_u64.pow(4),
        _ => {
            return Err(ConfigError::InvalidField {
                field,
                value: raw.to_string(),
                reason: "unsupported size suffix (expected B/K/M/G/T)",
            });
        }
    };

    let bytes = base
        .checked_mul(multiplier)
        .ok_or_else(|| ConfigError::InvalidField {
            field,
            value: raw.to_string(),
            reason: "byte size overflows u64",
        })?;

    if !allow_zero && bytes == 0 {
        return Err(ConfigError::InvalidField {
            field,
            value: raw.to_string(),
            reason: "value must be greater than zero",
        });
    }

    Ok(bytes)
}

/// Validates and normalizes `cpu_quota` (`<positive integer>%`).
pub fn parse_cpu_quota(raw: &str) -> Result<String, ConfigError> {
    let trimmed = raw.trim();
    let Some(num_str) = trimmed.strip_suffix('%') else {
        return Err(ConfigError::InvalidField {
            field: "cpu_quota",
            value: raw.to_string(),
            reason: "expected `<positive_integer>%` (e.g. `200%`)",
        });
    };
    let val: u64 = num_str
        .trim()
        .parse()
        .map_err(|_| ConfigError::InvalidField {
            field: "cpu_quota",
            value: raw.to_string(),
            reason: "expected positive integer before `%`",
        })?;
    if val == 0 {
        return Err(ConfigError::InvalidField {
            field: "cpu_quota",
            value: raw.to_string(),
            reason: "cpu_quota must be greater than 0%",
        });
    }
    Ok(format!("{val}%"))
}

/// Converts a `cpu_quota` percentage string (per-core, e.g. `"200%"`) into Windows
/// `JOBOBJECT_CPU_RATE_CONTROL_INFORMATION.CpuRate` (basis points of total logical CPU capacity, `1..=10000`).
pub fn cpu_quota_to_windows_rate(cpu_quota: &str, logical_cpus: u32) -> Result<u32, ConfigError> {
    let normalized = parse_cpu_quota(cpu_quota)?;
    let pct: u64 = normalized
        .strip_suffix('%')
        .expect("normalized cpu_quota ends with `%`")
        .parse()
        .map_err(|_| ConfigError::InvalidField {
            field: "cpu_quota",
            value: cpu_quota.to_string(),
            reason: "expected positive integer before `%`",
        })?;
    let cpus = u64::from(logical_cpus.max(1));
    // Basis points: 100% of all cores = 10000; 1 core = 10000 / cpus.
    let rate = ((pct as f64) * 100.0 / (cpus as f64)).round() as u64;
    Ok(rate.clamp(1, 10_000) as u32)
}

/// Loads `config.toml` (if present), applies CLI overrides, and validates invariants.
pub fn resolve_policy(
    config_path: Option<&Path>,
    cli: &CliOverrides,
) -> Result<EffectivePolicy, ConfigError> {
    let raw_defaults = match config_path {
        Some(path) if path.exists() => {
            let content = fs::read_to_string(path).map_err(|source| ConfigError::Io {
                path: path.display().to_string(),
                source,
            })?;
            let parsed: RawConfigFile =
                toml::from_str(&content).map_err(|source| ConfigError::Toml {
                    path: path.display().to_string(),
                    source,
                })?;
            parsed.defaults
        }
        _ => RawDefaults::default(),
    };

    let mut policy = EffectivePolicy::default();

    if let Some(s) = cli.memory_max.as_ref().or(raw_defaults.memory_max.as_ref()) {
        policy.memory_max_bytes = parse_byte_size(s, false, "memory_max")?;
    }

    if let Some(s) = cli
        .memory_swap_max
        .as_ref()
        .or(raw_defaults.memory_swap_max.as_ref())
    {
        policy.memory_swap_max_bytes = parse_byte_size(s, true, "memory_swap_max")?;
    }

    if let Some(s) = cli
        .memory_high
        .as_ref()
        .or(raw_defaults.memory_high.as_ref())
    {
        policy.memory_high_bytes = Some(parse_byte_size(s, false, "memory_high")?);
    }

    if let Some(s) = cli.oom_policy.as_ref().or(raw_defaults.oom_policy.as_ref()) {
        policy.oom_policy = OomPolicy::parse(s)?;
    }

    if let Some(s) = cli
        .nested_policy
        .as_ref()
        .or(raw_defaults.nested_policy.as_ref())
    {
        policy.nested_policy = NestedPolicy::parse(s)?;
    }

    if let Some(tasks) = cli.tasks_max.or(raw_defaults.tasks_max) {
        if tasks == 0 {
            return Err(ConfigError::InvalidField {
                field: "tasks_max",
                value: tasks.to_string(),
                reason: "tasks_max must be greater than zero",
            });
        }
        policy.tasks_max = tasks;
    }

    if let Some(s) = cli.cpu_quota.as_ref().or(raw_defaults.cpu_quota.as_ref()) {
        policy.cpu_quota = Some(parse_cpu_quota(s)?);
    }

    if let Some(ratio) = raw_defaults.warn_ratio {
        if !ratio.is_finite() || ratio <= 0.0 || ratio > 1.0 {
            return Err(ConfigError::InvalidField {
                field: "warn_ratio",
                value: ratio.to_string(),
                reason: "must be finite within (0.0, 1.0]",
            });
        }
        policy.warn_ratio = ratio;
    }

    if let Some(high) = policy.memory_high_bytes
        && high > policy.memory_max_bytes
    {
        return Err(ConfigError::InvalidCombination(format!(
            "memory_high ({high}) exceeds memory_max ({})",
            policy.memory_max_bytes
        )));
    }

    Ok(policy)
}

/// Validates an explicit `--name` session ID.
pub fn validate_session_name(name: &str) -> Result<(), ConfigError> {
    if name.is_empty()
        || name.len() > 64
        || name.contains("..")
        || !name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
    {
        return Err(ConfigError::InvalidSessionName(name.to_string()));
    }
    Ok(())
}

/// Sanitizes a CWD basename into a clean session prefix (max 24 chars, fallback `session`).
pub fn sanitize_cwd_prefix(cwd: &Path) -> String {
    let raw = cwd
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("session");

    let mut out = String::new();
    let mut prev_dash = false;
    for ch in raw.chars() {
        if ch.is_ascii_alphanumeric() || ch == '_' {
            out.push(ch.to_ascii_lowercase());
            prev_dash = false;
        } else if !prev_dash {
            out.push('-');
            prev_dash = true;
        }
    }

    let trimmed = out.trim_matches('-');
    let truncated: String = trimmed.chars().take(24).collect();
    let cleaned = truncated.trim_matches('-');
    if cleaned.is_empty() {
        "session".to_string()
    } else {
        cleaned.to_string()
    }
}

/// Generates a random-looking 4-hex suffix seeded from timestamp + pid + attempt.
fn generate_hex_suffix(attempt: u32) -> String {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0x5eed_cafe);
    let pid = u64::from(std::process::id());
    let mut x =
        nanos ^ pid.rotate_left(17) ^ (u64::from(attempt).wrapping_mul(0x9e37_79b9_7f4a_7c15));
    // SplitMix64 mixing step
    x = (x ^ (x >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    x ^= x >> 31;
    format!("{:04x}", (x & 0xffff) as u16)
}

/// Resolves or generates a unique `(session_id, unit_name)` avoiding existing sessions.
pub fn resolve_session_identity(
    explicit_name: Option<&str>,
    cwd: &Path,
    existing_ids: &HashSet<String>,
) -> Result<(String, String), ConfigError> {
    if let Some(name) = explicit_name {
        validate_session_name(name)?;
        if existing_ids.contains(name) {
            return Err(ConfigError::SessionExists(name.to_string()));
        }
        return Ok((name.to_string(), unit_name_for_id(name)));
    }

    let prefix = sanitize_cwd_prefix(cwd);
    for attempt in 0..256 {
        let candidate = format!("{prefix}-{}", generate_hex_suffix(attempt));
        if !existing_ids.contains(&candidate) {
            return Ok((candidate.clone(), unit_name_for_id(&candidate)));
        }
    }
    Err(ConfigError::SessionExists(format!(
        "exhausted unique IDs for prefix `{prefix}`"
    )))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use tempfile::NamedTempFile;

    /// Spec: T-CFG-001
    #[test]
    fn t_cfg_001_missing_config_falls_back_to_defaults() {
        let missing = Path::new("/tmp/definitely-nonexistent-agent-box-config-12345.toml");
        let policy = resolve_policy(Some(missing), &CliOverrides::default()).unwrap();

        assert_eq!(policy.memory_max_bytes, 4 * 1024_u64.pow(3));
        assert_eq!(policy.memory_swap_max_bytes, 0);
        assert_eq!(policy.memory_high_bytes, None);
        assert_eq!(policy.oom_policy, OomPolicy::Continue);
        assert_eq!(policy.tasks_max, 256);
        assert_eq!(policy.cpu_quota, None);
        assert!((policy.warn_ratio - 0.75).abs() < f64::EPSILON);
    }

    /// Spec: T-CFG-002
    #[test]
    fn t_cfg_002_byte_size_parsing_and_rejection() {
        assert_eq!(parse_byte_size("0", true, "memory_swap_max").unwrap(), 0);
        assert_eq!(
            parse_byte_size("512m", false, "memory_max").unwrap(),
            512 * 1024_u64.pow(2)
        );
        assert_eq!(
            parse_byte_size("2G", false, "memory_max").unwrap(),
            2 * 1024_u64.pow(3)
        );
        assert_eq!(
            parse_byte_size("1TiB", false, "memory_max").unwrap(),
            1024_u64.pow(4)
        );

        assert!(parse_byte_size("-1G", false, "memory_max").is_err());
        assert!(parse_byte_size("", false, "memory_max").is_err());
        assert!(parse_byte_size("10X", false, "memory_max").is_err());
        assert!(parse_byte_size("0", false, "memory_max").is_err());
    }

    /// Spec: T-CFG-003
    #[test]
    fn t_cfg_003_toml_load_with_cli_override_precedence() {
        let mut tmp = NamedTempFile::new().unwrap();
        writeln!(
            tmp,
            "[defaults]\nmemory_max = \"2G\"\ntasks_max = 128\noom_policy = \"kill\"\n"
        )
        .unwrap();

        let cli = CliOverrides {
            memory_max: Some("6G".to_string()),
            ..Default::default()
        };
        let policy = resolve_policy(Some(tmp.path()), &cli).unwrap();
        assert_eq!(policy.memory_max_bytes, 6 * 1024_u64.pow(3));
        assert_eq!(policy.tasks_max, 128);
        assert_eq!(policy.oom_policy, OomPolicy::Kill);
    }

    /// Spec: T-CFG-004
    #[test]
    fn t_cfg_004_invalid_policy_rejection() {
        let mut high_gt_max = NamedTempFile::new().unwrap();
        writeln!(
            high_gt_max,
            "[defaults]\nmemory_max = \"4G\"\nmemory_high = \"5G\"\n"
        )
        .unwrap();
        assert!(resolve_policy(Some(high_gt_max.path()), &CliOverrides::default()).is_err());

        let mut bad_ratio = NamedTempFile::new().unwrap();
        writeln!(bad_ratio, "[defaults]\nwarn_ratio = 1.5\n").unwrap();
        assert!(resolve_policy(Some(bad_ratio.path()), &CliOverrides::default()).is_err());
    }

    /// Spec: T-CFG-005
    #[test]
    fn t_cfg_005_explicit_validation_and_auto_session_naming() {
        let existing = HashSet::from(["taken-1234".to_string()]);
        assert!(resolve_session_identity(Some("bad name"), Path::new("/tmp"), &existing).is_err());
        assert!(resolve_session_identity(Some("../escape"), Path::new("/tmp"), &existing).is_err());
        assert!(
            resolve_session_identity(Some("taken-1234"), Path::new("/tmp"), &existing).is_err()
        );

        let (explicit_id, explicit_unit) =
            resolve_session_identity(Some("api_v2.test"), Path::new("/tmp"), &existing).unwrap();
        assert_eq!(explicit_id, "api_v2.test");
        assert_eq!(explicit_unit, unit_name_for_id("api_v2.test"));

        let (app_id, app_unit) =
            resolve_session_identity(None, Path::new("/tmp/my app.v1"), &existing).unwrap();
        assert!(app_id.starts_with("my-app-v1-"));
        assert_eq!(app_id.len(), "my-app-v1-".len() + 4);
        assert!(
            app_id["my-app-v1-".len()..]
                .chars()
                .all(|c| matches!(c, '0'..='9' | 'a'..='f'))
        );
        assert_eq!(app_unit, unit_name_for_id(&app_id));

        let (root_id, _) = resolve_session_identity(None, Path::new("/"), &existing).unwrap();
        assert!(root_id.starts_with("session-"));
        assert_eq!(root_id.len(), "session-".len() + 4);
    }

    /// Spec: T-CFG-006
    #[test]
    fn t_cfg_006_nested_policy_and_platform_unit_names() {
        use crate::paths::{id_from_unit_name, linux_scope_unit_for_id, windows_job_name_for_id};

        assert_eq!(
            NestedPolicy::parse("passthrough").unwrap(),
            NestedPolicy::Passthrough
        );
        assert_eq!(NestedPolicy::parse("DENY").unwrap(), NestedPolicy::Deny);
        assert!(NestedPolicy::parse("sibling").is_err());

        let mut tmp = NamedTempFile::new().unwrap();
        writeln!(tmp, "[defaults]\nnested_policy = \"deny\"\n").unwrap();
        let from_file = resolve_policy(Some(tmp.path()), &CliOverrides::default()).unwrap();
        assert_eq!(from_file.nested_policy, NestedPolicy::Deny);

        let cli = CliOverrides {
            nested_policy: Some("passthrough".to_string()),
            ..Default::default()
        };
        let overridden = resolve_policy(Some(tmp.path()), &cli).unwrap();
        assert_eq!(overridden.nested_policy, NestedPolicy::Passthrough);

        let linux_unit = linux_scope_unit_for_id("demo-1a2b");
        let win_unit = windows_job_name_for_id("demo-1a2b");
        assert_eq!(linux_unit, "agent-box-demo-1a2b.scope");
        assert_eq!(win_unit, "Local\\agent-box-demo-1a2b");
        assert_eq!(id_from_unit_name(&linux_unit), Some("demo-1a2b"));
        assert_eq!(id_from_unit_name(&win_unit), Some("demo-1a2b"));
    }

    /// Spec: T-CFG-007
    #[test]
    fn t_cfg_007_windows_cpu_quota_rate_conversion() {
        assert_eq!(cpu_quota_to_windows_rate("200%", 8).unwrap(), 2500);
        assert_eq!(cpu_quota_to_windows_rate("1%", 64).unwrap(), 2);
        assert_eq!(cpu_quota_to_windows_rate("1%", 256).unwrap(), 1);
        assert_eq!(cpu_quota_to_windows_rate("1600%", 4).unwrap(), 10_000);
        assert!(cpu_quota_to_windows_rate("0%", 8).is_err());
        assert!(cpu_quota_to_windows_rate("200", 8).is_err());
    }
}
