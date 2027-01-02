# One comment on 33049, answering NikitaMGrimm's review

🤖 Agent: Done.
- A guest's click ends once the item would go on the mob, so no `UseItem` follows. `equipping_a_mob_does_not_use_the_held_item` checks it.
- `equip_clicked_mob` posts `entity_interact`, like `Player.interactOn`. The equip test checks that too.
