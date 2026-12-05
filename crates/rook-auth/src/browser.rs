//! Open the sign-in address in the person's browser. Best effort: the address is always shown too.

/// Only the addresses sign-in builds are opened: https, or http to this computer.
pub fn open(url: &str) {
    let plain_local = url.strip_prefix("http://").is_some_and(|r| {
        r.starts_with("127.0.0.1") || r.starts_with("localhost") || r.starts_with("[::1]")
    });
    if !(url.starts_with("https://") || plain_local) || url.chars().any(char::is_control) {
        return;
    }
    let (program, args): (&str, Vec<&str>) = if cfg!(target_os = "macos") {
        ("open", vec![url])
    } else if cfg!(windows) {
        ("rundll32", vec!["url.dll,FileProtocolHandler", url])
    } else {
        ("xdg-open", vec![url])
    };
    let _ = std::process::Command::new(program)
        .args(args)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn();
}
