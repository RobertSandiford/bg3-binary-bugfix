//! The Win32 declarations this DLL needs.

use std::ffi::{c_void, OsString};
use std::os::windows::ffi::OsStringExt;
use std::path::PathBuf;

pub type Module = *mut c_void;
pub type Handle = *mut c_void;

pub const DLL_PROCESS_ATTACH: u32 = 1;
pub const SNAP_THREADS: u32 = 0x4;
/// Suspend/resume, get/set context, query.
pub const THREAD_ACCESS: u32 = 0x2 | 0x8 | 0x10 | 0x40;
pub const EXCEPTION_SINGLE_STEP: u32 = 0x8000_0004;
pub const CONTINUE_EXECUTION: i32 = -1;
pub const CONTINUE_SEARCH: i32 = 0;
const PAGE_EXECUTE_READWRITE: u32 = 0x40;
const MEM_COMMIT_AND_RESERVE: u32 = 0x3000;
const MB_ICONERROR: u32 = 0x10;
const MB_SETFOREGROUND: u32 = 0x1_0000;
const MB_TOPMOST: u32 = 0x4_0000;

#[repr(C)]
pub struct ThreadEntry {
    pub size: u32,
    pub usage: u32,
    pub thread_id: u32,
    pub process_id: u32,
    pub base_priority: i32,
    pub delta_priority: i32,
    pub flags: u32,
}

/// The x64 CONTEXT record, accessed by field offset.
#[repr(C, align(16))]
#[derive(Clone, Copy)]
pub struct Context(pub [u8; 1232]);

impl Context {
    pub const FLAGS: usize = 0x30;
    pub const DR0: usize = 0x48;
    pub const DR6: usize = 0x68;
    pub const DR7: usize = 0x70;
    pub const RSP: usize = 0x98;
    pub const RIP: usize = 0xF8;
    pub const DEBUG_REGISTERS: u32 = 0x0010_0010;

    pub fn get(&self, offset: usize) -> u64 {
        u64::from_le_bytes(self.0[offset..offset + 8].try_into().unwrap())
    }

    pub fn set(&mut self, offset: usize, value: u64) {
        self.0[offset..offset + 8].copy_from_slice(&value.to_le_bytes());
    }

    pub fn set_flags(&mut self, flags: u32) {
        self.0[Self::FLAGS..Self::FLAGS + 4].copy_from_slice(&flags.to_le_bytes());
    }
}

#[repr(C)]
pub struct ExceptionPointers {
    pub record: *const u32, // the record starts with its exception code
    pub context: *mut Context,
}

pub type ExceptionHandler = unsafe extern "system" fn(*mut ExceptionPointers) -> i32;

#[link(name = "kernel32")]
extern "system" {
    fn GetModuleFileNameW(module: Module, filename: *mut u16, size: u32) -> u32;
    fn ReadProcessMemory(process: Handle, address: usize, out: *mut c_void, size: usize, read: *mut usize) -> i32;
    fn GetCurrentProcess() -> Handle;
    fn VirtualProtect(address: *mut c_void, size: usize, protect: u32, previous: *mut u32) -> i32;
    fn FlushInstructionCache(process: Handle, address: *const c_void, size: usize) -> i32;
    fn VirtualAlloc(address: *const c_void, size: usize, kind: u32, protect: u32) -> *mut c_void;
    pub fn GetModuleHandleW(name: *const u16) -> Module;
    pub fn GetCurrentProcessId() -> u32;
    pub fn GetCurrentThreadId() -> u32;
    pub fn CreateToolhelp32Snapshot(flags: u32, process_id: u32) -> Handle;
    pub fn Thread32First(snapshot: Handle, entry: *mut ThreadEntry) -> i32;
    pub fn Thread32Next(snapshot: Handle, entry: *mut ThreadEntry) -> i32;
    pub fn OpenThread(access: u32, inherit: i32, thread_id: u32) -> Handle;
    pub fn SuspendThread(thread: Handle) -> u32;
    pub fn ResumeThread(thread: Handle) -> u32;
    pub fn SetThreadContext(thread: Handle, context: *const Context) -> i32;
    pub fn CloseHandle(handle: Handle) -> i32;
    pub fn CreateEventW(security: *const c_void, manual_reset: i32, initial: i32, name: *const u16) -> Handle;
    pub fn WaitForSingleObject(handle: Handle, milliseconds: u32) -> u32;
    pub fn AddVectoredExceptionHandler(first: u32, handler: ExceptionHandler) -> *mut c_void;
    pub fn RemoveVectoredExceptionHandler(handle: *mut c_void) -> u32;
    pub fn RtlLookupFunctionEntry(pc: u64, image_base: *mut u64, history: *mut c_void) -> *const c_void;
    pub fn RtlVirtualUnwind(
        handler_type: u32,
        image_base: u64,
        pc: u64,
        function: *const c_void,
        context: *mut Context,
        handler_data: *mut *mut c_void,
        establisher_frame: *mut u64,
        context_pointers: *mut c_void,
    ) -> *mut c_void;
    pub fn TryAcquireSRWLockShared(lock: *mut usize) -> u8;
    pub fn ReleaseSRWLockShared(lock: *mut usize);
    pub fn FreeLibraryAndExitThread(module: Module, exit_code: u32) -> !;
}

