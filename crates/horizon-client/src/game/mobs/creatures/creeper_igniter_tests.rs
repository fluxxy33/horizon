//! Needs the prepared resources.
use crate::game::{InteractTarget, Screen, native_entity_refs::tests::with_game};
use horizon_client::{chunk::Chunk, items::ItemStack, mobs::Mob, motion::PlayerMotion};
use horizon_core::{geometry::Vec3, nbt::Tag};
use std::sync::Arc;

const TARGET: Option<InteractTarget> = Some(InteractTarget {
    id: 7,
    location: [0.0, 0.0, 0.0],
});

/// `Creeper.mobInteract`: `isDamageableItem` decides between `hurtAndBreak` and `shrink`.
#[test]
#[ignore = "daily"]
fn an_unbreakable_igniter_is_used_up_on_a_creeper() {
    with_game(|game| {
        game.world
            .chunks
            .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
        game.player = Some(PlayerMotion::new(game.motion, Vec3::new(0.5, 64.0, 0.5)).unwrap());
        game.screen = Screen::Playing;
        game.selected = 0;
        game.set_mode_id(0);
        let kind = game
            .res
            .mob_types()
            .get("minecraft:creeper")
            .cloned()
            .unwrap();
        let mut creeper = Mob::new(7, kind, Vec3::new(2.5, 64.0, 2.5), 0.0);
        creeper.no_ai = true;
        game.mobs.push(creeper);
        let steel = ItemStack::new("minecraft:flint_and_steel", 1);
        game.inventory[0] = Some(steel.clone());
        assert!(game.interact_mob(TARGET).unwrap());
        assert_eq!(game.inventory[0].as_ref().map(|s| s.damage), Some(1));
        let mut unbreakable = steel;
        unbreakable.data_mut().set_other(
            "minecraft:unbreakable",
            Some(Tag::compound(Vec::<(&str, Tag)>::new())),
        );
        game.inventory[0] = Some(unbreakable);
        assert!(game.interact_mob(TARGET).unwrap());
        assert_eq!(game.inventory[0], None);
    });
}
