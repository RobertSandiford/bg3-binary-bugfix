//! Undiscovered objects stay hidden while the game unloads.
//!
//! The client shows an entity that loses its invisibility component. That is how a discovered object
//! appears, but an unload also removes the component, before the screen is black.

use crate::detour::{only_match, Detour};
use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering};

/// `ecl::invisibility::EffectSystem`: adds an entity to those that lost their invisibility component.
const COMPONENT_REMOVED_SITE: &str = "48 83 EC 28 48 8B 02 4C 8D 44 24 30 48 8B 49 18 48 8D 54 24 38 \
    48 81 C1 10 01 00 00 48 89 44 24 30 E8";
const COMPONENT_REMOVED_STOLEN: usize = 16;

/// `mov rax,[client]`, in code that reads two more globals.
const CLIENT_SITE: &str = "48 8B 05 ?? ?? ?? ?? 4C 8B B0 98 00 00 00 48 8B 05 ?? ?? ?? ?? 44 38 B8 11 01 00 00";
const CLIENT_DISTANCE: usize = 3;
const CLIENT_GAME_STATE_MACHINE: usize = 0x90;

/// `ecl::GameState`: Exit, UnloadLevel, UnloadModule, UnloadSession, Disconnect, StartLoading.
const UNLOADING_STATES: [u32; 6] = [8, 13, 14, 15, 19, 22];

/// For the log: how many entities were kept hidden, and a bit for each game state others were shown in.
pub static KEPT_HIDDEN: AtomicUsize = AtomicUsize::new(0);
pub static SHOWN_IN_STATES: AtomicU32 = AtomicU32::new(0);

type ComponentRemoved = unsafe extern "system" fn(callback: usize, entity: *const u64, component: usize);
static ORIGINAL_COMPONENT_REMOVED: AtomicUsize = AtomicUsize::new(0);
/// The address of the game's pointer to its client.
static CLIENT: AtomicUsize = AtomicUsize::new(0);

unsafe extern "system" fn component_removed(callback: usize, entity: *const u64, component: usize) {
    if let Some(machine) = game_state_machine() {
        if machine.is_unloading() {
            KEPT_HIDDEN.fetch_add(1, Ordering::Relaxed);
            return;
        }
        SHOWN_IN_STATES.fetch_or(1u32.checked_shl(machine.state).unwrap_or(0), Ordering::Relaxed);
    }
    let original: ComponentRemoved = std::mem::transmute(ORIGINAL_COMPONENT_REMOVED.load(Ordering::Acquire));
    original(callback, entity, component);
}

/// `ecl::GameStateMachine`. Its queue is a ring that starts at `first`.
#[repr(C)]
struct GameStateMachine {
    current: *const GameState,
    state: u32,
    queue: *const QueuedState,
    capacity: u32,
    count: u32,
    first: u32,
}

#[repr(C)]
struct QueuedState {
    unknown: usize,
    state: *const GameState,
}

#[repr(C)]
struct GameState {
    unknown: [usize; 2],
    id: u32,
}

impl GameStateMachine {
    /// Whether it unloads now or next. A load is queued while the screen fades, and objects lose their
    /// components before the fade ends and the state changes.
    unsafe fn is_unloading(&self) -> bool {
        UNLOADING_STATES.contains(&self.state)
            || (0..self.count.min(self.capacity)).any(|index| {
                let slot = self.first.wrapping_add(index) % self.capacity;
                let queued = &*self.queue.add(slot as usize);
                queued.state.as_ref().is_some_and(|state| UNLOADING_STATES.contains(&state.id))
            })
    }
}

unsafe fn game_state_machine() -> Option<&'static GameStateMachine> {
    let client = (CLIENT.load(Ordering::Acquire) as *const usize).read_volatile();
    if client == 0 {
        return None;
    }
    ((client + CLIENT_GAME_STATE_MACHINE) as *const *const GameStateMachine).read_volatile().as_ref()
}

pub struct Hook {
    detour: Detour,
}

