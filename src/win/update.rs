//! Self-update over WinHTTP: look up the latest GitHub release, download and verify the
//! exe for this architecture, swap it in place (spec §10 "Updates"). Everything here
//! blocks; the UI thread must call it from a worker thread only.

use crate::update::{self, Release};
use std::path::{Path, PathBuf};
use std::process::Command;
use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::Security::Cryptography::{BCRYPT_SHA256_ALG_HANDLE, BCryptHash};
use windows::Win32::Storage::FileSystem::{MOVEFILE_DELAY_UNTIL_REBOOT, MoveFileExW};
use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx};
use windows::Win32::System::Threading::{
    GetExitCodeProcess, OpenProcess, PROCESS_SYNCHRONIZE, WaitForSingleObject,
};
use windows::Win32::UI::Shell::{
    SEE_MASK_NOASYNC, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW, ShellExecuteExW,
};
use windows::Win32::UI::WindowsAndMessaging::SW_HIDE;
use windows::core::{PCWSTR, w};

use super::http::get;

/// Size caps for downloads (the exe is well under 2 MB).
const MAX_API: usize = 1 << 20;
const MAX_SUMS: usize = 1 << 16;
const MAX_EXE: usize = 32 << 20;
/// How long a freshly started exe waits for its predecessor to exit.
const WAIT_PREDECESSOR_MS: u32 = 10_000;
const SUMS_NAME: &str = "SHA256SUMS.txt";
/// How long to wait for the elevated helper (the prompt included).
const WAIT_HELPER_MS: u32 = 5 * 60_000;

/// Argument that runs this exe as the elevated helper of an update (see `replace_exe`).
pub const REPLACE_FLAG: &str = "--replace-exe";

pub enum InstallError {
    /// The exe's folder rejects writes and the administrator prompt was declined or failed:
    /// the user has to download the release by hand.
    NotWritable,
    Failed(String),
}

/// SHA-256 through Windows CNG.
fn sha256(data: &[u8]) -> Result<[u8; 32], String> {
    let mut out = [0u8; 32];
    // SAFETY: plain call with valid input and output slices; the algorithm handle is a
    // pseudo-handle that needs no opening or closing.
    let status = unsafe { BCryptHash(BCRYPT_SHA256_ALG_HANDLE, None, data, &mut out) };
    if status.is_ok() {
        Ok(out)
    } else {
        Err(format!("SHA-256 failed (0x{:08X})", status.0))
    }
}

/// The latest published (non-prerelease) release.
pub fn check() -> Result<Release, String> {
    let url = format!(
        "https://api.github.com/repos/{}/releases/latest",
        update::repo_slug()
    );
    let body = get(&url, Some("application/vnd.github+json"), MAX_API)?;
    update::parse_release(&String::from_utf8_lossy(&body))
        .ok_or_else(|| "unexpected answer from GitHub".to_string())
}

/// `<exe>` + `.new` / `.old`, next to the exe.
fn sibling(exe: &Path, suffix: &str) -> PathBuf {
    let mut name = exe.as_os_str().to_owned();
    name.push(suffix);
    PathBuf::from(name)
}

/// Download and verify the release's exe, then swap it in for the running one.
/// Returns the path to start the new version from (not `current_exe`, which may follow
/// the rename).
pub fn install(release: &Release) -> Result<PathBuf, InstallError> {
    let failed = |e: String| InstallError::Failed(e);
    let asset_name = update::asset_name();
    let asset = asset_name.as_str();
    let url_of = |name: &str| {
        release
            .asset_url(name)
            .ok_or_else(|| failed(format!("{name} is not part of this release")))
    };
    let sums = get(url_of(SUMS_NAME)?, None, MAX_SUMS).map_err(failed)?;
    let expected = update::parse_sha256sums(&String::from_utf8_lossy(&sums), asset)
        .ok_or_else(|| failed(format!("no checksum for {asset}")))?;
    let exe = get(url_of(asset)?, None, MAX_EXE).map_err(failed)?;
    if sha256(&exe).map_err(failed)? != expected {
        return Err(failed("checksum mismatch".into()));
    }

    let current = super::util::exe_path();
    let (new, old) = (sibling(&current, ".new"), sibling(&current, ".old"));
    if let Err(e) = std::fs::write(&new, &exe) {
        let _ = std::fs::remove_file(&new);
        if e.kind() != std::io::ErrorKind::PermissionDenied {
            return Err(failed(e.to_string()));
        }
        // A protected folder (Program Files): swap with administrator rights.
        return install_elevated(&exe, &expected).map(|()| current);
    }
    // Windows lets a running exe be renamed, not overwritten.
    let _ = std::fs::remove_file(&old);
    if let Err(e) = std::fs::rename(&current, &old) {
        let _ = std::fs::remove_file(&new);
        return Err(failed(e.to_string()));
    }
    if let Err(e) = std::fs::rename(&new, &current) {
        let _ = std::fs::rename(&old, &current);
        let _ = std::fs::remove_file(&new);
        return Err(failed(e.to_string()));
    }
    Ok(current)
}

