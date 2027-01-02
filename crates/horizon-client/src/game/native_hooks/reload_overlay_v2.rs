use super::*;

impl Game<'_> {
    /// Offer an active loading overlay frame (`ResourceReload`, `ShaderCompile`, or `Preview`)
    /// to `reload_overlay_v2` listeners before `reload_overlay` v1 and the stock painter.
    pub(in crate::game) fn native_reload_overlay_v2(
        &self,
        state: mod_api::ReloadOverlayState,
        line: &str,
        draw: &mut HudBatch,
        replacement: &mut Option<mod_api::ReloadOverlayReplacement>,
    ) {
        self.fire_reload_overlay_v2(state, line, draw, replacement);
    }
}

#[cfg(test)]
mod tests {
    use crate::game::native_entity_refs::tests::with_client_game;
    use mod_api::{
        ClientHost, Hooks, ModEntry, ReloadOverlayCause, ReloadOverlayReplacement,
        ReloadOverlayStage, ReloadOverlayV2Event,
    };
    use std::sync::{Arc, Mutex};
    use std::time::Instant;

    type Heard = (ReloadOverlayCause, Option<ReloadOverlayStage>, f32, String);

    struct Curtain(Arc<Mutex<Vec<Heard>>>);

    #[mod_api::__subscriptions]
    impl Hooks for Curtain {
        fn reload_overlay_v2(
            &self,
            _: &dyn ClientHost,
            event: &mut ReloadOverlayV2Event<'_>,
        ) -> Option<ReloadOverlayReplacement> {
            let state = event.state;
            self.0.lock().unwrap().push((
                state.cause,
                state.stage,
                state.progress,
                event.line.to_string(),
            ));
            Some(ReloadOverlayReplacement::opaque_curtain())
        }
    }

    #[test]
    #[ignore = "daily"]
    fn a_reload_that_waits_for_shaders_reports_the_compile() {
        let heard = Arc::new(Mutex::new(Vec::new()));
        let mods = vec![ModEntry::new("curtain", Box::new(Curtain(heard.clone())))].into();
        mod_platform::testing::with_mods(mods, || {
            with_client_game(|game| {
                let frame = |game: &mut crate::game::Game<'_>| {
                    game.prepare_reload_overlay([320, 240]);
                    heard.lock().unwrap().pop().unwrap()
                };
                game.test_pack_reload();
                let (cause, stage, ..) = frame(game);
                assert_eq!(cause, ReloadOverlayCause::ResourceReload);
                assert_eq!(stage, Some(ReloadOverlayStage::Preparing));

                let reload = game.pack_reload.as_mut().unwrap();
                reload.waiting_for_shaders = Some(Instant::now());
                let compiling = horizon_client::lang::get("horizon.shaders.compiling");
                assert_eq!(
                    frame(game),
                    (ReloadOverlayCause::ShaderCompile, None, 0.0, compiling)
                );

                // The build ended: the exit keeps the cause.
                game.pack_reload
                    .as_mut()
                    .unwrap()
                    .overlay
                    .finish(Instant::now());
                assert_eq!(
                    frame(game),
                    (ReloadOverlayCause::ShaderCompile, None, 1.0, String::new())
                );
            });
        });
    }
}
