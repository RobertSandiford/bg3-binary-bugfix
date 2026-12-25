//! IgnoreSurfaceCover(X) only lets a character see through cloud X.
//!
//! A ray test goes through everything it hits and works out what blocks it. It also takes a rule that
//! skips a hit, meant for projectiles: skip what can be shot through, or has a gap of the right size.
//! The game's other ray tests leave the rule out when they only ask about sight. `Check3DLineAny`
//! does not, and it comes here for sight when the character ignores a cloud. Fog can be shot through,
//! so it was skipped for a character who ignores any cloud at all.

use crate::detour::Detour;
use std::sync::atomic::{AtomicUsize, Ordering};

/// `CoverManager::HandlePhysicsHit`
const HANDLE_HITS_SITE: &str = "48 89 5C 24 08 55 56 57 41 54 41 55 41 56 41 57 48 83 EC 50 \
    48 8B 05 ?? ?? ?? ?? 48 33 C4 48 89 44 24 48 49 8B E8 48 8B DA 48 89 54 24 28 48 89 4C 24 30 \
    4C 8B B4 24 C0 00 00 00";
const HANDLE_HITS_STOLEN: usize = 12;

/// What can block a projectile, among the things that a ray test asks about.
const PROJECTILE_BLOCKERS: u16 = 0x9aa;

/// The game's function object. The function it is passed to destroys it.
#[repr(C)]
struct SkipRule {
    operations: *const RuleOperations,
    captured: [usize; 7],
}

#[repr(C)]
struct RuleOperations {
    call: usize,
    copy: usize,
    destroy: unsafe extern "system" fn(*const RuleOperations, *mut usize, usize),
}

impl SkipRule {
    /// Leaves it empty, which the game takes as no rule.
    unsafe fn discard(&mut self) {
        if let Some(operations) = self.operations.as_ref() {
            (operations.destroy)(operations, self.captured.as_mut_ptr(), 0);
            self.operations = std::ptr::null();
        }
    }
}

type HandleHits = unsafe extern "system" fn(
    usize, *mut u16, usize, usize, usize, u16, usize, usize, *mut SkipRule,
) -> *mut u16;
static ORIGINAL_HANDLE_HITS: AtomicUsize = AtomicUsize::new(0);

#[allow(clippy::too_many_arguments)]
unsafe extern "system" fn handle_hits(
    cover: usize,
    result: *mut u16,
    hits: usize,
    from: usize,
    to: usize,
    blockers: u16,
    cover_hit: usize,
    entity_rule: usize,
    skip_rule: *mut SkipRule,
) -> *mut u16 {
    let original: HandleHits = std::mem::transmute(ORIGINAL_HANDLE_HITS.load(Ordering::Acquire));
    if blockers & PROJECTILE_BLOCKERS == 0 {
        (*skip_rule).discard();
    }
    original(cover, result, hits, from, to, blockers, cover_hit, entity_rule, skip_rule)
}

pub struct Hook {
    detour: Detour,
}

impl Hook {
    /// None, with nothing patched, unless the function is found and patched.
    ///
    /// # Safety
    /// As for `Detour::install`.
    pub unsafe fn install(image: *mut u8, length: usize) -> Option<Self> {
        let replacement = handle_hits as HandleHits as usize;
        Detour::install(image, length, HANDLE_HITS_SITE, HANDLE_HITS_STOLEN, replacement, &ORIGINAL_HANDLE_HITS)
            .map(|detour| Self { detour })
    }

    pub fn address(&self) -> usize {
        self.detour.address()
    }

