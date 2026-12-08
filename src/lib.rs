#![forbid(unsafe_code)]
// SPDX-License-Identifier: GPL-3.0-or-later
//! SigmaOS-service-wrapper: service wrapper script generator.
//!
//! Turns a declarative service spec into a runnable SysV init script
//! (`/etc/init.d/<name>`) with LSB headers and start-stop-daemon
//! semantics, or a systemd unit file. Validates specs before render.
//!
//! Spec format (key=value, `#` comments):
//!   name=...            required
//!   exec=/path/to/cmd [args...]   required
//!   user=..., group=...
//!   pidfile=/run/<name>.pid
//!   workdir=/path
//!   restart=always|on-failure|no
//!   respawn_delay=5
//!   limit_nofile=1024
//!   limit_nproc=512
//!   nice=0
//!   description=...

use std::collections::BTreeMap;
use std::fmt;

/// A parsed service spec.
#[derive(Debug, Clone)]
pub struct ServiceSpec {
    pub name: String,
    pub exec: Vec<String>,
    pub user: Option<String>,
    pub group: Option<String>,
    pub pidfile: Option<String>,
    pub workdir: Option<String>,
    pub restart: RestartPolicy,
    pub respawn_delay: u32,
    pub limit_nofile: Option<u64>,
    pub limit_nproc: Option<u64>,
    pub nice: i32,
    pub description: String,
}

/// Restart policy for the wrapper loop.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RestartPolicy {
    Always,
    OnFailure,
    No,
}

impl RestartPolicy {
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "always" => Some(Self::Always),
            "on-failure" | "onfailure" => Some(Self::OnFailure),
            "no" | "never" => Some(Self::No),
            _ => None,
        }
    }
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Always => "always",
            Self::OnFailure => "on-failure",
            Self::No => "no",
        }
    }
}

/// Validation error.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SpecError {
    MissingName,
    MissingExec,
    BadName(String),
    BadExec(String),
    BadRestart(String),
    BadNumber(String),
}

impl fmt::Display for SpecError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MissingName => write!(f, "missing required key: name"),
            Self::MissingExec => write!(f, "missing required key: exec"),
            Self::BadName(n) => write!(f, "invalid service name: {n}"),
            Self::BadExec(e) => write!(f, "invalid exec: {e}"),
            Self::BadRestart(r) => write!(f, "invalid restart policy: {r}"),
            Self::BadNumber(n) => write!(f, "invalid numeric value: {n}"),
        }
    }
}
impl std::error::Error for SpecError {}

/// Validate a service name: [a-zA-Z0-9_-]+, not starting with '-'.
pub fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && !name.starts_with('-')
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

/// Parse spec text (key=value lines).
pub fn parse_spec(text: &str) -> Result<ServiceSpec, SpecError> {
    let mut kv: BTreeMap<String, String> = BTreeMap::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
            continue;
        }
        let Some((k, v)) = line.split_once('=') else {
            continue;
        };
        kv.insert(k.trim().to_string(), v.trim().to_string());
    }
    let name = kv.get("name").cloned().unwrap_or_default();
    if name.is_empty() {
        return Err(SpecError::MissingName);
    }
    if !valid_name(&name) {
        return Err(SpecError::BadName(name));
    }
    let exec_str = kv.get("exec").cloned().unwrap_or_default();
    if exec_str.is_empty() {
        return Err(SpecError::MissingExec);
    }
    let exec: Vec<String> = exec_str.split_whitespace().map(String::from).collect();
    if exec.iter().any(|a| a.contains('\0')) {
        return Err(SpecError::BadExec(exec_str));
    }
    let restart = match kv.get("restart").map(String::as_str) {
        Some(r) => RestartPolicy::parse(r).ok_or_else(|| SpecError::BadRestart(r.to_string()))?,
        None => RestartPolicy::OnFailure,
    };
    let num = |key: &str| -> Result<Option<u64>, SpecError> {
        match kv.get(key) {
            Some(v) => v
                .parse::<u64>()
                .map(Some)
                .map_err(|_| SpecError::BadNumber(format!("{key}={v}"))),
            None => Ok(None),
        }
    };
    let nice: i32 = kv
        .get("nice")
        .map(|v| {
            v.parse()
                .map_err(|_| SpecError::BadNumber(format!("nice={v}")))
        })
        .transpose()?
        .unwrap_or(0);
    let pidfile = kv
        .get("pidfile")
        .cloned()
        .unwrap_or_else(|| format!("/run/{name}.pid"));
    Ok(ServiceSpec {
        name,
        exec,
        user: kv.get("user").cloned(),
        group: kv.get("group").cloned(),
        pidfile: Some(pidfile),
        workdir: kv.get("workdir").cloned(),
        restart,
        respawn_delay: num("respawn_delay")?.unwrap_or(5) as u32,
        limit_nofile: num("limit_nofile")?,
        limit_nproc: num("limit_nproc")?,
        nice,
        description: kv.get("description").cloned().unwrap_or_else(|| {
            format!(
                "SigmaOS service {}",
                kv.get("name").cloned().unwrap_or_default()
            )
        }),
    })
}

