//! Which `.pak` file the game reads a file from.

use crate::detour::{call_target, loaded_address, only_match};
use crate::game_string::GameString;
use crate::win;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};

/// Where `ls::FileManager` starts to go through the packages of `ls::PackedFileManager`, in order.
const FIND_PACKAGE_SITE: &str = "48 8B 35 ?? ?? ?? ?? 49 8B CF 41 83 7F 14 10 72 03 49 8B 0F 41 8B 47 10 \
    48 89 4D A7 89 45 AF 48 8D BE 90 00 00 00 48 89 7D BF 48 8B CF E8 ?? ?? ?? ?? 90 \
    48 8B 5E 10 8B 46 1C 48 8D 34 C3";

/// Where `ls::PackedFile::OpenFile` looks up the file's entry in the package's table of contents.
const FIND_ENTRY_SITE: &str = "48 8B 49 40 48 85 C9 0F 84 ?? ?? ?? ?? 45 33 C9 41 B0 01 48 8B D7 E8";
const FIND_ENTRY_CALL: usize = 22;

/// The offset of an entry that says that the file is deleted.
const DELETED: u64 = 0xBEEF_DEAD_BEEF;
const OFFSET_BITS: u64 = 0xFFFF_FFFF_FFFF;

/// `ls::PackedFileManager`
#[repr(C)]
struct PackageManager {
    unknown_1: [usize; 2],
    packages: *const *const Package,
    capacity: u32,
    package_count: u32,
    unknown_2: [usize; 14],
    lock: usize,
}

/// `ls::PackedFile`
#[repr(C)]
struct Package {
    path: GameString,
    unknown: [usize; 5],
    contents: *const Contents,
}

/// `ls::PackedFileTOC`
#[repr(C)]
struct Contents([u8; 0]);

#[repr(C)]
struct StringView {
    start: *const u8,
    length: u32,
}

type FindEntry = unsafe extern "system" fn(*const Contents, *const StringView, bool, bool) -> *const u64;

/// The address of the game's pointer to its package manager.
static MANAGER: AtomicUsize = AtomicUsize::new(0);
static FIND_ENTRY: AtomicUsize = AtomicUsize::new(0);

/// Finds the game's package manager. Nothing is patched.
///
/// # Safety
/// `image..image+length` must be readable.
pub unsafe fn find_manager(image: *const u8, length: usize) -> Option<usize> {
    let code = std::slice::from_raw_parts(image, length);
    let find_package = image.add(only_match(code, FIND_PACKAGE_SITE)?);
    let find_entry = image.add(only_match(code, FIND_ENTRY_SITE)?);
    let manager = loaded_address(find_package);
    FIND_ENTRY.store(call_target(find_entry.add(FIND_ENTRY_CALL))?, Ordering::Relaxed);
    MANAGER.store(manager, Ordering::Release);
    Some(manager)
}

/// The popup's line for the package that holds the file, or nothing if it is a loose file.
pub fn package_line(path: &str) -> String {
    let package = if Path::new(path).exists() { None } else { unsafe { package_of(path) } };
    let name = package.as_deref().and_then(|package| package.rsplit(['/', '\\']).next());
    name.map(|name| format!("Package: {name}\n")).unwrap_or_default()
}

/// The path of the first package that holds the file, which is the one the game uses.
unsafe fn package_of(path: &str) -> Option<String> {
    let pointer = MANAGER.load(Ordering::Acquire) as *const *const PackageManager;
    let manager = pointer.as_ref()?.as_ref()?;
    let lock = std::ptr::addr_of!(manager.lock).cast_mut();
    // Never waits, because the game may already hold the lock where it crashes.
    if win::TryAcquireSRWLockShared(lock) == 0 {
        return None;
    }
    let package = first_package_with(manager, path);
    win::ReleaseSRWLockShared(lock);
    package
}

