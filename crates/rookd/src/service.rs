//! Opt-in background service (R15): a launchd user agent on macOS, a systemd user unit on Linux.
//!
//! The service restarts `rookd` only after a crash; `rookd stop` (exit 0) leaves it stopped.
//! `--dry-run` prints the file and the commands instead of touching the system.

use std::path::{Path, PathBuf};

pub const LABEL: &str = "rook.rookd";
pub const UNIT: &str = "rookd.service";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Platform {
    Launchd,
    Systemd,
}

impl Platform {
    pub fn current() -> Option<Self> {
        if cfg!(target_os = "macos") {
            Some(Self::Launchd)
        } else if cfg!(target_os = "linux") {
            Some(Self::Systemd)
        } else {
            None
        }
    }
}

/// Everything needed to render and place the service file.
pub struct Spec {
    pub exe: PathBuf,
    /// Set only when the user runs with an explicit `ROOK_HOME`.
    pub rook_home: Option<PathBuf>,
    pub log: PathBuf,
    pub user_home: PathBuf,
    pub uid: u32,
}

/// The planned file and the commands that activate or remove it.
#[derive(Debug, PartialEq, Eq)]
pub struct Plan {
    pub path: PathBuf,
    pub contents: String,
    pub install: Vec<Vec<String>>,
    pub uninstall: Vec<Vec<String>>,
}

fn xml(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

/// Quote one systemd word: backslashes and quotes escaped, `%` doubled (specifier escape).
fn sd(s: &str) -> String {
    format!(
        "\"{}\"",
        s.replace('\\', "\\\\")
            .replace('"', "\\\"")
            .replace('%', "%%")
    )
}

fn args(v: &[&str]) -> Vec<String> {
    v.iter().map(|s| (*s).to_string()).collect()
}

pub fn plan(platform: Platform, spec: &Spec) -> Plan {
    let exe = spec.exe.display().to_string();
    let log = spec.log.display().to_string();
    match platform {
        Platform::Launchd => {
            let env = spec.rook_home.as_ref().map_or(String::new(), |h| {
                format!(
                    "  <key>EnvironmentVariables</key>\n  <dict>\n    <key>ROOK_HOME</key>\n    <string>{}</string>\n  </dict>\n",
                    xml(&h.display().to_string())
                )
            });
            let contents = format!(
                r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>Label</key>
  <string>{LABEL}</string>
  <key>ProgramArguments</key>
  <array>
    <string>{exe}</string>
    <string>run</string>
  </array>
{env}  <key>RunAtLoad</key>
  <true/>
  <key>KeepAlive</key>
  <dict>
    <key>SuccessfulExit</key>
    <false/>
  </dict>
  <key>StandardErrorPath</key>
  <string>{log}</string>
</dict>
</plist>
"#,
                exe = xml(&exe),
                log = xml(&log),
            );
            let path = spec
                .user_home
                .join("Library/LaunchAgents")
                .join(format!("{LABEL}.plist"));
            let domain = format!("gui/{}", spec.uid);
            let p = path.display().to_string();
            Plan {
                install: vec![args(&["launchctl", "bootstrap", &domain, &p])],
                uninstall: vec![args(&[
                    "launchctl",
                    "bootout",
                    &format!("{domain}/{LABEL}"),
                ])],
                path,
                contents,
            }
        }
        Platform::Systemd => {
            let env = spec.rook_home.as_ref().map_or(String::new(), |h| {
                format!(
                    "Environment={}\n",
                    sd(&format!("ROOK_HOME={}", h.display()))
                )
            });
            let contents = format!(
                "[Unit]\nDescription=Rook daemon (rookd)\n\n[Service]\nExecStart={} run\n{env}Restart=on-failure\nStandardError=append:{}\n\n[Install]\nWantedBy=default.target\n",
                sd(&exe),
                log.replace('%', "%%"),
            );
            let path = spec.user_home.join(".config/systemd/user").join(UNIT);
            Plan {
                install: vec![
                    args(&["systemctl", "--user", "daemon-reload"]),
                    args(&["systemctl", "--user", "enable", "--now", UNIT]),
                ],
                uninstall: vec![args(&["systemctl", "--user", "disable", "--now", UNIT])],
                path,
                contents,
            }
        }
    }
}

/// Human-readable dry run.
pub fn describe(plan: &Plan, install: bool) -> String {
    let cmds = if install {
        &plan.install
    } else {
        &plan.uninstall
    };
    let mut out = if install {
        format!(
            "would write {}:\n\n{}\n",
            plan.path.display(),
            plan.contents
        )
    } else {
        format!("would remove {}\n", plan.path.display())
    };
    out.push_str("would run:\n");
    for c in cmds {
        out.push_str(&format!("  {}\n", c.join(" ")));
    }
    out
}

fn run(cmd: &[String]) -> anyhow::Result<()> {
    let status = std::process::Command::new(&cmd[0])
        .args(&cmd[1..])
        .status()?;
    anyhow::ensure!(status.success(), "`{}` failed ({status})", cmd.join(" "));
    Ok(())
}

pub fn install(plan: &Plan) -> anyhow::Result<()> {
    if let Some(dir) = plan.path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::write(&plan.path, &plan.contents)?;
    plan.install.iter().try_for_each(|c| run(c))
}

pub fn uninstall(plan: &Plan) -> anyhow::Result<()> {
    for c in &plan.uninstall {
        if let Err(e) = run(c) {
            tracing::warn!(error = %e, "service was not loaded");
        }
    }
    match std::fs::remove_file(&plan.path) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.into()),
        _ => Ok(()),
    }
}