fn shell_quote(s: &str) -> String {
    if s.chars()
        .all(|c| c.is_ascii_alphanumeric() || "_@%+=:,./-".contains(c))
    {
        s.to_string()
    } else {
        format!("'{}'", s.replace('\'', "'\\''"))
    }
}

fn exec_argv(spec: &ServiceSpec) -> String {
    spec.exec
        .iter()
        .map(|a| shell_quote(a))
        .collect::<Vec<_>>()
        .join(" ")
}

/// Render a SysV init.d script (LSB headers, start-stop-daemon).
pub fn render_sysv(spec: &ServiceSpec) -> String {
    let name = &spec.name;
    let pidfile = spec
        .pidfile
        .clone()
        .unwrap_or_else(|| format!("/run/{name}.pid"));
    let exec = exec_argv(spec);
    let desc = spec.description.replace('\'', "'\\''");
    let user = spec
        .user
        .as_deref()
        .map(|u| format!("--chuid {u}"))
        .unwrap_or_default();
    let group = spec
        .group
        .as_deref()
        .map(|g| format!("--group {}", shell_quote(g)))
        .unwrap_or_default();
    let workdir = spec
        .workdir
        .as_ref()
        .map(|w| format!("--chdir {}", shell_quote(w)))
        .unwrap_or_default();
    let limits = [
        spec.limit_nofile.map(|n| format!("--limit nofile:{n}:{n}")),
        spec.limit_nproc.map(|n| format!("--limit nproc:{n}:{n}")),
    ]
    .into_iter()
    .flatten()
    .collect::<Vec<_>>()
    .join(" ");
    let nice = if spec.nice != 0 {
        format!("--nice-level {}", spec.nice)
    } else {
        String::new()
    };
    let ssu = [user, group, workdir, limits, nice]
        .into_iter()
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    // SysV scripts rely on start-stop-daemon; respawn supervision is
    // delegated to systemd/monit in production.
    format!(
        r#"#!/bin/sh
### BEGIN INIT INFO
# Provides:          {name}
# Required-Start:    $remote_fs $syslog
# Required-Stop:     $remote_fs $syslog
# Default-Start:     2 3 4 5
# Default-Stop:      0 1 6
# Short-Description: {desc}
# Description:       SigmaOS service wrapper for {name}
### END INIT INFO

NAME="{name}"
PIDFILE="{pidfile}"
DAEMON="{exec}"
USER_GROUP="{ssu}"

case "$1" in
  start)
    echo "Starting $NAME..."
    start-stop-daemon --start --quiet --pidfile "$PIDFILE" --make-pidfile \
        --background --exec $DAEMON $USER_GROUP \
        && echo "OK" || echo "FAIL"
    ;;
  stop)
    echo "Stopping $NAME..."
    start-stop-daemon --stop --quiet --retry=TERM/10/KILL/5 --pidfile "$PIDFILE" \
        && rm -f "$PIDFILE" && echo "OK" || echo "not running"
    ;;
  restart|force-reload)
    "$0" stop
    "$0" start
    ;;
  status)
    if [ -f "$PIDFILE" ] && kill -0 "$(cat "$PIDFILE")" 2>/dev/null; then
        echo "$NAME is running (pid $(cat "$PIDFILE"))"
        exit 0
    else
        echo "$NAME is not running"
        exit 3
    fi
    ;;
  *)
    echo "Usage: $0 {{start|stop|restart|status}}"
    exit 1
    ;;
esac
exit 0
"#,
        name = name,
        pidfile = pidfile,
        exec = exec,
        desc = desc,
        ssu = ssu,
    )
}

