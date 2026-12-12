//! "Open file location" for the Processes tab (`o`), on demand only.
//!
//! The image path comes from `NtQuerySystemInformation(SystemProcessIdInformation)`, which takes
//! a PID and opens no process handle: it works the same on games, apps with the RTSS hook and
//! protected processes, and nothing of the process is opened or read (ADR 0004). The kernel
//! gives the NT path (`\Device\HarddiskVolume7\Games\game.exe`), turned into a DOS path with the
//! volume names from `QueryDosDeviceW`; Explorer is then started by its absolute path with
//! `/select,`, which hands the request to the user's shell and highlights the file.

use std::os::windows::process::CommandExt;
use std::path::Path;

use windows::Wdk::System::SystemInformation::{NtQuerySystemInformation, SYSTEM_INFORMATION_CLASS};
use windows::Win32::Foundation::{HANDLE, UNICODE_STRING};
use windows::Win32::Storage::FileSystem::{GetLogicalDrives, QueryDosDeviceW};
use windows::core::{PCWSTR, PWSTR};

use super::proc_ctl::ProcTarget;
use super::procs::identity_of;

/// `SystemProcessIdInformation` (not in the `windows` crate): PID in, image name out.
const SYSTEM_PROCESS_ID_INFORMATION: SYSTEM_INFORMATION_CLASS = SYSTEM_INFORMATION_CLASS(88);

/// `SYSTEM_PROCESS_ID_INFORMATION` from the NT headers.
#[repr(C)]
struct ProcessIdInformation {
    process_id: HANDLE,
    image_name: UNICODE_STRING,
}

/// Largest `UNICODE_STRING` in UTF-16 units (`MaximumLength` is a `u16` byte count).
const MAX_UNITS: usize = (u16::MAX as usize) / 2;

/// NT image path of `pid` (`\Device\HarddiskVolume7\...`), without opening the process.
fn nt_image_path(pid: u32) -> Result<String, String> {
    let mut buf = vec![0u16; MAX_UNITS];
    let mut info = ProcessIdInformation {
        process_id: HANDLE(std::ptr::without_provenance_mut(pid as usize)),
        image_name: UNICODE_STRING {
            Length: 0,
            MaximumLength: (MAX_UNITS * 2) as u16,
            Buffer: PWSTR(buf.as_mut_ptr()),
        },
    };
    // SAFETY: `info` is a local structure of the documented layout, with the size passed; its
    // buffer is `buf`, alive for the call and `MaximumLength` bytes long.
    let st = unsafe {
        NtQuerySystemInformation(
            SYSTEM_PROCESS_ID_INFORMATION,
            (&raw mut info).cast(),
            size_of::<ProcessIdInformation>() as u32,
            std::ptr::null_mut(),
        )
    };
    if st.is_err() {
        return Err(format!(
            "image path: NtQuerySystemInformation 0x{:08X}",
            st.0
        ));
    }
    let units = (usize::from(info.image_name.Length) / 2).min(buf.len());
    Ok(String::from_utf16_lossy(&buf[..units]))
}

/// Device of each drive letter (`('C', "\Device\HarddiskVolume3")`).
fn dos_devices() -> Vec<(char, String)> {
    // SAFETY: no preconditions.
    let mask = unsafe { GetLogicalDrives() };
    let mut out = Vec::new();
    let mut target = vec![0u16; 1024];
    for (i, letter) in ('A'..='Z').enumerate() {
        if mask & (1 << i) == 0 {
            continue;
        }
        let name = crate::win::wide(&format!("{letter}:"));
        // SAFETY: zero-terminated name; local buffer with its length.
        let n = unsafe { QueryDosDeviceW(PCWSTR(name.as_ptr()), Some(&mut target)) } as usize;
        if n == 0 {
            continue;
        }
        // The answer is a list of strings; the first one is the current mapping.
        let first = target[..n.min(target.len())].split(|&c| c == 0).next();
        if let Some(dev) = first.filter(|d| !d.is_empty()) {
            out.push((letter, String::from_utf16_lossy(dev)));
        }
    }
    out
}

