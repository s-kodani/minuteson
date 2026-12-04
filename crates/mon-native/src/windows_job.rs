//! Every child starts suspended, joins its owned job, then becomes runnable.
//! The process-wide parent job also covers a crash between spawn and assignment.
use std::io;
use std::mem::{size_of, zeroed};
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::process::Child;
use std::sync::{Mutex, OnceLock};
use windows_sys::Win32::Foundation::{HANDLE, INVALID_HANDLE_VALUE};
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Thread32First, Thread32Next, TH32CS_SNAPTHREAD, THREADENTRY32,
};
use windows_sys::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation,
    SetInformationJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
    JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
};
use windows_sys::Win32::System::Threading::{
    GetCurrentProcess, GetProcessIdOfThread, OpenThread, ResumeThread,
    THREAD_QUERY_LIMITED_INFORMATION, THREAD_SUSPEND_RESUME,
};

pub struct Job(OwnedHandle);
static APPLICATION_JOB: OnceLock<Job> = OnceLock::new();
static INITIALIZATION: Mutex<()> = Mutex::new(());

fn owned(handle: HANDLE) -> io::Result<OwnedHandle> {
    if handle.is_null() || handle == INVALID_HANDLE_VALUE {
        Err(io::Error::last_os_error())
    } else {
        // Each successful Win32 constructor transfers one exclusively owned handle.
        Ok(unsafe { OwnedHandle::from_raw_handle(handle) })
    }
}

impl Job {
    pub fn new() -> io::Result<Self> {
        let handle = owned(unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) })?;
        let mut limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = unsafe { zeroed() };
        limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        if unsafe {
            SetInformationJobObject(
                handle.as_raw_handle(),
                JobObjectExtendedLimitInformation,
                &limits as *const _ as *const _,
                size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            )
        } == 0
        {
            return Err(io::Error::last_os_error());
        }
        Ok(Self(handle))
    }

    pub fn assign_and_resume(&self, child: &Child) -> io::Result<()> {
        if unsafe { AssignProcessToJobObject(self.0.as_raw_handle(), child.as_raw_handle()) } == 0 {
            return Err(io::Error::last_os_error());
        }
        let snapshot = owned(unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0) })?;
        let mut entry: THREADENTRY32 = unsafe { zeroed() };
        entry.dwSize = size_of::<THREADENTRY32>() as u32;
        let mut present = unsafe { Thread32First(snapshot.as_raw_handle(), &mut entry) } != 0;
        let mut thread = None;
        while present {
            if entry.th32OwnerProcessID == child.id() {
                if thread.is_some() {
                    return Err(io::Error::other("suspended worker has multiple threads"));
                }
                let handle = owned(unsafe {
                    OpenThread(
                        THREAD_SUSPEND_RESUME | THREAD_QUERY_LIMITED_INFORMATION,
                        0,
                        entry.th32ThreadID,
                    )
                })?;
                if unsafe { GetProcessIdOfThread(handle.as_raw_handle()) } != child.id() {
                    return Err(io::Error::other("worker thread ownership changed"));
                }
                thread = Some(handle);
            }
            present = unsafe { Thread32Next(snapshot.as_raw_handle(), &mut entry) } != 0;
        }
        let thread = thread.ok_or_else(|| io::Error::other("suspended worker has no thread"))?;
        if unsafe { ResumeThread(thread.as_raw_handle()) } != 1 {
            return Err(io::Error::other(
                "worker thread did not resume from its initial suspension",
            ));
        }
        Ok(())
    }
}

pub fn initialize() -> io::Result<()> {
    let _guard = INITIALIZATION
        .lock()
        .map_err(|_| io::Error::other("application job initialization poisoned"))?;
    if APPLICATION_JOB.get().is_some() {
        return Ok(());
    }
    let job = Job::new()?;
    // Static ownership deliberately lasts until OS process teardown. Dropping
    // this handle while MON is alive would terminate MON as well as its children.
    if unsafe { AssignProcessToJobObject(job.0.as_raw_handle(), GetCurrentProcess()) } == 0 {
        return Err(io::Error::last_os_error());
    }
    // Only the startup thread initializes this before any worker is spawned.
    APPLICATION_JOB
        .set(job)
        .map_err(|_| io::Error::other("application job already initialized"))
}