/// Render a systemd unit file.
pub fn render_systemd(spec: &ServiceSpec) -> String {
    let name = &spec.name;
    let exec = exec_argv(spec);
    let user = spec.user.as_deref().unwrap_or("root");
    let group = spec.group.as_deref().unwrap_or(user);
    let restart = match spec.restart {
        RestartPolicy::Always => "always",
        RestartPolicy::OnFailure => "on-failure",
        RestartPolicy::No => "no",
    };
    let mut s = String::new();
    s.push_str(&format!(
        "[Unit]\nDescription={}\nAfter=network.target\n\n[Service]\n",
        spec.description
    ));
    s.push_str(&format!("Type=simple\nUser={user}\nGroup={group}\n"));
    if let Some(w) = &spec.workdir {
        s.push_str(&format!("WorkingDirectory={}\n", shell_quote(w)));
    }
    s.push_str(&format!("ExecStart={exec}\n"));
    s.push_str(&format!("Restart={restart}\n"));
    if spec.restart != RestartPolicy::No {
        s.push_str(&format!("RestartSec={}\n", spec.respawn_delay));
    }
    if let Some(pf) = &spec.pidfile {
        s.push_str(&format!("PIDFile={}\n", shell_quote(pf)));
    }
    if let Some(n) = spec.limit_nofile {
        s.push_str(&format!("LimitNOFILE={n}\n"));
    }
    if let Some(n) = spec.limit_nproc {
        s.push_str(&format!("LimitNPROC={n}\n"));
    }
    if spec.nice != 0 {
        s.push_str(&format!("Nice={}\n", spec.nice));
    }
    s.push_str("\n[Install]\nWantedBy=multi-user.target\n");
    let _ = name;
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    const SPEC: &str = "name=mydaemon\nexec=/usr/bin/mydaemon --serve -p 8080\n\
        user=mydaemon\ngroup=mydaemon\nrestart=always\nrespawn_delay=3\n\
        limit_nofile=65536\ndescription=My Daemon\n";

    #[test]
    fn parse_full_spec() {
        let s = parse_spec(SPEC).unwrap();
        assert_eq!(s.name, "mydaemon");
        assert_eq!(s.exec, ["/usr/bin/mydaemon", "--serve", "-p", "8080"]);
        assert_eq!(s.user.as_deref(), Some("mydaemon"));
        assert_eq!(s.restart, RestartPolicy::Always);
        assert_eq!(s.limit_nofile, Some(65536));
        assert_eq!(s.pidfile.as_deref(), Some("/run/mydaemon.pid"));
    }

    #[test]
    fn missing_name() {
        assert!(matches!(
            parse_spec("exec=/bin/x"),
            Err(SpecError::MissingName)
        ));
    }

    #[test]
    fn missing_exec() {
        assert!(matches!(parse_spec("name=x"), Err(SpecError::MissingExec)));
    }

    #[test]
    fn bad_name_rejected() {
        assert!(matches!(
            parse_spec("name=../evil\nexec=/bin/x"),
            Err(SpecError::BadName(_))
        ));
        assert!(matches!(
            parse_spec("name=-rf\nexec=/bin/x"),
            Err(SpecError::BadName(_))
        ));
    }

    #[test]
    fn bad_restart_rejected() {
        assert!(matches!(
            parse_spec("name=x\nexec=/bin/x\nrestart=bogus"),
            Err(SpecError::BadRestart(_))
        ));
    }

    #[test]
    fn sysv_renders_lsb() {
        let s = parse_spec(SPEC).unwrap();
        let script = render_sysv(&s);
        assert!(script.contains("### BEGIN INIT INFO"));
        assert!(script.contains("Provides:          mydaemon"));
        assert!(script.contains("start-stop-daemon --start"));
        assert!(script.contains("--chuid mydaemon"));
        assert!(script.contains("--limit nofile:65536:65536"));
        assert!(script.contains("status)"));
    }

    #[test]
    fn systemd_renders_unit() {
        let s = parse_spec(SPEC).unwrap();
        let unit = render_systemd(&s);
        assert!(unit.contains("[Service]"));
        assert!(unit.contains("User=mydaemon"));
        assert!(unit.contains("ExecStart=/usr/bin/mydaemon --serve -p 8080"));
        assert!(unit.contains("Restart=always"));
        assert!(unit.contains("RestartSec=3"));
        assert!(unit.contains("LimitNOFILE=65536"));
        assert!(unit.contains("WantedBy=multi-user.target"));
    }

    #[test]
    fn shell_quote_special() {
        assert_eq!(shell_quote("/bin/echo"), "/bin/echo");
        assert_eq!(shell_quote("a b"), "'a b'");
        assert_eq!(shell_quote("it's"), "'it'\\''s'");
    }
}
