# Replies, one per remark. "fixed" threads: reply, then resolve. Same for the declined ones.

## 33041
- install.rs (stored installed version): 🤖 Agent: Not needed: an install, an update or a check asked by the player already drops the offer (`request_update_check`, `UpdateApplied`, the install button), so an offer for another installed version is not there to keep.

## 33042
- game_window_input.rs (skip_release): 🤖 Agent: Checked in 26.4.1: `MerchantScreen.mouseClicked` returns true without setting `skipNextRelease`, so vanilla processes that release too. Left as is.
- native_merchant_refs.rs (repeat test): 🤖 Agent: The test fails without the fix: the wrong offer gets selected. That is the behaviour this PR changes, so I left it.

## 33043
- perspective.rs (gear store enchantments): 🤖 Agent: Right, fixed: the wings now read `finalize::item_stack`, with a test for a mannequin whose enchantments are only in the gear store.

## 33045
- components.rs (bottle, stew, rocket lines): 🤖 Agent: Right, fixed for all three, and the test covers them.
- tests.rs (harness, proof from the head commit): 🤖 Agent: The test covers the changed lines, and the description says which build the proof comes from. I left the harness out.

## 33046
- cushions.rs (harness): 🤖 Agent: The test covers the removed component, which is the only thing this PR changes. I left the harness out.
- cushion_drop_tests.rs (`dye_index`): 🤖 Agent: The expected colours are written by name in the test, `dye_index` only turns the name into the stored number. Left as is.

## 33047
- mounts.rs ~353 (food first): 🤖 Agent: Right, `Pig.mobInteract` asks `isFood` first. Fixed: food no longer saddles a pig or strider.
- mounts.rs ~208 (fixed range): 🤖 Agent: True, but hand-equipping body armour already dropped it before this PR. It only matters for an inline sound with its own range, so I left it out to keep this one small.

## 33048
- item_sync.rs (fixed range): 🤖 Agent: Right, fixed: an inline shearing sound keeps its range.
- entity_sound_source_tests.rs (harness): 🤖 Agent: The test covers default, removed and replaced components on four mobs. I left the harness out.

## 33049
- item_actions.rs (remote prediction): 🤖 Agent: Right, fixed: the client now ends the click when the item would go on the mob.
- game_world_tick.rs ~317 (first tick): 🤖 Agent: Right, fixed: no sound or vibration before the first tick.
- game_world_tick.rs ~306 (generic sound): 🤖 Agent: Not in 26.4.1: `equip_sound` is an optional field with no default, and `LivingEntity.onEquipItem` plays `getEquipSound(...).ifPresent`. No field, no sound.

## 33050
- NikitaMGrimm's review (answer there, then ask them for a new review): 🤖 Agent: Done. Both drinks now go through one function that applies potion contents, Bad Omen and stew effects, whatever the item. Bad Omen goes through `add_player_effect`, so a mod can refuse it. Both cases are in the test.
- consume.rs, use_item.rs (three remarks): 🤖 Agent: Fixed with the change NikitaMGrimm asked for.
- potion_contents_tests.rs (harness): 🤖 Agent: The tests cover each component on each kind of item. I left the harness out.
