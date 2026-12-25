# Binary Bugfix Specification

Binary Bugfix corrects defects in the Baldur's Gate 3 engine that cannot be resolved through game
data. This document describes each defect, the behaviour that replaces it, and the file that contains the
implementation. Entries are listed under the version that introduced them.

## Version 0.1.0

### 1. Reactions preserve critical hit rules

**Defect:** When a reaction modifies an attack roll, the critical result is determined again from the
die alone. Immunity to critical hits and effects that guarantee a critical hit are disregarded. A
natural 20 can therefore score a critical hit against an immune target, and an attack against a
paralysed target can lose its guaranteed critical hit.

**Replacement behaviour:** The critical hit rules that applied to the original roll also apply to the
modified roll. Immunity takes precedence over a guaranteed critical hit.

**Implementation:** [dll/src/crit_rules.rs](dll/src/crit_rules.rs)

### 2. Reactions preserve automatic hits and misses

**Defect:** When a reaction modifies an attack roll, the outcome is determined solely by comparing the
total with the target's Armour Class. A natural 20 can miss, and a natural 1 can hit.

**Replacement behaviour:** A modified attack roll follows the same rules as an unmodified one. A
critical success always hits, including one within an expanded critical range, and a critical failure
always misses. This applies to every reaction that modifies an attack roll, including those that
replace the die, such as Portent. Saving throws are unaffected.

**Implementation:** [dll/src/crit_rules.rs](dll/src/crit_rules.rs)

### 3. Reactions to saving throws respect an effect's other requirements

**Defect:** Some functors require both a saving throw result and other conditions. When a reaction
changes the result of the saving throw, the outcome of the entire requirement is reversed instead of just the saving throw. This allows functors that should fail on other requirements to pass. For example, a Piercing Shot saving throw that fails due to an interrupt can apply Gaping Wound for 4 turns instead of 2 even when the attacker does not have Crossbow Expert.

**Replacement behaviour:** The complete requirement is evaluated again using the changed saving throw
result. The effect applies only if the requirement as a whole is met.

**Implementation:** [dll/src/effect_conditions.rs](dll/src/effect_conditions.rs)

### 4. Line of sight affects attack rolls

**Defect:** The game does not penalise attacks against targets that cannot be seen due to line of sight obstructions. Clouds usually grant obscuration which grants advantage and disadvantage on attacks, but obscuration is a brightness model where the obscuration caused by a cloud can be negated by darkvision, letting darkvision creatures attack into clouds without penalty, and does not affect shots fired through it.

**Replacement behaviour:** An attacker without line of sight to the target has disadvantage. An
attacker has advantage against a target that has no line of sight to the attacker. If both conditions
apply, both modifiers are present and are resolved under the standard rules. Where obscurity and line
of sight give rise to the same modifier, it is applied once. The corresponding interface text is
included in all languages supported by the game, and mods may override it.

**Implementation:** [dll/src/attack_sight.rs](dll/src/attack_sight.rs),
[dll/src/sight_texts.rs](dll/src/sight_texts.rs)

### 5. Thrown weapons apply the Finesse property

**Defect:** Attack rolls for thrown weapons use the character's throwing ability, which is normally
Strength, and disregard the Finesse property.

**Replacement behaviour:** Where a throw would use Strength, a thrown weapon with the Finesse property
uses the higher of Strength and Dexterity for its attack roll. Creatures whose throws use a non-standard ability, such as Dexterity, are unaffected.

**Implementation:** [dll/src/finesse_throws.rs](dll/src/finesse_throws.rs)

### 6. Reaction attacks exclude the off-hand attack

**Defect:** When the dual-wielding toggle is enabled, attacks made as reactions, such as opportunity
attacks, also strike with the off-hand weapon without incurring an additional cost.

**Replacement behaviour:** Attacks initiated by the `UseAttack()` and `UseSpell()` functors never
include an off-hand strike, regardless of the toggle. Standard attacks continue to follow the toggle
and incur its cost.

**Implementation:** [dll/src/reaction_off_hand.rs](dll/src/reaction_off_hand.rs)

### 7. Items and scrolls use the highest class spellcasting ability

**Defect:** Spells cast from items and scrolls arbitrarily use the spellcasting ability of the last class acquired
that has one.

**Replacement behaviour:** The spellcasting ability with the highest modifier among the character's
classes is used. A subclass with a spellcasting ability replaces the spellcasting ability of the parent class. Where a class has no spellcasting ability it is treated as Intelligence.

**Implementation:** [dll/src/spell_ability.rs](dll/src/spell_ability.rs)

### 8. The combat log reports the ability used for spell save DCs

**Defect:** The combat log attributes a spell save DC to the caster's spellcasting ability, even when
the spell uses a different ability. The DC itself is correct, but the components shown may not equal
the total.

**Replacement behaviour:** The combat log reports the ability and modifier that were used to calculate
the DC. Battle Master manoeuvres are not covered.

**Implementation:** [dll/src/save_dc_log.rs](dll/src/save_dc_log.rs)

### 9. Sight through clouds is limited to the specified type

**Defect:** A character able to see through one type of cloud can also target through Fog Cloud. For
example, Devil's Sight, which grants sight through magical darkness, also permits targeting through
fog.

**Replacement behaviour:** `IgnoreSurfaceCover(X)` permits sight only through the specified type of
cloud.

**Implementation:** [dll/src/cloud_sight.rs](dll/src/cloud_sight.rs)

### 10. Ignored surfaces remain ignored alongside other surfaces

**Defect:** `IgnoreSurfaceCover(X)` prevents the specified surface from affecting a character, but only
while no other surface is present at the character's position. For example, a character that ignores
magical darkness can still be blinded by it while standing in fire.

