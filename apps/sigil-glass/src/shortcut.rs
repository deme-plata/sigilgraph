//! The two things this program asks the desktop to do: open a web page, and keep a
//! shortcut to SIGIL Glass where the user starts programs.

use std::path::PathBuf;
use std::process::{Command, Stdio};

/// Open `url` in the user's browser.
pub fn open_in_browser(url: &str) -> Result<(), String> {
    let mut cmd = if cfg!(windows) {
        // Not `cmd /c start`: that reports success even when nothing can open the page.
        let mut c = Command::new("rundll32");
        c.args(["url.dll,FileProtocolHandler", url]);
        c
    } else if cfg!(target_os = "macos") {
        let mut c = Command::new("open");
        c.arg(url);
        c
    } else {
        let mut c = Command::new("xdg-open");
        c.arg(url);
        c
    };
    cmd.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn().map(|_| ()).map_err(|e| e.to_string())
}

/// The `.desktop` entry for Linux app menus.
pub fn desktop_entry(exe: &str) -> String {
    format!(
        "[Desktop Entry]\nType=Application\nName=SIGIL Glass\nComment=A window onto a SIGIL node\nExec=\"{exe}\"\nTerminal=false\nCategories=Network;Finance;\nStartupWMClass=sigil-glass\n"
    )
}

/// The PowerShell that writes a Windows shortcut (`.lnk`) to `exe` at `lnk`, with the
/// sigil `.ico` at `icon` (empty for none, then the shortcut keeps the default icon).
/// Single quotes are doubled, PowerShell's way of writing one inside a quoted string.
pub fn windows_script(exe: &str, lnk: &str, icon: &str) -> String {
    let q = |s: &str| s.replace('\'', "''");
    let icon_line = if icon.is_empty() { String::new() } else { format!("$s.IconLocation='{}';", q(icon)) };
    format!(
        "$s=(New-Object -ComObject WScript.Shell).CreateShortcut('{}');$s.TargetPath='{}';{}$s.Description='SIGIL Glass - a window onto a SIGIL node';$s.Save()",
        q(lnk),
        q(exe),
        icon_line
    )
}

/// Add the shortcut; says where it went.
pub fn install() -> Result<String, String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let exe_s = exe.to_string_lossy().into_owned();
    if cfg!(windows) {
        let home = std::env::var_os("USERPROFILE").map(PathBuf::from).ok_or("no user folder")?;
        // drop the sigil .ico next to the program and point the shortcut at it, so the
        // shortcut shows the mark too; if it cannot be written the shortcut is still made,
        // just with the default icon.
        let icon_s = exe
            .parent()
            .map(|p| p.join("sigil-glass.ico"))
            .filter(|p| std::fs::write(p, include_bytes!("icon.ico")).is_ok())
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_default();
        let mut made = Vec::new();
        let mut places = vec![home.join("Desktop")];
        if let Some(appdata) = std::env::var_os("APPDATA") {
            places.push(PathBuf::from(appdata).join("Microsoft").join("Windows").join("Start Menu").join("Programs"));
        }
        for dir in places.into_iter().filter(|d| d.is_dir()) {
            let lnk = dir.join("SIGIL Glass.lnk");
            let ok = Command::new("powershell")
                .args(["-NoProfile", "-NonInteractive", "-Command", &windows_script(&exe_s, &lnk.to_string_lossy(), &icon_s)])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .map(|s| s.success())
                .unwrap_or(false);
            if ok && lnk.is_file() {
                made.push(dir.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default());
            }
        }
        if made.is_empty() {
            return Err("Windows did not create the shortcut".into());
        }
        Ok(format!("Shortcut added: {}", made.join(" and ")))
    } else {
        let base = std::env::var_os("XDG_DATA_HOME")
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local").join("share")))
            .ok_or("no home folder")?;
        let dir = base.join("applications");
        std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        let file = dir.join("sigil-glass.desktop");
        std::fs::write(&file, desktop_entry(&exe_s)).map_err(|e| e.to_string())?;
        Ok("Shortcut added to the app menu".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_shortcut_points_at_this_program() {
        let e = desktop_entry("/opt/sigil/sigil-glass");
        assert!(e.starts_with("[Desktop Entry]\n") && e.contains("\nExec=\"/opt/sigil/sigil-glass\"\n") && e.contains("\nTerminal=false\n"));
        let s = windows_script(r"C:\Users\O'Brien\sigil-glass.exe", r"C:\Users\O'Brien\Desktop\SIGIL Glass.lnk", r"C:\Users\O'Brien\sigil-glass.ico");
        assert!(s.contains(r"CreateShortcut('C:\Users\O''Brien\Desktop\SIGIL Glass.lnk')"), "{s}");
        assert!(s.contains(r"$s.TargetPath='C:\Users\O''Brien\sigil-glass.exe'") && s.ends_with("$s.Save()"));
        assert!(s.contains(r"$s.IconLocation='C:\Users\O''Brien\sigil-glass.ico'"), "{s}");
        // no icon line when there is no icon
        assert!(!windows_script("a", "b", "").contains("IconLocation"));
    }
}
