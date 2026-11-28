//! Windows Firewall: one inbound rule that lets LAN games reach the proxy's game port.
//!
//! "Ascent Proxy (LAN)": inbound, allow, UDP, local port = the LAN game port, program =
//! this exe, remote address LocalSubnet only, Private and Domain profiles (not Public).
//! Nothing for the WAN port: the hub and the peer only answer what the proxy sent, and
//! hole punching is outbound. Checking needs no admin (`netsh ... show rule`); adding and
//! removing do, so the proxy relaunches itself elevated (`--firewall-add`), which asks
//! the user through UAC.

pub const RULE: &str = "Ascent Proxy (LAN)";

/// netsh's arguments to add the rule.
pub fn add_args(port: u16, exe: &str) -> Vec<String> {
    vec![
        "advfirewall".into(),
        "firewall".into(),
        "add".into(),
        "rule".into(),
        format!("name={RULE}"),
        "dir=in".into(),
        "action=allow".into(),
        "protocol=UDP".into(),
        format!("localport={port}"),
        format!("program={exe}"),
        "remoteip=localsubnet".into(),
        "profile=private,domain".into(),
        "enable=yes".into(),
    ]
}

pub fn show_args() -> Vec<String> {
    ["advfirewall", "firewall", "show", "rule", &format!("name={RULE}"), "verbose"].iter().map(|s| s.to_string()).collect()
}

pub fn delete_args() -> Vec<String> {
    ["advfirewall", "firewall", "delete", "rule", &format!("name={RULE}")].iter().map(|s| s.to_string()).collect()
}

/// Whether `netsh ... show rule` output has an enabled rule of ours for `port` and
/// `exe`. netsh prints "Key:   value" lines, one block per rule; labels are English on
/// an English Windows, so the values are what we look at.
pub fn rule_covers(output: &str, port: u16, exe: &str) -> bool {
    let mut blocks = Vec::new();
    let mut cur: Vec<(String, String)> = Vec::new();
    for line in output.lines() {
        let Some((k, v)) = line.split_once(':') else { continue };
        let (k, v) = (k.trim().to_ascii_lowercase(), v.trim().to_string());
        if k == "rule name" && !cur.is_empty() {
            blocks.push(std::mem::take(&mut cur));
        }
        cur.push((k, v));
    }
    blocks.push(cur);
    let get = |b: &[(String, String)], k: &str| b.iter().find(|(x, _)| x == k).map(|(_, v)| v.clone()).unwrap_or_default();
    blocks.iter().any(|b| {
        get(b, "rule name") == RULE
            && get(b, "enabled").eq_ignore_ascii_case("yes")
            && get(b, "action").eq_ignore_ascii_case("allow")
            && get(b, "localport").split(',').any(|p| p.trim() == port.to_string())
            && (get(b, "program").is_empty() || get(b, "program").eq_ignore_ascii_case(exe))
    })
}

#[cfg(windows)]
mod imp {
    use super::*;
    use std::io;
    use std::os::windows::process::CommandExt;
    use std::process::Command;

    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    pub fn exe() -> String {
        std::env::current_exe().map(|p| p.display().to_string()).unwrap_or_default()
    }

    fn netsh(args: &[String]) -> io::Result<(bool, String)> {
        let o = Command::new("netsh").args(args).creation_flags(CREATE_NO_WINDOW).output()?;
        let mut s = String::from_utf8_lossy(&o.stdout).into_owned();
        s.push_str(&String::from_utf8_lossy(&o.stderr));
        Ok((o.status.success(), s))
    }

    /// Whether the rule is there for this port and this exe (no admin needed).
    pub fn check(port: u16) -> bool {
        matches!(netsh(&show_args()), Ok((true, out)) if rule_covers(&out, port, &exe()))
    }

    /// Adds the rule (needs admin): any old one of ours goes first, so there is one.
    pub fn add(port: u16) -> io::Result<String> {
        let _ = netsh(&delete_args());
        match netsh(&add_args(port, &exe()))? {
            (true, out) => Ok(out.trim().to_string()),
            (false, out) => Err(io::Error::new(io::ErrorKind::PermissionDenied, out.trim().to_string())),
        }
    }