/// DOS path of an NT image path: a volume device becomes its drive letter, `\Device\Mup\`
/// becomes `\\` (network share) and `\??\` is dropped. `None` for anything else (a device with
/// no drive letter, an empty name).
pub(crate) fn dos_path(nt: &str, devices: &[(char, String)]) -> Option<String> {
    if let Some(rest) = nt.strip_prefix(r"\??\") {
        return is_drive_path(rest).then(|| rest.to_string());
    }
    if let Some(mut rest) = strip_prefix_ignore_case(nt, r"\Device\Mup\") {
        // Mapped network drives can carry redirector metadata segments prefixed with `;`
        // (e.g. `\Device\Mup\;LanmanRedirector\;Z:00000000000defb4\host\share\app.exe`).
        while rest.starts_with(';') {
            let (_, after) = rest.split_once('\\')?;
            rest = after;
        }
        return (!rest.is_empty() && !rest.starts_with('\\')).then(|| format!(r"\\{rest}"));
    }
    devices
        .iter()
        .filter_map(|(letter, dev)| {
            let rest = strip_prefix_ignore_case(nt, dev)?;
            // `\Device\HarddiskVolume1` must not match `\Device\HarddiskVolume10\...`.
            (rest.starts_with('\\') && rest.len() > 1).then_some((dev.len(), letter, rest))
        })
        .max_by_key(|(len, ..)| *len)
        .map(|(_, letter, rest)| format!("{letter}:{rest}"))
}

fn is_drive_path(p: &str) -> bool {
    let b = p.as_bytes();
    b.len() > 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && b[2] == b'\\'
}

fn strip_prefix_ignore_case<'a>(s: &'a str, prefix: &str) -> Option<&'a str> {
    let head = s.get(..prefix.len())?;
    head.eq_ignore_ascii_case(prefix)
        .then(|| &s[prefix.len()..])
}