/// The service runs this binary at every login, so it must not be replaceable by anyone else:
/// refuse a binary that is group/world-writable or lives in such a directory (e.g. `/tmp`).
pub fn check_exe(exe: &Path) -> anyhow::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let dir = exe.parent().unwrap_or(Path::new("/"));
    for p in [exe, dir] {
        let mode = std::fs::metadata(p)?.permissions().mode();
        anyhow::ensure!(
            mode & 0o022 == 0,
            "{} is writable by other users; install rookd to a private location (for example ~/.local/bin) and run it from there",
            p.display()
        );
    }
    Ok(())
}

/// The uid that owns `path` (the user's home), without libc.
pub fn owner_uid(path: &Path) -> std::io::Result<u32> {
    use std::os::unix::fs::MetadataExt;
    Ok(std::fs::metadata(path)?.uid())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec(home: Option<&str>) -> Spec {
        Spec {
            exe: "/opt/rook/bin/rookd".into(),
            rook_home: home.map(PathBuf::from),
            log: "/home/u/rook/logs/rookd.log".into(),
            user_home: "/home/u".into(),
            uid: 501,
        }
    }

    #[test]
    fn launchd_plist_restarts_only_on_crash_and_escapes_paths() {
        let mut s = spec(Some("/tmp/a&b"));
        s.exe = "/Apps/R<o>ok/rookd".into();
        let p = plan(Platform::Launchd, &s);
        assert_eq!(
            p.path,
            PathBuf::from("/home/u/Library/LaunchAgents/rook.rookd.plist")
        );
        assert!(
            p.contents
                .contains("<string>/Apps/R&lt;o&gt;ok/rookd</string>")
        );
        assert!(p.contents.contains("<string>/tmp/a&amp;b</string>"));
        assert!(
            p.contents
                .contains("<key>SuccessfulExit</key>\n    <false/>")
        );
        assert_eq!(
            p.install,
            vec![args(&[
                "launchctl",
                "bootstrap",
                "gui/501",
                "/home/u/Library/LaunchAgents/rook.rookd.plist"
            ])]
        );
        assert_eq!(
            p.uninstall,
            vec![args(&["launchctl", "bootout", "gui/501/rook.rookd"])]
        );
    }

    #[test]
    fn launchd_omits_rook_home_when_default() {
        let p = plan(Platform::Launchd, &spec(None));
        assert!(!p.contents.contains("ROOK_HOME"));
    }

    #[test]
    fn systemd_unit_quotes_and_escapes_specifiers() {
        let mut s = spec(Some("/data/100%rook"));
        s.exe = "/opt/my \"rook\"/rookd".into();
        let p = plan(Platform::Systemd, &s);
        assert_eq!(
            p.path,
            PathBuf::from("/home/u/.config/systemd/user/rookd.service")
        );
        assert!(
            p.contents
                .contains("ExecStart=\"/opt/my \\\"rook\\\"/rookd\" run\n"),
            "{}",
            p.contents
        );
        assert!(
            p.contents
                .contains("Environment=\"ROOK_HOME=/data/100%%rook\"\n"),
            "{}",
            p.contents
        );
        assert!(p.contents.contains("Restart=on-failure\n"));
        assert!(p.contents.contains("WantedBy=default.target\n"));
        assert_eq!(
            p.install.last().unwrap(),
            &args(&["systemctl", "--user", "enable", "--now", UNIT])
        );
    }

    #[test]
    fn check_exe_refuses_binaries_others_can_replace() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let exe = dir.path().join("rookd");
        std::fs::write(&exe, "").unwrap();
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o755)).unwrap();
        check_exe(&exe).unwrap();
        std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o775)).unwrap();
        assert!(
            check_exe(&exe)
                .unwrap_err()
                .to_string()
                .contains("writable by other users")
        );
        std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o777)).unwrap();
        assert!(check_exe(&exe).is_err(), "world-writable directory");
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
    }

    #[test]
    fn describe_lists_file_and_commands() {
        let p = plan(Platform::Systemd, &spec(None));
        let d = describe(&p, true);
        assert!(d.starts_with("would write /home/u/.config/systemd/user/rookd.service:"));
        assert!(d.contains("  systemctl --user enable --now rookd.service\n"));
        let u = describe(&p, false);
        assert!(u.contains("would remove") && u.contains("disable --now"));
    }
}