**Replacement behaviour:** The specified surface has no effect on the character, regardless of any
other surface at the same position. The other surface affects the character as normal.

**Implementation:** [dll/src/ignored_surfaces.rs](dll/src/ignored_surfaces.rs)

### 11. Hidden party members join nearby combat

**Defect:** Sneaking and invisible party members remain outside a nearby combat until they are
revealed. They can move freely while the other participants act in turns.

**Replacement behaviour:** Sneaking and invisible party members join combat under the same distance and
sight rules as other party members. They remain hidden, joining does not direct enemies to their
position, and this behaviour does not initiate combat. Hidden enemies are unaffected.

**Implementation:** [dll/src/hidden_join.rs](dll/src/hidden_join.rs)

### 12. Resources remain displayed after a modded resource is removed

**Defect:** If a character retains an action resource from a mod that has been removed, other
resources, such as spell slots and Ki Points, may no longer be displayed when that character is
selected. The concealed resources remain usable.

**Replacement behaviour:** The interface disregards the undefined resource and displays all other
resources as normal. The undefined resource is not removed from the character.

**Implementation:** [dll/src/undefined_resources.rs](dll/src/undefined_resources.rs)

### 13. Disguised and Starry Form characters are shown in dialog

**Defect:** A character with a status in the `SG_Polymorph` group, such as a disguise or Starry Form, is
not shown in dialog unless that character is leading it.

**Replacement behaviour:** These characters are shown in dialog. Characters remain absent if their
form cannot take part in dialog, as indicated by the `SG_DropForNonMutingDialog` group, or if they
are in a Wild Shape form.

**Implementation:** [dll/src/polymorph_in_dialogs.rs](dll/src/polymorph_in_dialogs.rs)

### 14. "Hide Failed Perception Rolls" hides failed rolls with advantage or disadvantage

**Defect:** With this setting enabled, the combat log shows failed passive Perception, Survival and
Investigation rolls during exploration if they were made with advantage or disadvantage, or
with a substituted ability.

**Replacement behaviour:** With this setting enabled, the combat log omits all failed passive
Perception, Insight, Survival and Investigation rolls during exploration.

**Implementation:** [dll/src/failed_roll_log.rs](dll/src/failed_roll_log.rs)

### 15. "Hide Failed Perception Rolls" hides failed Perception and Insight rolls in dialog

**Defect:** With this setting enabled, failed passive Perception, Survival and Investigation rolls during
dialog are omitted from the dialog log, but are still revealed by a popup, its sound, and the combat
log.

**Replacement behaviour:** With this setting enabled, failed passive Perception and Insight rolls
during dialog are fully hidden.
Failed Survival and Investigation rolls are shown, subject to the "Hide Passive Rolls in Dialogues"
setting.

**Implementation:** [dll/src/failed_dialog_rolls.rs](dll/src/failed_dialog_rolls.rs) and
[dll/src/failed_roll_log.rs](dll/src/failed_roll_log.rs)

**Changes:**

- **v0.1.1:** Failed Survival and Investigation rolls are shown instead of hidden.

### 16. Undiscovered objects remain hidden during loading

**Defect:** When a save is loaded during play, undiscovered objects in the current area, such as dirt
mounds, become visible briefly before the loading screen appears.

**Replacement behaviour:** Undiscovered objects remain hidden while the current area is unloaded.
Objects discovered during play are revealed as normal.

**Implementation:** [dll/src/hidden_on_unload.rs](dll/src/hidden_on_unload.rs)

## Version 0.1.1

### 17. Invalid mod localization files are reported

**Issue:** The game crashes without explanation while loading a mod's XML localization file if the
`<contentList>` element contains a comment or text outside a `<content>` element.

**Replacement behaviour:** A message identifies the mod, the `.pak` file if it is packed, the file and the
line responsible. The game still closes when the message is dismissed. The crash is deliberately not prevented, so that mod
authors do not unknowingly release files that crash the game for players without Binary Bugfix.

**Implementation:** [dll/src/bad_localization.rs](dll/src/bad_localization.rs)

### 18. Script files with syntax errors are reported

**Issue:** The game crashes without explanation while loading if a `.khn` file in a
`Scripts/thoth/helpers` folder contains a syntax error. This applies to the folders of active mods and
to `Data/Scripts/thoth/helpers`, which is loaded regardless of which mods are active.

**Replacement behaviour:** A message identifies the mod and the `.pak` file, where applicable, and the
file, line and error responsible. The game still closes when the message is dismissed, for the same
reason as in entry 17. Errors that occur while a script is running do not crash the game and are not
reported.

**Implementation:** [dll/src/bad_script.rs](dll/src/bad_script.rs)

### 19. Dialog roll bonuses are always displayed

**Defect:** The bonuses that apply to a dialog roll are sometimes missing from the roll screen, with a
gap in their place. They still apply to the roll. This occurs when the game stutters as the screen
opens.

**Replacement behaviour:** The bonuses are displayed. After such a stutter, they may appear slightly late
and without their usual animation.

**Implementation:** [dll/src/card_sequence.rs](dll/src/card_sequence.rs)

### 20. Take All closes the window when no visible items remain

**Defect:** Some characters retain equipment that cannot be looted when they die, and the loot window does
not show it. Take All attempts to take this equipment as well, and the window remains open because that
fails.

**Replacement behaviour:** Take All disregards items that the window does not show. The window remains open
only if an item that it shows could not be taken.

**Implementation:** [dll/src/take_all.rs](dll/src/take_all.rs)
