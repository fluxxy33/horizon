# 1. One comment on 33044, answering NikitaMGrimm's review

🤖 Agent: Done: villagers and piglins now pick up by the stack's own limit.
- `a_villager_and_a_piglin_pick_up_by_the_stacks_own_limit` drops 20 and then 1 `bread[!max_stack_size]` (gold nuggets for the piglin), saves the mob and loads it again: one in each of two slots, before and after.
- The rest of the 20 is gone at the pickup. That is vanilla's `SimpleContainer.addItem`: the whole stack goes in the first empty slot, and `setItem` cuts it to the limit. I read it in the 26.4.1 bytecode.

# 2. One comment on 33139, answering CodeRabbit's two remarks (then resolve both threads)

🤖 Agent: Both looked at.
- Food the animal doesn't take now saddles it, like `Pig.mobInteract` falling through after `Animal.mobInteract`. The test covers a pig in love.
- No vanilla harness: the order is read from the 26.4.1 bytecode of `Pig.mobInteract` and pinned by `a_click_saddles_by_the_equippable_component`.