    pub fn remove(&self) {
        self.detour.remove();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::game_exe::{GameExe, Rva};
    use crate::win;

    const SIGHT: u16 = 0x1055;
    const PROJECTILE: u16 = 0x9aa;

    /// Something a ray hits: what it blocks, and whether the projectile rule skips it.
    struct Hit {
        blocks: u16,
        is_skipped_for_projectiles: bool,
    }
    const FOG: Hit = Hit { blocks: 0x40, is_skipped_for_projectiles: true };
    const DARKNESS: Hit = Hit { blocks: 0x40 | 0x80, is_skipped_for_projectiles: false };
    const FENCE: Hit = Hit { blocks: 0x4 | 0x8, is_skipped_for_projectiles: true };

    static DESTROYED: AtomicUsize = AtomicUsize::new(0);

    unsafe extern "system" fn is_skipped(captured: *const usize) -> bool {
        (*(captured.read() as *const Hit)).is_skipped_for_projectiles
    }
    unsafe extern "system" fn destroy(_: *const RuleOperations, _: *mut usize, _: usize) {
        DESTROYED.fetch_add(1, Ordering::Relaxed);
    }

    /// What the game's function does with one hit, called by the stand-in for it.
    unsafe extern "system" fn handle_one_hit(
        hit: *const Hit,
        blockers: u64,
        skip_rule: *mut SkipRule,
        result: *mut u16,
    ) -> *mut u16 {
        let blocked = (*hit).blocks & blockers as u16;
        let rule = &mut *skip_rule;
        let mut skipped = false;
        if let Some(operations) = rule.operations.as_ref() {
            let call: unsafe extern "system" fn(*const usize) -> bool = std::mem::transmute(operations.call);
            skipped = call(rule.captured.as_ptr());
            (operations.destroy)(operations, rule.captured.as_mut_ptr(), 0);
            rule.operations = std::ptr::null();
        }
        result.write(if skipped { 0 } else { blocked });
        result
    }

    fn bytes(text: &str) -> Vec<u8> {
        text.split_whitespace().map(|byte| u8::from_str_radix(byte, 16).unwrap_or(0)).collect()
    }

    /// The start of the game's function, then a call of `handle_one_hit` with its arguments.
    fn stand_in() -> Vec<u8> {
        [
            bytes(HANDLE_HITS_SITE),
            bytes("48 8B CD"),                // mov rcx, rbp (hits)
            bytes("0F B7 94 24 B8 00 00 00"), // movzx edx, word [rsp+0xb8] (blockers)
            bytes("4C 8B 84 24 D0 00 00 00"), // mov r8, [rsp+0xd0] (skip rule)
            bytes("4C 8B CB"),                // mov r9, rbx (result)
            bytes("48 B8"),
            (handle_one_hit as *const () as u64).to_le_bytes().to_vec(),
            bytes("FF D0"),
            bytes("48 8B 9C 24 90 00 00 00 48 83 C4 50 41 5F 41 5E 41 5D 41 5C 5F 5E 5D C3"),
        ]
        .concat()
    }

    /// What blocks a ray that hits this.
    fn blocked_by(function: *const u8, hit: &Hit, blockers: u16) -> u16 {
        let function: HandleHits = unsafe { std::mem::transmute(function) };
        let operations = RuleOperations { call: is_skipped as *const () as usize, copy: 0, destroy };
        let hit = hit as *const Hit as usize;
        let mut rule = SkipRule { operations: &operations, captured: [hit, 0, 0, 0, 0, 0, 0] };
        let mut result = 0xffff;
        let destroyed = DESTROYED.load(Ordering::Relaxed);
        let returned = unsafe { function(0, &mut result, hit, 0, 0, blockers, 0, 0, &mut rule) };
        assert_eq!(returned, &mut result as *mut u16);
        assert!(rule.operations.is_null(), "the rule is used up");
        assert_eq!(DESTROYED.load(Ordering::Relaxed), destroyed + 1, "the rule is destroyed once");
        result
    }

    // One test, because the hook is process wide.
    #[test]
    fn ignoring_one_cloud_does_not_let_sight_through_fog() {
        let code = stand_in();
        let function = win::executable_copy(&code).unwrap();
        let hook = unsafe { Hook::install(function, code.len()) }.expect("hook");
        assert_eq!(hook.address(), function as usize);

        assert_eq!(blocked_by(function, &DARKNESS, SIGHT), 0x40);
        assert_eq!(blocked_by(function, &FOG, SIGHT), 0x40, "fog blocks sight, though it can be shot through");
        assert_eq!(blocked_by(function, &FENCE, SIGHT), 0x4);

        assert_eq!(blocked_by(function, &DARKNESS, PROJECTILE), 0x80);
        assert_eq!(blocked_by(function, &FOG, PROJECTILE), 0);
        assert_eq!(blocked_by(function, &FENCE, PROJECTILE), 0, "a projectile still passes a gap");
        assert_eq!(blocked_by(function, &FENCE, SIGHT | PROJECTILE), 0);

        hook.remove();
        assert_eq!(unsafe { std::slice::from_raw_parts(function, code.len()) }, code);
    }

    #[test]
    #[ignore = "needs the installed game; run with BG3_EXE set"]
    fn the_hit_function_in_the_game_exe_is_the_one_we_read() {
        let game = GameExe::open();
        let function = Rva { dx11: 0xfdf330, vulkan: 0xfe03a0 };
        assert_eq!(game.only_match(HANDLE_HITS_SITE), game.offset(function));

        // The sight ray test calls it, with a rule that does not look at what the test asks about.
        let call = game.offset(Rva { dx11: 0xfe0322, vulkan: 0xfe1392 });
        assert_eq!(game.file[call], 0xE8);
        let distance = i32::from_le_bytes(game.file[call + 1..call + 5].try_into().unwrap());
        let next_instruction = game.rva(Rva { dx11: 0xfe0327, vulkan: 0xfe1397 });
        assert_eq!(next_instruction.wrapping_add_signed(distance), game.rva(function));
        let rule = game.offset(Rva { dx11: 0xfe12c0, vulkan: 0xfe2330 });
        assert_eq!(game.file[rule..rule + 20], bytes("48 8B 41 18 45 8B C8 44 8B D2 41 8B D1 41 8B CA 44 0F B6 00"));
    }
}
