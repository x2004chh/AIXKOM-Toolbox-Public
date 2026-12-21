//! L11e: the release EXE uses the GUI subsystem (`main.rs:1`), so double-clicking it opens no
//! console window and closing a terminal no longer ends the program. Command-line modes that
//! print a reply call [`attach_parent_for_output`] first.

/// Make stdout/stderr usable for a command-line reply without disturbing the caller's wiring.
///
/// A standard handle the parent already supplied (a file or pipe, as `packaging/rust/archive.py`
/// uses to capture `self-test-stdout.txt`) is kept as it is. Only handles that are missing are
/// pointed at the parent terminal's console, and only if the parent has one; otherwise nothing
/// changes and output is discarded as before. Exit codes are unaffected.
///
/// Never call this on the window path: a process attached to a terminal's console is ended by
/// Windows when that terminal closes, which is exactly the L11e defect.
#[cfg(windows)]
pub(crate) fn attach_parent_for_output() {
    use std::ptr::{null, null_mut};
    use windows_sys::Win32::{
        Foundation::{GENERIC_READ, GENERIC_WRITE, INVALID_HANDLE_VALUE},
        Storage::FileSystem::{CreateFileW, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING},
        System::Console::{
            ATTACH_PARENT_PROCESS, AttachConsole, GetStdHandle, STD_ERROR_HANDLE, STD_HANDLE,
            STD_OUTPUT_HANDLE, SetStdHandle,
        },
    };

    let missing = |id: STD_HANDLE| {
        // SAFETY: GetStdHandle takes no pointers and only reads this process's parameters.
        let handle = unsafe { GetStdHandle(id) };
        handle.is_null() || handle == INVALID_HANDLE_VALUE
    };
    let targets: Vec<STD_HANDLE> = [STD_OUTPUT_HANDLE, STD_ERROR_HANDLE]
        .into_iter()
        .filter(|id| missing(*id))
        .collect();
    if targets.is_empty() {
        return;
    }
    // SAFETY: no pointers. Fails harmlessly when the parent has no console (Explorer, a
    // service) or this process already has one (debug builds use the console subsystem).
    if unsafe { AttachConsole(ATTACH_PARENT_PROCESS) } == 0 {
        return;
    }
    let name: Vec<u16> = "CONOUT$\0".encode_utf16().collect();
    // SAFETY: `name` is NUL-terminated and outlives the call; no security attributes or
    // template handle are passed.
    let console = unsafe {
        CreateFileW(
            name.as_ptr(),
            GENERIC_READ | GENERIC_WRITE,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            null(),
            OPEN_EXISTING,
            0,
            null_mut(),
        )
    };
    if console.is_null() || console == INVALID_HANDLE_VALUE {
        return;
    }
    for id in targets {
        // SAFETY: `console` is a valid handle owned for the rest of the process; std reads
        // the standard handles on every write, so later println!/eprintln! use it.
        unsafe {
            SetStdHandle(id, console);
        }
    }
}

#[cfg(not(windows))]
pub(crate) fn attach_parent_for_output() {}
