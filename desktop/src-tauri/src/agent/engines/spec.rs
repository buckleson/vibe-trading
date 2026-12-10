//! Claude Code's data: its name, version floor, the folders it installs to,
//! the environment it is kept out of and the limits of every probe (the web's
//! `services/agent/engines/claude.py` and the constants of `discovery.py`).

use regex::Regex;
use std::sync::LazyLock;
use std::time::Duration;

pub(crate) const KIND: &str = "claude_code";
pub(crate) const TITLE: &str = "Claude Code";
pub(crate) const CLI_NAME: &str = "claude";

/// `CLAUDE_CODE_DISABLE_FILE_MENTIONS`, which keeps an `@path` in a message
/// from being read into the prompt, needs 2.1.299; below it the variable is
/// ignored. Detection reports an older copy so a later chat feature never
/// has to start one.
pub(crate) const MIN_VERSION: &str = "2.1.299";

pub(crate) const INSTALL_COMMAND: &str = "npm install -g @anthropic-ai/claude-code";
pub(crate) const DOCS_URL: &str = "https://claude.com/claude-code";
pub(crate) const SIGN_IN_ARGS: [&str; 2] = ["auth", "login"];
pub(crate) const VERSION_ARG: &str = "--version";
pub(crate) const STATUS_ARGS: [&str; 3] = ["auth", "status", "--json"];

/// Where Claude Code keeps its own settings; a child may be told another one.
pub(crate) const HOME_ENV: &str = "CLAUDE_CONFIG_DIR";

/// Names a child never receives: a provider key would make an API sign-in
/// read as a subscription, and the others change where or how it runs.
pub(crate) const KEEP_OUT_ENV: [&str; 11] = [
    "ANTHROPIC_API_KEY",
    "ANTHROPIC_AUTH_TOKEN",
    "ANTHROPIC_BASE_URL",
    "CLAUDE_CODE_OAUTH_TOKEN",
    "CLAUDE_CODE_USE_BEDROCK",
    "CLAUDE_CODE_USE_VERTEX",
    "CLAUDECODE",
    "CLAUDE_CODE_ENTRYPOINT",
    "AWS_ACCESS_KEY_ID",
    "AWS_SECRET_ACCESS_KEY",
    "AWS_SESSION_TOKEN",
];

/// The only names copied into a child, besides the proxy variables, `LC_*`
/// and [`HOME_ENV`]. `PATH` and the temporary folders are set, never copied.
pub(crate) const BASE_ENV_NAMES: [&str; 16] = [
    "HOME",
    "USERPROFILE",
    "APPDATA",
    "LOCALAPPDATA",
    "SYSTEMROOT",
    "COMSPEC",
    "PATHEXT",
    "SYSTEMDRIVE",
    "LANG",
    "TERM",
    "USER",
    "LOGNAME",
    "USERNAME",
    "XDG_CONFIG_HOME",
    "XDG_DATA_HOME",
    "XDG_CACHE_HOME",
];
pub(crate) const PROXY_ENV_NAMES: [&str; 8] = [
    "HTTP_PROXY",
    "HTTPS_PROXY",
    "NO_PROXY",
    "ALL_PROXY",
    "http_proxy",
    "https_proxy",
    "no_proxy",
    "all_proxy",
];
pub(crate) const TMP_ENV_NAMES: [&str; 3] = ["TMPDIR", "TEMP", "TMP"];

/// Install folders under the home folder on macOS and Linux, in search order.
pub(crate) const POSIX_HOME_FOLDERS: [&str; 6] = [
    ".local/bin",
    ".npm-global/bin",
    ".volta/bin",
    ".bun/bin",
    ".asdf/shims",
    ".local/share/mise/shims",
];
/// Where nvm keeps one folder per Node version.
pub(crate) const NVM_VERSIONS: &str = ".nvm/versions/node";
/// Absolute folders searched last on macOS and Linux.
pub(crate) const SYSTEM_FOLDERS: [&str; 2] = ["/opt/homebrew/bin", "/usr/local/bin"];
/// Install folders under the home folder on Windows, after `%APPDATA%\npm`.
pub(crate) const WINDOWS_HOME_FOLDERS: [&str; 1] = [".local/bin"];
pub(crate) const DEFAULT_PATHEXT: &str = ".COM;.EXE;.BAT;.CMD";

pub(crate) const VERSION_TIMEOUT: Duration = Duration::from_secs(8);
pub(crate) const STATUS_TIMEOUT: Duration = Duration::from_secs(8);
pub(crate) const LOGIN_SHELL_TIMEOUT: Duration = Duration::from_secs(5);
/// One stream of a version or status answer.
pub(crate) const OUTPUT_CAP: usize = 64 * 1024;
pub(crate) const LOGIN_SHELL_CAP: usize = 1024 * 1024;
/// A shown answer is this old before the next read starts a new check.
pub(crate) const SNAPSHOT_TTL: Duration = Duration::from_secs(60);

/// The name of the one MCP server a chat turn mounts: HyperTrade's own tools.
pub(crate) const SERVER_NAME: &str = "hypertrade";

/// What a chat turn adds to the environment of [`super::probe::child_env`].
/// `ENABLE_TOOL_SEARCH=false` keeps the CLI from deferring the mounted tools
/// (`--tools ""` leaves its own tool search off, so nothing would load them).
pub(crate) const TURN_ENV: [(&str, &str); 6] = [
    ("CLAUDE_CODE_DISABLE_FILE_MENTIONS", "1"),
    ("CLAUDE_CODE_DISABLE_AUTO_MEMORY", "1"),
    ("CLAUDE_CODE_DISABLE_BACKGROUND_TASKS", "1"),
    ("CLAUDE_CODE_DISABLE_CRON", "1"),
    ("MCP_TOOL_TIMEOUT", "540000"),
    ("ENABLE_TOOL_SEARCH", "false"),
];

/// One line of a turn's stdout, and all of it.
pub(crate) const TURN_LINE_MAX: usize = 4 * 1024 * 1024;
pub(crate) const TURN_OUTPUT_MAX: usize = 64 * 1024 * 1024;
/// Chat turns running at once.
pub(crate) const MAX_TURNS: usize = 2;
/// A snapshot older than this is not trusted to start a turn.
pub(crate) const READY_TTL: Duration = Duration::from_secs(600);
/// What a turn's stderr keeps; the rest is read and dropped so the pipe
/// never fills.
pub(crate) const STDERR_KEEP: usize = 16 * 1024;
/// The `--effort` values the CLI takes; "off" sends none.
pub(crate) const EFFORTS: [&str; 3] = ["low", "medium", "high"];

static VERSION_LINE: LazyLock<Option<Regex>> = LazyLock::new(|| {
    Regex::new(r"(?m)^\s*(?P<version>\d+\.\d+\.\d+[0-9A-Za-z.+-]*)\s+\(Claude Code\)\s*$").ok()
});

/// What `claude --version` prints: `2.1.284 (Claude Code)`, on a line of its
/// own. Another program's answer never matches, so it is never taken for it.
/// `None` when the pattern could not be built: a match is never guessed.
pub(crate) fn version_pattern() -> Option<&'static Regex> {
    VERSION_LINE.as_ref()
}
