//! Restarts MeeRe after a crash. The login item is a LaunchAgent that only had
//! `RunAtLoad`, so a crash (e.g. inside WebKit) left the Mac without meeting detection until
//! the next login. `KeepAlive { SuccessfulExit = false }` makes launchd start it again after
//! an abnormal exit, while "Thoát MeeRe" (exit 0) still quits for good.

use std::path::{Path, PathBuf};

/// Keys added to the LaunchAgent.
const KEEP_ALIVE: &str = "  <key>KeepAlive</key>\n  <dict>\n    <key>SuccessfulExit</key>\n    <false/>\n  </dict>\n  <key>ThrottleInterval</key>\n  <integer>30</integer>\n";

/// The plist with [`KEEP_ALIVE`] added before its last `</dict>`; `None` if it already has
/// `KeepAlive`, is not a MeeRe agent, or has no top-level dict.
pub fn with_keep_alive(plist: &str) -> Option<String> {
    if plist.contains("<key>KeepAlive</key>") || !plist.contains("Contents/MacOS/meeting-recorder")
    {
        return None;
    }
    let close = plist.rfind("</dict>")?;
    // start of that line, so the indentation in front of `</dict>` stays with it
    let at = plist[..close].rfind('\n').map_or(0, |i| i + 1);
    let mut out = String::with_capacity(plist.len() + KEEP_ALIVE.len());
    out.push_str(&plist[..at]);
    out.push_str(KEEP_ALIVE);
    out.push_str(&plist[at..]);
    Some(out)
}

/// `~/Library/LaunchAgents/<name>.plist`, as written by tauri-plugin-autostart.
fn agent_path(name: &str) -> Option<PathBuf> {
    let home = std::env::var_os("HOME")?;
    Some(
        Path::new(&home)
            .join("Library/LaunchAgents")
            .join(format!("{name}.plist")),
    )
}

/// Adds KeepAlive to the login item if it exists (takes effect from the next login).
pub fn ensure_keep_alive(app_name: &str) {
    let Some(path) = agent_path(app_name) else {
        return;
    };
    let Ok(plist) = std::fs::read_to_string(&path) else {
        return;
    };
    if let Some(patched) = with_keep_alive(&plist) {
        let tmp = path.with_extension("plist.tmp");
        if std::fs::write(&tmp, patched)
            .and_then(|_| std::fs::rename(&tmp, &path))
            .is_err()
        {
            let _ = std::fs::remove_file(&tmp);
            eprintln!("cannot add KeepAlive to {}", path.display());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const AGENT: &str = "<?xml version=\"1.0\"?>\n<plist version=\"1.0\">\n  <dict>\n  <key>Label</key>\n  <string>MeeRe</string>\n  <key>ProgramArguments</key>\n  <array><string>/Applications/MeeRe.app/Contents/MacOS/meeting-recorder</string></array>\n  <key>RunAtLoad</key>\n  <true/>\n  </dict>\n</plist>";

    #[test]
    fn adds_keep_alive_once_inside_the_top_dict() {
        let out = with_keep_alive(AGENT).unwrap_or_default();
        assert!(out.contains("<key>SuccessfulExit</key>\n    <false/>"));
        assert!(out.ends_with("  </dict>\n</plist>"));
        assert!(out.find("KeepAlive") < out.rfind("</dict>"));
        assert_eq!(with_keep_alive(&out), None);
    }

    #[test]
    fn leaves_other_agents_alone() {
        assert_eq!(
            with_keep_alive(&AGENT.replace("meeting-recorder", "other")),
            None
        );
        assert_eq!(with_keep_alive("garbage meeting-recorder"), None);
    }
}
