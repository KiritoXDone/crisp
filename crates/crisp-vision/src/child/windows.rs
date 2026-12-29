//! The pack must join the job before it can create children or share pipes.
//! Keep the kernel32 declarations local to avoid enabling extra SDK features.
use std::{
    io,
    os::windows::{
        io::{AsRawHandle, FromRawHandle, OwnedHandle, RawHandle},
        process::CommandExt,
    },
    process::{Child, Command},
    ptr::null,
};

const CREATE_SUSPENDED: u32 = 4;
const JOB_OBJECT_EXTENDED_LIMIT_INFORMATION: i32 = 9;
const JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE: u32 = 0x2000;
const TH32CS_SNAPTHREAD: u32 = 4;
const THREAD_SUSPEND_RESUME: u32 = 2;
const THREAD_QUERY_LIMITED_INFORMATION: u32 = 0x800;

#[derive(Default)]
#[repr(C)]
struct BasicLimits {
    process_time: i64,
    job_time: i64,
    flags: u32,
    minimum_working_set: usize,
    maximum_working_set: usize,
    active_processes: u32,
    affinity: usize,
    priority: u32,
    scheduling: u32,
}

#[derive(Default)]
#[repr(C)]
struct ExtendedLimits {
    basic: BasicLimits,
    io_counters: [u64; 6],
    memory_limits_and_peaks: [usize; 4],
}

#[derive(Default)]
#[repr(C)]
struct ThreadEntry {
    size: u32,
    usage: u32,
    id: u32,
    owner_pid: u32,
    base_priority: i32,
    priority_delta: i32,
    flags: u32,
}

// SAFETY: kernel32 signatures and repr(C) layouts match jobapi2.h,
// winnt.h, tlhelp32.h and processthreadsapi.h.
#[link(name = "kernel32")]
unsafe extern "system" {
    fn CreateJobObjectW(attributes: *const std::ffi::c_void, name: *const u16) -> RawHandle;
    fn SetInformationJobObject(
        job: RawHandle,
        class: i32,
        info: *const ExtendedLimits,
        size: u32,
    ) -> i32;
    fn AssignProcessToJobObject(job: RawHandle, process: RawHandle) -> i32;
    fn CreateToolhelp32Snapshot(flags: u32, pid: u32) -> RawHandle;
    fn Thread32First(snapshot: RawHandle, entry: *mut ThreadEntry) -> i32;
    fn Thread32Next(snapshot: RawHandle, entry: *mut ThreadEntry) -> i32;
    fn OpenThread(access: u32, inherit: i32, id: u32) -> RawHandle;
    fn GetProcessIdOfThread(thread: RawHandle) -> u32;
    fn ResumeThread(thread: RawHandle) -> u32;
}

fn create_job() -> io::Result<OwnedHandle> {
    // SAFETY: Null arguments create a new unnamed, non-inheritable job.
    let raw = unsafe { CreateJobObjectW(null(), null()) };
    if raw.is_null() {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: CreateJobObjectW transferred a unique handle on success.
    let job = unsafe { OwnedHandle::from_raw_handle(raw) };
    let mut limits = ExtendedLimits::default();
    limits.basic.flags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
    // SAFETY: The job stays live while kernel32 reads this exact structure.
    if unsafe {
        SetInformationJobObject(
            raw,
            JOB_OBJECT_EXTENDED_LIMIT_INFORMATION,
            &limits,
            size_of::<ExtendedLimits>() as u32,
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    Ok(job)
}

// The workspace MSRV does not expose Child::main_thread_handle. A newly
// created suspended process has one thread. Recheck ownership after opening.
fn resume(pid: u32) -> io::Result<()> {
    // SAFETY: Thread snapshots ignore the process ID argument.
    let raw = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0) };
    if raw == (-1isize) as RawHandle {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: A successful snapshot is an owned CloseHandle-compatible handle.
    let _snapshot = unsafe { OwnedHandle::from_raw_handle(raw) };
    let mut entry = ThreadEntry {
        size: size_of::<ThreadEntry>() as u32,
        ..Default::default()
    };
    // SAFETY: The snapshot is live and entry is writable with dwSize set.
    let mut more = unsafe { Thread32First(raw, &mut entry) };
    while more != 0 {
        if entry.owner_pid == pid {
            // SAFETY: This requests a non-inheritable handle for the enumerated ID.
            let thread = unsafe {
                OpenThread(
                    THREAD_SUSPEND_RESUME | THREAD_QUERY_LIMITED_INFORMATION,
                    0,
                    entry.id,
                )
            };
            if thread.is_null() {
                return Err(io::Error::last_os_error());
            }
            // SAFETY: The non-null OpenThread result has a single owner.
            let _thread = unsafe { OwnedHandle::from_raw_handle(thread) };
            // SAFETY: The thread handle grants query and resume rights. Only
            // resume a thread that still belongs to our suspended child.
            if unsafe { GetProcessIdOfThread(thread) == pid && ResumeThread(thread) == 1 } {
                return Ok(());
            }
            return Err(io::Error::other("could not resume translation helper"));
        }
        entry.size = size_of::<ThreadEntry>() as u32;
        // SAFETY: Same live snapshot and initialized storage as Thread32First.
        more = unsafe { Thread32Next(raw, &mut entry) };
    }
    Err(io::Error::last_os_error())
}

pub(super) fn spawn(cmd: &mut Command) -> io::Result<(Child, OwnedHandle)> {
    let job = create_job()?;
    let mut child = cmd.creation_flags(CREATE_SUSPENDED).spawn()?;
    // SAFETY: Both handles remain owned and live throughout assignment.
    let result =
        if unsafe { AssignProcessToJobObject(job.as_raw_handle(), child.as_raw_handle()) } == 0 {
            Err(io::Error::last_os_error())
        } else {
            resume(child.id())
        };
    if let Err(error) = result {
        let _ = child.kill();
        let _ = child.wait();
        return Err(error);
    }
    Ok((child, job))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        fs,
        os::windows::fs::OpenOptionsExt,
        thread,
        time::{Duration, Instant},
    };

    // Run the same test binary as helper and grandchild. Only these private
    // invocations have the sentinel arguments and temporary working directory.
    fn helper(role: &str) -> Command {
        let mut command = Command::new(std::env::current_exe().unwrap());
        command.args([
            "--exact",
            "child::windows::tests::job_closes_inherited_pipes",
            "--skip",
            role,
        ]);
        command
    }

    #[test]
    fn job_closes_inherited_pipes() {
        if std::env::args().any(|a| a == "crisp-test-grandchild") {
            let _lock = fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .share_mode(0)
                .open("alive")
                .unwrap();
            thread::sleep(Duration::from_secs(20));
            return;
        }
        if std::env::args().any(|a| a == "crisp-test-child") {
            let mut child = helper("crisp-test-grandchild").spawn().unwrap();
            child.wait().unwrap();
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let mut cmd = helper("crisp-test-child");
        cmd.current_dir(dir.path());
        let error =
            crate::child::exchange(&mut cmd, vec![], 4096, Duration::from_secs(3)).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::TimedOut);
        let marker = dir.path().join("alive");
        assert!(marker.exists());
        let deadline = Instant::now() + Duration::from_secs(2);
        while fs::remove_file(&marker).is_err() {
            assert!(Instant::now() < deadline, "descendant survived job close");
            thread::sleep(Duration::from_millis(10));
        }
    }
}
