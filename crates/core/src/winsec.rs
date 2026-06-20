//! Windows security helpers — the Win32 analogue of the Unix `0600` mode.
//!
//! Spendwall's secrets (auth.toml, session secret, gateway.toml) and its local
//! IPC endpoint are owner-only on Unix: files are `chmod 0600` and the UDS is
//! bound `0600`. Windows has no mode bits; the equivalent is a DACL that grants
//! Full Access to *only* the current user's SID and is protected from
//! inheritance. This module builds that descriptor once and applies it to
//! either a file (`restrict_file_to_current_user`) or a named pipe (via
//! `SecurityDescriptor::as_security_attributes`).
//!
//! Everything here is `#[cfg(windows)]`; Unix consumers never see it. The
//! `windows-sys` dependency is `cfg(windows)`-gated in `Cargo.toml`, so Unix
//! prebuilds never pull it (packaging invariant — see
//! docs/architecture/packaging-readiness.md).

use std::io;
use std::os::windows::ffi::OsStrExt;
use std::path::Path;

use windows_sys::Win32::Foundation::{CloseHandle, LocalFree, ERROR_INSUFFICIENT_BUFFER};
use windows_sys::Win32::Security::Authorization::{
    ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
};
use windows_sys::Win32::Security::{
    GetTokenInformation, SetFileSecurityW, TokenUser, DACL_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR,
    SECURITY_ATTRIBUTES, TOKEN_QUERY, TOKEN_USER,
};
use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

/// Encode a Rust string as a NUL-terminated UTF-16 buffer for the `*W` APIs.
fn wide(s: &str) -> Vec<u16> {
    std::ffi::OsStr::new(s).encode_wide().chain(std::iter::once(0)).collect()
}

/// The current process user's SID, as the canonical string form
/// (`"S-1-5-21-…"`), NUL-terminated UTF-16. Used to build the DACL's SDDL.
fn current_user_sid_wide() -> io::Result<Vec<u16>> {
    // SAFETY: all calls below are standard Win32 token introspection on handles
    // we own; every pointer handed out is sized by the preceding length probe.
    unsafe {
        let mut token = std::ptr::null_mut();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 {
            return Err(io::Error::last_os_error());
        }
        // First call sizes the TOKEN_USER buffer (expected to "fail" with
        // ERROR_INSUFFICIENT_BUFFER while filling `len`).
        let mut len: u32 = 0;
        let probe = GetTokenInformation(token, TokenUser, std::ptr::null_mut(), 0, &mut len);
        if probe == 0 {
            let e = io::Error::last_os_error();
            if e.raw_os_error() != Some(ERROR_INSUFFICIENT_BUFFER as i32) {
                CloseHandle(token);
                return Err(e);
            }
        }
        let mut buf = vec![0u8; len as usize];
        if GetTokenInformation(token, TokenUser, buf.as_mut_ptr().cast(), len, &mut len) == 0 {
            let e = io::Error::last_os_error();
            CloseHandle(token);
            return Err(e);
        }
        CloseHandle(token);

        // `buf` holds a TOKEN_USER whose `User.Sid` is a pointer into the same
        // buffer. Read the pointer without forming a misaligned reference.
        let token_user = buf.as_ptr() as *const TOKEN_USER;
        let sid = std::ptr::addr_of!((*token_user).User.Sid).read_unaligned();

        let mut sid_str: *mut u16 = std::ptr::null_mut();
        if ConvertSidToStringSidW(sid, &mut sid_str) == 0 {
            return Err(io::Error::last_os_error());
        }
        // Copy the LocalAlloc'd string into an owned Vec, then free it.
        let mut out = Vec::new();
        let mut p = sid_str;
        while *p != 0 {
            out.push(*p);
            p = p.add(1);
        }
        out.push(0);
        LocalFree(sid_str.cast());
        Ok(out)
    }
}

/// An owned self-relative security descriptor granting Full Access to only the
/// current user, protected from inheritance. Frees the underlying LocalAlloc'd
/// buffer on drop.
pub struct SecurityDescriptor {
    psd: PSECURITY_DESCRIPTOR,
}