/// The exe's folder is not writable: stage the verified download in the temp folder and
/// run the installed exe (trusted, in the protected folder) elevated as `REPLACE_FLAG`,
/// which checks the staged file again and swaps it in. Waits for it.
fn install_elevated(exe: &[u8], sha: &[u8; 32]) -> Result<(), InstallError> {
    let staged = std::env::temp_dir().join(format!("Nitor-update-{}.exe", std::process::id()));
    std::fs::write(&staged, exe).map_err(|e| InstallError::Failed(e.to_string()))?;
    let hex: String = sha.iter().map(|b| format!("{b:02x}")).collect();
    let result = run_elevated(&format!("{REPLACE_FLAG} \"{}\" {hex}", staged.display()));
    let _ = std::fs::remove_file(&staged);
    match result {
        Ok(0) => Ok(()),
        Ok(code) => Err(InstallError::Failed(format!(
            "update helper failed ({code})"
        ))),
        // Declined at the prompt (or it could not be shown): the manual way remains.
        Err(_) => Err(InstallError::NotWritable),
    }
}

/// Run this exe with `params` through the administrator prompt; its exit code.
fn run_elevated(params: &str) -> Result<u32, String> {
    let file = super::util::wide(&super::util::exe_path().to_string_lossy());
    let params = super::util::wide(params);
    let mut info = SHELLEXECUTEINFOW {
        cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC,
        lpVerb: w!("runas"),
        lpFile: PCWSTR(file.as_ptr()),
        lpParameters: PCWSTR(params.as_ptr()),
        nShow: SW_HIDE.0,
        ..Default::default()
    };
    // SAFETY: COM for the shell on this worker thread; `info` and its strings outlive the
    // call; the process handle is waited on and closed here.
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        ShellExecuteExW(&mut info).map_err(|e| e.to_string())?;
        if info.hProcess.is_invalid() {
            return Err("no process".into());
        }
        WaitForSingleObject(info.hProcess, WAIT_HELPER_MS);
        let mut code = 1u32;
        let _ = GetExitCodeProcess(info.hProcess, &mut code);
        let _ = CloseHandle(info.hProcess);
        Ok(code)
    }
}

/// The elevated helper (`REPLACE_FLAG <staged exe> <sha256 hex>`), run as the installed
/// exe: read the staged file once, check its hash, and write those same bytes in place of
/// this exe (renamed to `.old`, removed at the next restart). Exit code 0 on success.
pub fn replace_exe(args: &[String]) -> i32 {
    let [staged, hex] = args else { return 2 };
    let Ok(bytes) = std::fs::read(staged) else {
        return 3;
    };
    let expected: Option<Vec<u8>> = (hex.len() == 64)
        .then(|| {
            (0..32)
                .map(|i| u8::from_str_radix(&hex[2 * i..2 * i + 2], 16).ok())
                .collect()
        })
        .flatten();
    match (expected, sha256(&bytes)) {
        (Some(e), Ok(got)) if e == got => {}
        _ => return 4,
    }
    let current = super::util::exe_path();
    let old = sibling(&current, ".old");
    let _ = std::fs::remove_file(&old);
    if std::fs::rename(&current, &old).is_err() {
        return 5;
    }
    if std::fs::write(&current, &bytes).is_err() {
        let _ = std::fs::remove_file(&current);
        let _ = std::fs::rename(&old, &current);
        return 6;
    }
    // The user's Nitor cannot delete it from a protected folder: Windows does at reboot.
    let wide = super::util::wide(&old.to_string_lossy());
    // SAFETY: a valid NUL-terminated path; a null target means "delete".
    unsafe {
        let _ = MoveFileExW(PCWSTR(wide.as_ptr()), None, MOVEFILE_DELAY_UNTIL_REBOOT);
    }
    0
}

/// Start `exe` (the new version); it waits for this process to exit before taking over.
pub fn restart(exe: &Path) -> Result<(), String> {
    Command::new(exe)
        .arg("--after-update")
        .arg(std::process::id().to_string())
        .spawn()
        .map(|_| ())
        .map_err(|e| e.to_string())
}

/// In the new exe: wait (up to 10 s) for the process that started the update to exit,
/// so the single-instance mutex is free.
pub fn wait_for_exit(pid: u32) {
    // SAFETY: plain calls; the handle is closed after the wait.
    unsafe {
        if let Ok(h) = OpenProcess(PROCESS_SYNCHRONIZE, false, pid) {
            WaitForSingleObject(h, WAIT_PREDECESSOR_MS);
            let _: Result<(), _> = CloseHandle(HANDLE(h.0));
        }
    }
}

/// Best effort: remove the previous version left behind by an update.
pub fn remove_old_exe() {
    let _ = std::fs::remove_file(sibling(&super::util::exe_path(), ".old"));
}
