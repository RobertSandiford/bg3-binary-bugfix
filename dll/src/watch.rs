//! Hardware read/write watches on up to four 8-byte values, recording who touched each.

use std::ffi::c_void;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering::SeqCst};

use crate::win::*;

pub const SLOT_COUNT: usize = 4;
const FRAMES: usize = 8;
const ENTRIES: usize = 1024;

/// One distinct call stack that touched one slot. Fixed size, so the handler never allocates.
struct Access {
    key: AtomicU64,
    slot: AtomicU32,
    count: AtomicU32,
    frames: [AtomicU64; FRAMES],
}

static ACCESSES: [Access; ENTRIES] = [const {
    Access {
        key: AtomicU64::new(0),
        slot: AtomicU32::new(0),
        count: AtomicU32::new(0),
        frames: [const { AtomicU64::new(0) }; FRAMES],
    }
}; ENTRIES];

pub fn install() -> *mut c_void {
    unsafe { AddVectoredExceptionHandler(1, on_exception) }
}

pub fn uninstall(handler: *mut c_void) {
    unsafe { RemoveVectoredExceptionHandler(handler) };
}

/// Sets the watched addresses on every other thread of this process. Zero leaves a slot off.
/// Threads created later are not covered until the next call.
pub fn arm(addresses: [usize; SLOT_COUNT]) {
    let mut control: u64 = 0;
    for (slot, &address) in addresses.iter().enumerate() {
        if address != 0 {
            control |= 1 << (2 * slot); // enable
            control |= 0b1011 << (16 + 4 * slot); // read or write, 8 bytes
        }
    }
    unsafe {
        let snapshot = CreateToolhelp32Snapshot(SNAP_THREADS, 0);
        if snapshot as isize == -1 {
            return;
        }
        let mut entry: ThreadEntry = std::mem::zeroed();
        entry.size = std::mem::size_of::<ThreadEntry>() as u32;
        let mut more = Thread32First(snapshot, &mut entry);
        while more != 0 {
            if entry.process_id == GetCurrentProcessId() && entry.thread_id != GetCurrentThreadId() {
                set_debug_registers(entry.thread_id, addresses, control);
            }
            more = Thread32Next(snapshot, &mut entry);
        }
        CloseHandle(snapshot);
    }
}

unsafe fn set_debug_registers(thread_id: u32, addresses: [usize; SLOT_COUNT], control: u64) {
    let thread = OpenThread(THREAD_ACCESS, 0, thread_id);
    if thread.is_null() {
        return;
    }
    // Nothing between suspend and resume may allocate: the thread may hold the heap lock.
    if SuspendThread(thread) != u32::MAX {
        let mut context = Context([0; 1232]);
        context.set_flags(Context::DEBUG_REGISTERS);
        for (slot, &address) in addresses.iter().enumerate() {
            context.set(Context::DR0 + 8 * slot, address as u64);
        }
        context.set(Context::DR7, control);
        SetThreadContext(thread, &context);
        ResumeThread(thread);
    }
    CloseHandle(thread);
}

unsafe extern "system" fn on_exception(pointers: *mut ExceptionPointers) -> i32 {
    let pointers = &*pointers;
    if *pointers.record != EXCEPTION_SINGLE_STEP {
        return CONTINUE_SEARCH;
    }
    let context = &mut *pointers.context;
    let hit = context.get(Context::DR6) & 0xF;
    if hit == 0 {
        return CONTINUE_SEARCH;
    }
    let frames = call_stack(*context);
    for slot in 0..SLOT_COUNT {
        if hit & (1 << slot) != 0 {
            record(slot as u32, &frames);
        }
    }
    context.set(Context::DR6, 0);
    CONTINUE_EXECUTION
}

unsafe fn call_stack(mut context: Context) -> [u64; FRAMES] {
    let mut frames = [0; FRAMES];
    for frame in &mut frames {
        let pc = context.get(Context::RIP);
        if pc == 0 {
            break;
        }
        *frame = pc;
        let mut image_base = 0;
        let function = RtlLookupFunctionEntry(pc, &mut image_base, std::ptr::null_mut());
        if function.is_null() {
            let stack = context.get(Context::RSP);
            let Some(return_address) = read::<u64>(stack as usize) else { break };
            context.set(Context::RIP, return_address);
            context.set(Context::RSP, stack + 8);
        } else {
            let mut handler_data = std::ptr::null_mut();
            let mut establisher = 0;
            RtlVirtualUnwind(0, image_base, pc, function, &mut context, &mut handler_data, &mut establisher, std::ptr::null_mut());
        }
    }
    frames
}

fn record(slot: u32, frames: &[u64; FRAMES]) {
    let key = frames.iter().fold(u64::from(slot) + 1, |key, &frame| {
        (key ^ frame).wrapping_mul(0x100_0000_01b3)
    }) | 1;
    let start = (key >> 32) as usize % ENTRIES;
    for probe in 0..ENTRIES {
        let access = &ACCESSES[(start + probe) % ENTRIES];
        match access.key.compare_exchange(0, key, SeqCst, SeqCst) {
            Ok(_) => {
                access.slot.store(slot, SeqCst);
                for (stored, &frame) in access.frames.iter().zip(frames) {
                    stored.store(frame, SeqCst);
                }
            }
            Err(existing) if existing != key => continue,
            Err(_) => {}
        }
        access.count.fetch_add(1, SeqCst);
        return;
    }
}

/// Returns and clears everything recorded. Frames inside the image are written as `+rva`.
pub fn take_report(image_base: u64, image_size: u64) -> Vec<String> {
    let mut lines = Vec::new();
    for access in &ACCESSES {
        if access.key.load(SeqCst) == 0 {
            continue;
        }
        let frames: Vec<String> = access
            .frames
            .iter()
            .map(|frame| frame.swap(0, SeqCst))
            .take_while(|&frame| frame != 0)
            .map(|frame| match frame.checked_sub(image_base) {
                Some(rva) if rva < image_size => format!("+{rva:x}"),
                _ => format!("0x{frame:x}"),
            })
            .collect();
        let slot = access.slot.load(SeqCst);
        let count = access.count.swap(0, SeqCst);
        lines.push(format!("slot {slot} x{count} {}", frames.join(" ")));
        access.key.store(0, SeqCst);
    }
    lines.sort();
    lines
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn records_a_read_of_a_watched_value() {
        static WATCHED: AtomicU64 = AtomicU64::new(7);
        let handler = install();
        let (go, wait) = std::sync::mpsc::channel();
        let reader = std::thread::spawn(move || {
            wait.recv().unwrap();
            std::hint::black_box(WATCHED.load(SeqCst))
        });

        arm([WATCHED.as_ptr() as usize, 0, 0, 0]);
        go.send(()).unwrap();
        assert_eq!(reader.join().unwrap(), 7);
        arm([0; SLOT_COUNT]);
        uninstall(handler);

        let report = take_report(0, 0);
        assert!(report.iter().any(|line| line.starts_with("slot 0 x1 0x")), "{report:?}");
    }
}