// The descriptor is a heap pointer we exclusively own; safe to move across
// threads (the daemon builds it on one task and the pipe loop holds it).
unsafe impl Send for SecurityDescriptor {}
unsafe impl Sync for SecurityDescriptor {}

impl SecurityDescriptor {
    /// Build a descriptor whose DACL grants only the current user Full Access.
    ///
    /// SDDL `D:P(A;;FA;;;<sid>)`: a Protected DACL (`P`, no inherited ACEs)
    /// with one Allow (`A`) ACE granting File-All (`FA`) to the user's SID.
    pub fn current_user() -> io::Result<Self> {
        let sid = current_user_sid_wide()?;
        // SID wide string without its trailing NUL, spliced into the SDDL.
        let sid_str = String::from_utf16_lossy(&sid[..sid.len().saturating_sub(1)]);
        let sddl = wide(&format!("D:P(A;;FA;;;{sid_str})"));

        let mut psd: PSECURITY_DESCRIPTOR = std::ptr::null_mut();
        // SAFETY: `sddl` is a valid NUL-terminated UTF-16 buffer; the function
        // LocalAllocs `psd`, which we own and free in `Drop`.
        let ok = unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                sddl.as_ptr(),
                SDDL_REVISION_1 as u32,
                &mut psd,
                std::ptr::null_mut(),
            )
        };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(Self { psd })
    }

    /// A `SECURITY_ATTRIBUTES` pointing at this descriptor, for passing to
    /// `CreateNamedPipe`-style APIs. The returned struct borrows `self`, so
    /// `self` must outlive every use of the attributes.
    pub fn as_security_attributes(&self) -> SECURITY_ATTRIBUTES {
        SECURITY_ATTRIBUTES {
            nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: self.psd,
            bInheritHandle: 0,
        }
    }
}

impl Drop for SecurityDescriptor {
    fn drop(&mut self) {
        if !self.psd.is_null() {
            // SAFETY: `psd` was LocalAlloc'd by ConvertStringSecurityDescriptor…W.
            unsafe { LocalFree(self.psd.cast()) };
        }
    }
}

/// Restrict an existing file to the current user only (no inheritance) — the
/// Windows equivalent of `chmod 0600`. Best-effort callers should still treat a
/// returned error as a hard failure for secret files: a world-readable token is
/// a security defect, not a cosmetic one.
pub fn restrict_file_to_current_user(path: &Path) -> io::Result<()> {
    let sd = SecurityDescriptor::current_user()?;
    let wpath: Vec<u16> = path.as_os_str().encode_wide().chain(std::iter::once(0)).collect();
    // SetFileSecurityW applies just the DACL from our descriptor. It is a legacy
    // entry point but remains the simplest way to push a full self-relative SD
    // at a path; the modern SetNamedSecurityInfo wants the DACL extracted out.
    // SAFETY: `wpath` is NUL-terminated; `sd.psd` is a valid descriptor.
    let ok = unsafe { SetFileSecurityW(wpath.as_ptr(), DACL_SECURITY_INFORMATION, sd.psd) };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// Resolve the Windows named-pipe name the daemon binds and the CLI/SDK
/// connect to, given the configured `sdk_uds.path` and the daemon's config dir.
///
/// A configured `\\.\pipe\…` name is used verbatim — this is the frozen
/// contract with the SDK/packaging layer (`\\.\pipe\spendwall`). Anything else
/// (a relative `spendwall.sock` default carried over from Unix config, or a
/// test override pointing at a file path) is mapped to a per-dir synthetic pipe
/// name so two daemons on different config dirs stay isolated — mirroring the
/// per-dir Unix socket.
pub fn pipe_name_for(configured: &str, dir: &Path) -> String {
    use std::hash::{Hash, Hasher};
    let c = configured.trim();
    if c.starts_with(r"\\.\pipe\") || c.starts_with(r"\\?\pipe\") {
        return c.to_string();
    }
    let mut h = std::collections::hash_map::DefaultHasher::new();
    dir.hash(&mut h);
    format!(r"\\.\pipe\spendwall-{:016x}", h.finish())
}