impl Hook {
    /// None, with nothing patched, unless the function and the client pointer are found.
    ///
    /// # Safety
    /// As for `Detour::install`.
    pub unsafe fn install(image: *mut u8, length: usize) -> Option<Self> {
        let client = client_pointer(std::slice::from_raw_parts(image, length))?;
        CLIENT.store(image as usize + client, Ordering::Release);
        let replacement = component_removed as ComponentRemoved as usize;
        Detour::install(
            image,
            length,
            COMPONENT_REMOVED_SITE,
            COMPONENT_REMOVED_STOLEN,
            replacement,
            &ORIGINAL_COMPONENT_REMOVED,
        )
        .map(|detour| Self { detour })
    }

    pub fn address(&self) -> usize {
        self.detour.address()
    }

    pub fn remove(&self) {
        self.detour.remove();
    }
}

/// The rva of the game's pointer to its client, from the code of a loaded image.
fn client_pointer(code: &[u8]) -> Option<usize> {
    let distance = only_match(code, CLIENT_SITE)? + CLIENT_DISTANCE;
    let bytes = code.get(distance..distance + 4)?.try_into().ok()?;
    (distance + 4).checked_add_signed(i32::from_le_bytes(bytes) as isize)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::detour::absolute_jump;
    use crate::game_exe::{GameExe, Rva};
    use crate::win;

    const RUNNING: u32 = 18;
    const PAUSED: u32 = 16;
    const SAVE: u32 = 21;
    const UNLOAD_LEVEL: u32 = 13;
    const UNLOAD_SESSION: u32 = 15;
    const START_LOADING: u32 = 22;
    const IDLE: u32 = 5;
    const MOUND: u64 = 0x0200_0001_0000_1234;

    static LISTED: AtomicUsize = AtomicUsize::new(0);

    /// What the game's function calls to add the entity to its list.
    unsafe extern "system" fn add_to_list(_list: usize, _result: usize, entity: *const u64) {
        assert_eq!(*entity, MOUND);
        LISTED.fetch_add(1, Ordering::Relaxed);
    }

    fn bytes(text: &str) -> Vec<u8> {
        text.split_whitespace().map(|byte| u8::from_str_radix(byte, 16).unwrap_or(0)).collect()
    }

    struct StandIn {
        code: Vec<u8>,
        client_pointer: usize,
    }

    /// The game's function, the code that reads the client pointer, and the pointer itself.
    fn stand_in() -> StandIn {
        let mut code = bytes(COMPONENT_REMOVED_SITE);
        let call_end = code.len() + 4;
        let end_of_function = bytes("48 83 C4 28 C3");
        code.extend((end_of_function.len() as u32).to_le_bytes());
        code.extend(end_of_function);
        assert_eq!(code.len(), call_end + 5);
        code.extend(absolute_jump(add_to_list as *const () as usize));

        let site = code.len();
        code.extend(bytes(CLIENT_SITE));
        code.resize(code.len().next_multiple_of(8), 0xCC);
        let client_pointer = code.len();
        let distance = (client_pointer - (site + CLIENT_DISTANCE + 4)) as u32;
        code[site + CLIENT_DISTANCE..][..4].copy_from_slice(&distance.to_le_bytes());
        code.extend([0; 8]);
        StandIn { code, client_pointer }
    }

    const QUEUE_CAPACITY: usize = 8;

    /// The game's state machine, with room for its queue.
    struct FakeStateMachine {
        fields: [u64; 6],
        queue: [[usize; 2]; QUEUE_CAPACITY],
        states: [[u32; 6]; QUEUE_CAPACITY],
    }

    impl FakeStateMachine {
        /// Queued states start at `first` and go round to the start of the queue, as in the game.
        fn set(&mut self, state: u32, queued: &[u32], first: usize) {
            self.queue = [[0; 2]; QUEUE_CAPACITY];
            for (index, &queued_state) in queued.iter().enumerate() {
                let slot = (first + index) % QUEUE_CAPACITY;
                self.states[slot][4] = queued_state;
                self.queue[slot][1] = self.states[slot].as_ptr() as usize;
            }
            let read = if queued.is_empty() { u32::MAX } else { first as u32 };
            let write = (first + queued.len()) % QUEUE_CAPACITY;
            self.fields = [
                0,
                u64::from(state),
                self.queue.as_ptr() as u64,
                QUEUE_CAPACITY as u64 | (queued.len() as u64) << 32,
                u64::from(read) | (write as u64) << 32,
                0,
            ];
        }
    }

    // One test, because the hook is process wide.
    #[test]
    fn an_entity_is_not_shown_while_the_game_unloads() {
        let machine = Box::leak(Box::new(FakeStateMachine {
            fields: [0; 6],
            queue: [[0; 2]; QUEUE_CAPACITY],
            states: [[0; 6]; QUEUE_CAPACITY],
        }));
        let mut client = [0usize; 0x100 / 8];
        client[CLIENT_GAME_STATE_MACHINE / 8] = machine.fields.as_ptr() as usize;
        let mut stand_in = stand_in();
        let with_client = (client.as_ptr() as u64).to_le_bytes();
        stand_in.code[stand_in.client_pointer..][..8].copy_from_slice(&with_client);
        let image = win::executable_copy(&stand_in.code).unwrap();
        let hook = unsafe { Hook::install(image, stand_in.code.len()) }.expect("hook");
        assert_eq!(hook.address(), image as usize);
        let function: ComponentRemoved = unsafe { std::mem::transmute(image) };
        let callback = [0usize; 4];
        let mut is_shown_with_queue = |state: u32, queued: &[u32], first: usize| {
            machine.set(state, queued, first);
            let listed = LISTED.load(Ordering::Relaxed);
            unsafe { function(callback.as_ptr() as usize, &MOUND, 0) };
            LISTED.load(Ordering::Relaxed) == listed + 1
        };

        for state in [RUNNING, PAUSED, SAVE] {
            assert!(is_shown_with_queue(state, &[], 0), "a discovered object appears in state {state}");
        }
        assert!(is_shown_with_queue(RUNNING, &[SAVE, RUNNING], 0), "a queued save is not an unload");
        for state in [UNLOAD_LEVEL, UNLOAD_SESSION] {
            assert!(!is_shown_with_queue(state, &[], 0), "an unload does not show it in state {state}");
        }
        // A quickload: these wait for the screen to fade, while the game is still running.
        let quickload = [START_LOADING, IDLE, UNLOAD_LEVEL, UNLOAD_SESSION, IDLE];
        assert!(!is_shown_with_queue(RUNNING, &quickload, 0), "not shown while the screen fades");
        assert!(!is_shown_with_queue(RUNNING, &[IDLE, IDLE, UNLOAD_LEVEL], 6), "the queue goes round");
        assert_eq!(KEPT_HIDDEN.load(Ordering::Relaxed), 4);
        assert_eq!(SHOWN_IN_STATES.load(Ordering::Relaxed), 1 << RUNNING | 1 << PAUSED | 1 << SAVE);

        hook.remove();
        assert!(is_shown_with_queue(UNLOAD_LEVEL, &[], 0));
        assert_eq!(unsafe { std::slice::from_raw_parts(image, stand_in.code.len()) }, stand_in.code);
    }

    #[test]
    #[ignore = "needs the installed game; run with BG3_EXE set"]
    fn the_callback_and_client_in_the_game_exe_are_the_ones_we_read() {
        let game = GameExe::open();
        let function = Rva { dx11: 0x1a4c2d0, vulkan: 0x1a4d6a0 };
        assert_eq!(game.only_match(COMPONENT_REMOVED_SITE), game.offset(function));

        let site = Rva { dx11: 0x5cd1b0, vulkan: 0x5ce120 };
        assert_eq!(game.only_match(CLIENT_SITE), game.offset(site));
        let field = game.offset(site) + CLIENT_DISTANCE;
        let distance = i32::from_le_bytes(game.file[field..field + 4].try_into().unwrap());
        let client = (game.rva(site) + CLIENT_DISTANCE as u32 + 4).wrapping_add_signed(distance);
        assert_eq!(client, game.rva(Rva { dx11: 0x5fdb270, vulkan: 0x6264c10 }));

        // `EoCClient::Update` passes the state machine at +90h to `GameStateMachine::Update`.
        let update = game.offset(Rva { dx11: 0x588a82, vulkan: 0x5899d2 });
        assert_eq!(game.file[update..update + 8], bytes("48 8B 8F 90 00 00 00 E8"));
    }
}