    pub fn remove() -> io::Result<String> {
        match netsh(&delete_args())? {
            (true, out) => Ok(out.trim().to_string()),
            (false, out) => Err(io::Error::new(io::ErrorKind::Other, out.trim().to_string())),
        }
    }

    /// Runs this exe again elevated with `args` (UAC asks the user) and waits for it.
    /// `Ok(false)`: it ran and failed; `Err`: the user said no, or it couldn't start.
    pub fn elevate(args: &str) -> io::Result<bool> {
        use windows_sys::Win32::Foundation::CloseHandle;
        use windows_sys::Win32::System::Threading::{GetExitCodeProcess, WaitForSingleObject, INFINITE};
        use windows_sys::Win32::UI::Shell::{ShellExecuteExW, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW};
        use windows_sys::Win32::UI::WindowsAndMessaging::SW_HIDE;
        let w = |s: &str| s.encode_utf16().chain(Some(0)).collect::<Vec<u16>>();
        let (verb, file, params) = (w("runas"), w(&exe()), w(args));
        unsafe {
            let mut info: SHELLEXECUTEINFOW = std::mem::zeroed();
            info.cbSize = std::mem::size_of::<SHELLEXECUTEINFOW>() as u32;
            info.fMask = SEE_MASK_NOCLOSEPROCESS;
            info.lpVerb = verb.as_ptr();
            info.lpFile = file.as_ptr();
            info.lpParameters = params.as_ptr();
            info.nShow = SW_HIDE;
            if ShellExecuteExW(&mut info) == 0 {
                return Err(io::Error::last_os_error());
            }
            if info.hProcess.is_null() {
                return Ok(true);
            }
            WaitForSingleObject(info.hProcess, INFINITE);
            let mut code = 1u32;
            GetExitCodeProcess(info.hProcess, &mut code);
            CloseHandle(info.hProcess);
            Ok(code == 0)
        }
    }
}

#[cfg(windows)]
pub use imp::*;

#[cfg(test)]
mod tests {
    use super::*;

    const EXE: &str = r"C:\Games\Ascent\ascent-proxy.exe";

    fn sample(port: &str, enabled: &str, program: &str) -> String {
        format!(
            "\r\nRule Name:                            {RULE}\r\n\
             ----------------------------------------------------------------------\r\n\
             Enabled:                              {enabled}\r\n\
             Direction:                            In\r\n\
             Profiles:                             Domain,Private\r\n\
             RemoteIP:                             LocalSubnet\r\n\
             Protocol:                             UDP\r\n\
             LocalPort:                            {port}\r\n\
             Program:                              {program}\r\n\
             Action:                               Allow\r\nOk.\r\n"
        )
    }

    #[test]
    fn add_rule_is_lan_only_on_the_game_port() {
        let a = add_args(31595, EXE).join(" ");
        assert!(a.contains("name=Ascent Proxy (LAN)") && a.contains("dir=in") && a.contains("protocol=UDP"));
        assert!(a.contains("localport=31595") && a.contains(&format!("program={EXE}")));
        assert!(a.contains("remoteip=localsubnet") && a.contains("profile=private,domain"));
        assert!(!a.contains("public") && !a.contains("31596"));
    }

    #[test]
    fn show_output_is_read() {
        assert!(rule_covers(&sample("31595", "Yes", EXE), 31595, EXE));
        assert!(rule_covers(&sample("31595", "Yes", &EXE.to_lowercase()), 31595, EXE));
        assert!(!rule_covers(&sample("31597", "Yes", EXE), 31595, EXE));
        assert!(!rule_covers(&sample("31595", "No", EXE), 31595, EXE));
        assert!(!rule_covers(&sample("31595", "Yes", r"C:\elsewhere\ascent-proxy.exe"), 31595, EXE));
        assert!(!rule_covers("No rules match the specified criteria.\r\n", 31595, EXE));
        // Two blocks, the second one ours.
        let two = format!("{}{}", sample("1", "Yes", EXE).replace(RULE, "other"), sample("31595", "Yes", EXE));
        assert!(rule_covers(&two, 31595, EXE));
    }
}