#[link(name = "user32")]
extern "system" {
    pub fn GetAsyncKeyState(key: i32) -> i16;
    fn MessageBoxW(owner: Handle, text: *const u16, title: *const u16, kind: u32) -> i32;
}

/// Shows a message in front of the game, and waits until the player closes it.
pub fn show_error(title: &str, text: &str) {
    let wide = |text: &str| text.encode_utf16().chain([0]).collect::<Vec<u16>>();
    let kind = MB_ICONERROR | MB_SETFOREGROUND | MB_TOPMOST;
    unsafe { MessageBoxW(std::ptr::null_mut(), wide(text).as_ptr(), wide(title).as_ptr(), kind) };
}

pub fn module_path(module: Module) -> Option<PathBuf> {
    let mut buffer = [0u16; 1024];
    let length = unsafe { GetModuleFileNameW(module, buffer.as_mut_ptr(), buffer.len() as u32) };
    let length = length as usize;
    if length == 0 || length >= buffer.len() {
        return None;
    }
    Some(PathBuf::from(OsString::from_wide(&buffer[..length])))
}

/// Changes executable memory, keeping the page's protection.
///
/// # Safety
/// The code must be valid for any thread running it, before, during and after.
pub unsafe fn write_code(address: *mut u8, bytes: &[u8]) -> bool {
    let mut previous = 0;
    if VirtualProtect(address.cast(), bytes.len(), PAGE_EXECUTE_READWRITE, &mut previous) == 0 {
        return false;
    }
    for (offset, &byte) in bytes.iter().enumerate() {
        address.add(offset).write_volatile(byte);
    }
    VirtualProtect(address.cast(), bytes.len(), previous, &mut previous);
    FlushInstructionCache(GetCurrentProcess(), address.cast(), bytes.len());
    true
}

/// A new executable block holding `code`; it is never freed.
pub fn executable_copy(code: &[u8]) -> Option<*mut u8> {
    let block = unsafe { VirtualAlloc(std::ptr::null(), code.len(), MEM_COMMIT_AND_RESERVE, PAGE_EXECUTE_READWRITE) };
    let block = block.cast::<u8>();
    if block.is_null() {
        return None;
    }
    unsafe { block.copy_from_nonoverlapping(code.as_ptr(), code.len()) };
    Some(block)
}

/// Reads memory that may not be mapped, returning None instead of faulting.
pub fn read<T: Copy + Default>(address: usize) -> Option<T> {
    let mut value = T::default();
    let size = std::mem::size_of::<T>();
    let mut copied = 0;
    let ok = unsafe {
        ReadProcessMemory(GetCurrentProcess(), address, (&mut value as *mut T).cast(), size, &mut copied)
    };
    (ok != 0 && copied == size).then_some(value)
}