/// Opens Explorer on the folder of `target`'s executable with the file selected and returns the
/// path. The process is never opened: the path comes from the kernel by PID, and the identity
/// (name and creation time) is checked after the query, so a reused PID is refused.
pub fn open_location(target: &ProcTarget) -> Result<String, String> {
    let ProcTarget { pid, name, create } = target;
    if *pid <= 4 {
        return Err(format!("{name} has no executable file"));
    }
    let nt = match nt_image_path(*pid) {
        Ok(p) => p,
        Err(e) => {
            if matches!(identity_of(*pid), Ok(None)) {
                return Err(format!("{name} (PID {pid}) already exited"));
            }
            return Err(e);
        }
    };
    match identity_of(*pid)? {
        Some((n, c)) if n == *name && c == *create => {}
        Some(_) => return Err("process changed: select it again".into()),
        None => return Err(format!("{name} (PID {pid}) already exited")),
    }
    let path = dos_path(&nt, &dos_devices())
        .ok_or_else(|| format!("{name} has no executable file on a drive"))?;
    // A quote cannot be part of a Windows file name; refusing it keeps the argument whole.
    if path.contains('"') {
        return Err(format!("{name}: unexpected path"));
    }
    // A local file is checked (Explorer opens Documents for a missing one); a network share is
    // left to Explorer, which runs as the user: the elevated process does not touch it.
    if is_drive_path(&path) && !Path::new(&path).exists() {
        return Err(format!("{name}: the executable file no longer exists"));
    }
    let explorer = crate::win::windows_dir()
        .ok_or("Windows folder not found")?
        .join("explorer.exe");
    // `raw_arg`: Explorer reads `/select,"path"` with its own rules, not the C runtime's.
    std::process::Command::new(explorer)
        .raw_arg(format!("/select,\"{path}\""))
        .spawn()
        .map_err(|e| format!("Explorer: {e}"))?;
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn devices() -> Vec<(char, String)> {
        vec![
            ('C', r"\Device\HarddiskVolume3".into()),
            ('D', r"\Device\HarddiskVolume10".into()),
            ('E', r"\Device\HarddiskVolume1".into()),
        ]
    }

    #[test]
    fn volume_device_becomes_its_drive_letter() {
        let d = devices();
        assert_eq!(
            dos_path(r"\Device\HarddiskVolume3\Windows\explorer.exe", &d).as_deref(),
            Some(r"C:\Windows\explorer.exe")
        );
        // Volume 1 is a prefix of volume 10: the whole component must match.
        assert_eq!(
            dos_path(r"\Device\HarddiskVolume10\Games\game.exe", &d).as_deref(),
            Some(r"D:\Games\game.exe")
        );
        assert_eq!(
            dos_path(r"\device\harddiskvolume1\a.exe", &d).as_deref(),
            Some(r"E:\a.exe")
        );
    }

    #[test]
    fn network_share_and_dos_prefix() {
        let d = devices();
        assert_eq!(
            dos_path(r"\Device\Mup\server\share\tool.exe", &d).as_deref(),
            Some(r"\\server\share\tool.exe")
        );
        assert_eq!(
            dos_path(
                r"\Device\Mup\;LanmanRedirector\;Z:00000000000defb4\100.0.0.130\sun-share\tool.exe",
                &d
            )
            .as_deref(),
            Some(r"\\100.0.0.130\sun-share\tool.exe")
        );
        assert_eq!(
            dos_path(r"\??\C:\Tools\x.exe", &d).as_deref(),
            Some(r"C:\Tools\x.exe")
        );
    }

    #[test]
    fn unknown_or_empty_paths_are_refused() {
        let d = devices();
        for nt in [
            "",
            "Registry",
            r"\Device\HarddiskVolume3",
            r"\Device\HarddiskVolume3\",
            r"\Device\HarddiskVolume9\x.exe",
            r"\Device\Mup\",
            r"\Device\Mup\\x",
            r"\Device\Mup\;LanmanRedirector",
            r"\Device\Mup\;LanmanRedirector\",
            r"\Device\Mup\;LanmanRedirector\\server\share",
            r"\??\",
            r"\??\Volume{1}\x.exe",
        ] {
            assert_eq!(dos_path(nt, &d), None, "{nt:?}");
        }
    }

    #[test]
    fn own_executable_path_from_the_kernel() {
        let nt = nt_image_path(std::process::id()).expect("own image path");
        let path = dos_path(&nt, &dos_devices()).expect("DOS path");
        let exe = std::env::current_exe().expect("current exe");
        assert!(
            path.eq_ignore_ascii_case(&exe.to_string_lossy()),
            "{nt} -> {path} != {}",
            exe.display()
        );
    }

    #[test]
    fn system_processes_and_stale_targets_are_refused() {
        let system = ProcTarget {
            pid: 4,
            name: "System".into(),
            create: 0,
        };
        assert!(open_location(&system).is_err());
        let stale = ProcTarget {
            pid: std::process::id(),
            name: "not-this-one.exe".into(),
            create: 1,
        };
        let err = open_location(&stale).expect_err("identity differs");
        assert!(err.contains("process changed"), "{err}");
    }

    /// End to end on this test binary: an Explorer window opens with it selected.
    #[test]
    #[ignore = "opens an Explorer window on the desktop"]
    fn opens_explorer_on_own_executable() {
        let pid = std::process::id();
        let (name, create) = identity_of(pid).expect("list").expect("own process");
        let path = open_location(&ProcTarget { pid, name, create }).expect("opened");
        println!("{path}");
    }

    /// The kernel string goes through `dos_path`: no panic on any input, and a result always
    /// starts with a drive or `\\` and ends with the tail of the input.
    #[test]
    fn fuzz_dos_path() {
        let d = devices();
        crate::fuzz::run_text(
            "dos_path",
            &[
                r"\Device\HarddiskVolume3\Windows\explorer.exe",
                r"\Device\HarddiskVolume10\Games\game.exe",
                r"\Device\Mup\server\share\tool.exe",
                r"\Device\Mup\;LanmanRedirector\;Z:00000000000defb4\server\share\tool.exe",
                r"\??\C:\Tools\x.exe",
            ],
            512,
            |nt| {
                if let Some(p) = dos_path(nt, &d) {
                    assert!(is_drive_path(&p) || p.starts_with(r"\\"), "{nt:?} -> {p:?}");
                    let tail = &p[p.rfind('\\').unwrap_or(0)..];
                    assert!(nt.ends_with(tail), "{nt:?} -> {p:?}");
                }
            },
        );
    }
}