unsafe fn first_package_with(manager: &PackageManager, path: &str) -> Option<String> {
    if manager.package_count == 0 {
        return None;
    }
    let find_entry: FindEntry = std::mem::transmute(FIND_ENTRY.load(Ordering::Relaxed));
    let path = StringView { start: path.as_ptr(), length: path.len() as u32 };
    let packages = std::slice::from_raw_parts(manager.packages, manager.package_count as usize);
    let (package, entry) = packages.iter().find_map(|&package| {
        let contents = (*package).contents;
        let entry = if contents.is_null() { None } else { find_entry(contents, &path, true, false).as_ref() };
        entry.map(|entry| (package, *entry))
    })?;
    if entry & OFFSET_BITS == DELETED {
        return None;
    }
    (*package).path.as_str().map(str::to_owned)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::game_exe::{GameExe, Rva};

    const PACKED: &str = "Data/Mods/Some Mod/Scripts/thoth/helpers/Packed.khn";
    const PACKED_TWICE: &str = "Data/Scripts/thoth/helpers/Twice.khn";
    const REMOVED: &str = "Data/Scripts/thoth/helpers/Removed.khn";

    /// Stands in for a package's table of contents.
    struct Files(Vec<(&'static str, u64)>);

    unsafe extern "system" fn find_entry(
        contents: *const Contents,
        path: *const StringView,
        _is_full_path: bool,
        _uses_tree: bool,
    ) -> *const u64 {
        let files = &*contents.cast::<Files>();
        let path = std::slice::from_raw_parts((*path).start, (*path).length as usize);
        let file = files.0.iter().find(|(name, _)| name.as_bytes() == path);
        file.map_or(std::ptr::null(), |(_, offset)| offset)
    }

    fn package(path: &str, files: Vec<(&'static str, u64)>) -> *const Package {
        let contents = Box::leak(Box::new(Files(files))) as *const Files;
        Box::leak(Box::new(Package { path: GameString::new(path), unknown: [0; 5], contents: contents.cast() }))
    }

    fn use_packages(packages: Vec<*const Package>) {
        let manager = Box::leak(Box::new(PackageManager {
            unknown_1: [0; 2],
            package_count: packages.len() as u32,
            capacity: packages.len() as u32,
            packages: packages.leak().as_ptr(),
            unknown_2: [0; 14],
            lock: 0,
        }));
        let pointer = Box::leak(Box::new(manager as *const PackageManager)) as *const _;
        FIND_ENTRY.store(find_entry as FindEntry as usize, Ordering::Relaxed);
        MANAGER.store(pointer as usize, Ordering::Release);
    }

    // One test, because the package manager is process wide.
    #[test]
    fn a_packed_file_is_in_the_first_package_that_holds_it() {
        assert_eq!(package_line(PACKED), "", "before the package manager is found");
        use_packages(vec![
            package("C:/Mods/First.pak", vec![(PACKED_TWICE, 64), (REMOVED, DELETED | 0x01 << 48)]),
            package("C:/Mods/Second Mod.pak", vec![(PACKED, 64), (PACKED_TWICE, 64), (REMOVED, 64)]),
        ]);
        assert_eq!(package_line(PACKED), "Package: Second Mod.pak\n");
        assert_eq!(package_line(PACKED_TWICE), "Package: First.pak\n");
        assert_eq!(package_line(REMOVED), "", "the first package deletes it");
        assert_eq!(package_line("Data/Scripts/Other.khn"), "");

        let loose_file: &'static str = std::env::current_exe().unwrap().to_str().unwrap().to_owned().leak();
        use_packages(vec![package("C:/Mods/First.pak", vec![(loose_file, 64)])]);
        assert_eq!(package_line(loose_file), "", "a loose file is used instead of a packed one");
        MANAGER.store(0, Ordering::Release);
    }

    #[test]
    #[ignore = "needs the installed game; run with BG3_EXE set"]
    fn the_functions_in_the_game_exe_are_the_ones_we_read() {
        let game = GameExe::open();
        let image = game.image();
        let find_package = only_match(&image, FIND_PACKAGE_SITE).unwrap();
        assert_eq!(find_package, game.rva(Rva { dx11: 0x415b62c, vulkan: 0x4191b4c }) as usize);
        let find_entry = unsafe { image.as_ptr().add(only_match(&image, FIND_ENTRY_SITE).unwrap() + FIND_ENTRY_CALL) };
        let find_entry = unsafe { call_target(find_entry) }.unwrap() - image.as_ptr() as usize;
        assert_eq!(find_entry, game.rva(Rva { dx11: 0x41801b0, vulkan: 0x41b66d0 }) as usize);

        // The offsets that the game's code uses.
        assert_eq!(std::mem::offset_of!(PackageManager, packages), 0x10);
        assert_eq!(std::mem::offset_of!(PackageManager, package_count), 0x1C);
        assert_eq!(std::mem::offset_of!(PackageManager, lock), 0x90);
        assert_eq!(std::mem::offset_of!(Package, contents), 0x40);
    }
}
