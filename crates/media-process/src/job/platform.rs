use std::{
    io,
    mem::{offset_of, size_of, size_of_val},
    os::windows::io::AsRawHandle,
    process::Child,
    ptr::null_mut,
};
use windows_sys::Win32::{
    Foundation::{ERROR_LOCK_VIOLATION, ERROR_MORE_DATA, WAIT_OBJECT_0, WAIT_TIMEOUT},
    Storage::FileSystem::{
        LOCKFILE_EXCLUSIVE_LOCK, LOCKFILE_FAIL_IMMEDIATELY, LockFileEx, UnlockFileEx,
    },
    System::{IO::OVERLAPPED, JobObjects::*, Threading::WaitForSingleObject},
};

use crate::FileGuard;

use super::Job;

/// Locks byte zero of a dedicated lock file. The locked byte is never used for I/O.
pub(super) struct ScopeLock(FileGuard);

impl ScopeLock {
    pub(super) fn try_acquire(file: FileGuard) -> io::Result<Option<Self>> {
        let mut range = OVERLAPPED::default();
        // SAFETY: file is a live synchronous file handle, and range remains valid
        // for this nonblocking call. The lock is owned by the returned guard.
        let result = unsafe {
            LockFileEx(
                file.file().as_raw_handle(),
                LOCKFILE_EXCLUSIVE_LOCK | LOCKFILE_FAIL_IMMEDIATELY,
                0,
                1,
                0,
                &mut range,
            )
        };
        if result != 0 {
            return Ok(Some(Self(file)));
        }
        let error = io::Error::last_os_error();
        if error.raw_os_error() == Some(ERROR_LOCK_VIOLATION as i32) {
            return Ok(None);
        }
        Err(error)
    }
}

impl Drop for ScopeLock {
    fn drop(&mut self) {
        let mut range = OVERLAPPED::default();
        // SAFETY: this is the same live handle and byte range used to acquire the lock.
        unsafe { UnlockFileEx(self.0.file().as_raw_handle(), 0, 1, 0, &mut range) };
    }
}

pub(super) fn root_exited(child: &Child) -> io::Result<bool> {
    // SAFETY: Child holds the original process handle live throughout this nonblocking wait.
    match unsafe { WaitForSingleObject(child.as_raw_handle(), 0) } {
        WAIT_OBJECT_0 => Ok(true),
        WAIT_TIMEOUT => Ok(false),
        _ => Err(io::Error::last_os_error()),
    }
}

pub(super) fn active_processes(job: &Job) -> io::Result<u32> {
    let mut info = JOBOBJECT_BASIC_ACCOUNTING_INFORMATION::default();
    // SAFETY: job is live, and info is the writable ABI structure for the requested class.
    let result = unsafe {
        QueryInformationJobObject(
            job.raw(),
            JobObjectBasicAccountingInformation,
            (&mut info as *mut JOBOBJECT_BASIC_ACCOUNTING_INFORMATION).cast(),
            size_of_val(&info) as u32,
            null_mut(),
        )
    };
    if result == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(info.ActiveProcesses)
}

pub(super) fn job_members(job: &Job) -> io::Result<Vec<usize>> {
    const IDS_OFFSET: usize = offset_of!(JOBOBJECT_BASIC_PROCESS_ID_LIST, ProcessIdList);
    const MAX_MEMBERS: usize = 16_384;
    let mut slots: usize = 8;
    loop {
        // usize backing provides the ABI alignment of the flexible PID array.
        let mut buffer = vec![0_usize; IDS_OFFSET / size_of::<usize>() + slots];
        let mut returned = 0;
        // SAFETY: job is live and both output pointers and the aligned buffer
        // stay valid throughout this call. The byte count is bounded above.
        let result = unsafe {
            QueryInformationJobObject(
                job.raw(),
                JobObjectBasicProcessIdList,
                buffer.as_mut_ptr().cast(),
                size_of_val(buffer.as_slice()) as u32,
                &mut returned,
            )
        };
        if result != 0 {
            // SAFETY: the allocated, initialized, aligned prefix contains both u32
            // count fields. The flexible-array elements are accessed safely below.
            let (assigned, listed) = unsafe {
                let counts = buffer.as_ptr().cast::<u32>();
                (*counts as usize, *counts.add(1) as usize)
            };
            if assigned == listed
                && listed <= slots
                && returned as usize >= IDS_OFFSET + listed * size_of::<usize>()
            {
                let ids = &buffer[IDS_OFFSET / size_of::<usize>()..];
                return Ok(ids[..listed].to_vec());
            }
        } else {
            let error = io::Error::last_os_error();
            if error.raw_os_error() != Some(ERROR_MORE_DATA as i32) {
                return Err(error);
            }
        }

        if slots == MAX_MEMBERS {
            return Err(io::Error::other(
                "could not sample a complete Job member list",
            ));
        }
        slots *= 2;
    }
}
