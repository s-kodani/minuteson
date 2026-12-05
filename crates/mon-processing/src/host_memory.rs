//! Platform-specific available memory for local inference.

pub fn unavailable() -> String {
    "議事録生成に利用できるメモリ量を取得できません。生成前に停止しました。（minutes_memory_unavailable）".into()
}

#[cfg(windows)]
pub fn available() -> Result<u64, String> {
    use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
    let mut status: MEMORYSTATUSEX = unsafe { std::mem::zeroed() };
    status.dwLength = std::mem::size_of::<MEMORYSTATUSEX>() as u32;
    if unsafe { GlobalMemoryStatusEx(&mut status) } == 0 {
        return Err(unavailable());
    }
    let bytes = status.ullAvailPhys.min(status.ullAvailPageFile);
    if bytes == 0
        || status.ullAvailPhys > status.ullTotalPhys
        || status.ullAvailPageFile > status.ullTotalPageFile
    {
        return Err(unavailable());
    }
    Ok(bytes)
}

#[cfg(any(target_os = "macos", any(test, feature = "test-support")))]
fn available_from_pages(free: u64, inactive: u64, page: u64, total: u64) -> Result<u64, String> {
    if page == 0 || total == 0 {
        return Err(unavailable());
    }
    free.checked_add(inactive)
        .and_then(|n| n.checked_mul(page))
        .map(|n| n.min(total))
        .filter(|n| *n > 0)
        .ok_or_else(unavailable)
}

#[cfg(target_os = "macos")]
pub fn available() -> Result<u64, String> {
    // Speculative pages are already part of free_count. Purgeable/compressed
    // pages must not be added separately to these reclaimable page counts.
    unsafe extern "C" {
        fn mach_port_deallocate(
            task: libc::mach_port_t,
            name: libc::mach_port_t,
        ) -> libc::kern_return_t;
    }
    struct Host(libc::mach_port_t);
    impl Drop for Host {
        fn drop(&mut self) {
            unsafe {
                mach_port_deallocate(libc::mach_task_self(), self.0);
            }
        }
    }
    let host = Host(unsafe { libc::mach_host_self() });
    if host.0 == 0 {
        return Err(unavailable());
    }
    let mut stats: libc::vm_statistics64 = unsafe { std::mem::zeroed() };
    let mut count = libc::HOST_VM_INFO64_COUNT;
    if unsafe {
        libc::host_statistics64(
            host.0,
            libc::HOST_VM_INFO64,
            (&mut stats as *mut libc::vm_statistics64).cast(),
            &mut count,
        )
    } != 0
        || count < 4
    {
        return Err(unavailable());
    }
    let page = unsafe { libc::sysconf(libc::_SC_PAGESIZE) };
    let mut total = 0_u64;
    let mut size = std::mem::size_of_val(&total);
    if page <= 0
        || unsafe {
            libc::sysctlbyname(
                c"hw.memsize".as_ptr(),
                (&mut total as *mut u64).cast(),
                &mut size,
                std::ptr::null_mut(),
                0,
            )
        } != 0
        || size != 8
    {
        return Err(unavailable());
    }
    available_from_pages(
        stats.free_count.into(),
        stats.inactive_count.into(),
        page as u64,
        total,
    )
}
#[cfg(not(any(windows, target_os = "macos")))]
pub fn available() -> Result<u64, String> {
    Err(unavailable())
}

#[cfg(any(test, feature = "test-support"))]
pub fn page_availability(free: u64, inactive: u64, page: u64, total: u64) -> Result<u64, String> {
    available_from_pages(free, inactive, page, total)
}
