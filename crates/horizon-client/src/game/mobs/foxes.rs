//! Foxes and dolphins: the moved glue runs on the game's `MobLevel`; the foxes'
//! own steps are reached through [`FoxLevel`].
use super::Game;
use horizon_client::items::ItemStack;
use horizon_gameplay::foxes::FoxLevel;

impl Game<'_> {
    /// `Fox.ALLOWED_ITEMS` and the looting block of `Mob.aiStep` for foxes, once a tick.
    pub(super) fn tick_foxes(&mut self) {
        horizon_gameplay::foxes::tick_foxes(self);
    }
    /// `Dolphin.pickUpItem` and `Dolphin.MoveToItemGoal`'s item, once a tick.
    pub(super) fn tick_dolphins(&mut self) {
        horizon_gameplay::foxes::tick_dolphins(self);
    }
    /// `Fox.isConsumableFood`.
    fn fox_food(&self, stack: &ItemStack) -> bool {
        horizon_gameplay::foxes::fox_food(self.items(), stack)
    }
    /// `Fox.pickUpItem`: the extra items drop where it stands, what it held is spat out
    /// ahead of it, and it holds one of the item.
    fn fox_pick_up(&mut self, fox_index: usize, item_index: usize) {
        horizon_gameplay::foxes::fox_pick_up(self, fox_index, item_index);
    }
}

impl FoxLevel for Game<'_> {
    fn fox_food(&self, stack: &ItemStack) -> bool {
        Game::fox_food(self, stack)
    }
    fn fox_pick_up(&mut self, fox_index: usize, item_index: usize) {
        Game::fox_pick_up(self, fox_index, item_index);
    }
}

#[cfg(test)]
mod saved_health_tests {
    use horizon_client::{items::ItemStack, mobs::Mob};
    use horizon_core::geometry::Vec3;

    /// `ALLOWED_ITEMS` asks only for `isAlive`: a loaded `Health` of 0 is sought, a removed
    /// item is not.
    #[test]
    #[ignore = "daily"]
    fn foxes_and_dolphins_seek_an_item_saved_without_health() {
        crate::game::native_entity_refs::tests::with_game(|game| {
            game.world = horizon_client::world::World::new(game.res.facts().air, 1);
            let column = std::sync::Arc::new(horizon_client::chunk::Chunk::empty(0, 0));
            game.world.chunks.insert((0, 0), column);
            let water = game.pack.assets.registry.default_state("minecraft:water");
            game.world.set(8, 64, 8, water.unwrap()).unwrap();
            for (id, kind) in [(1001, "minecraft:fox"), (1002, "minecraft:dolphin")] {
                let kind = game.res.mob_types().get(kind).cloned().unwrap();
                let at = Vec3::new(3.5, 64.0, 8.5);
                game.mobs.push(Mob::new(id, kind, at, 0.0));
                game.creatures.ticked.insert(id);
            }
            game.spawn_item(
                ItemStack::new("minecraft:cod", 1),
                [8.5, 64.0, 8.5],
                [0.0; 3],
                0,
            );
            game.dropped[0].health = 0;
            for (destroyed, sought) in [(false, Some([8.5, 64.0, 8.5])), (true, None)] {
                game.dropped[0].destroyed = destroyed;
                game.tick_foxes();
                game.tick_dolphins();
                let points: Vec<_> = game.mobs.iter().map(|m| m.extra.point).collect();
                assert_eq!(points, [sought; 2], "destroyed: {destroyed}");
            }
        });
    }
}
#[cfg(test)]
mod fox_food_tests {
    use crate::game::native_entity_refs::tests::with_game;
    use horizon_client::items::ItemStack;
    use horizon_core::nbt::Tag;

    fn patched(item: &str, count: u32, key: &str, value: Tag) -> ItemStack {
        let mut stack = ItemStack::new(item, count);
        stack.data_mut().set_other(key, Some(value));
        stack
    }

    /// `Fox.isConsumableFood`: `has(FOOD)` and `has(CONSUMABLE)` on the stack itself.
    #[test]
    #[ignore = "daily"]
    fn a_fox_eats_by_the_stacks_own_components() {
        with_game(|game| {
            let none = || Tag::compound(Vec::<(&str, Tag)>::new());
            assert!(game.fox_food(&ItemStack::new("minecraft:apple", 1)));
            assert!(!game.fox_food(&ItemStack::new("minecraft:stick", 1)));
            for key in ["!minecraft:food", "!minecraft:consumable"] {
                assert!(
                    !game.fox_food(&patched("minecraft:apple", 1, key, none())),
                    "{key}"
                );
            }
            let food = Tag::compound(vec![("nutrition", Tag::Int(2))]);
            let mut stick = patched("minecraft:stick", 1, "minecraft:food", food);
            assert!(!game.fox_food(&stick));
            stick
                .data_mut()
                .set_other("minecraft:consumable", Some(none()));
            assert!(game.fox_food(&stick));
        });
    }
}
