// Modified from upstream by Bluetwinklez (renamed for Lantern); see NOTICE.
//! An engine toast (#2443) reaches the status bar, for a message and for an error.

use egui_kittest::Harness;
use lantern_film_engine::Session;
use lantern_film_ui_egui::LanternFilmApp;

fn harness() -> Harness<'static, LanternFilmApp> {
    let app = LanternFilmApp::new(Session::default());
    let mut harness = Harness::builder().with_size(egui::vec2(1200.0, 800.0)).with_max_steps(10_000).build_eframe(move |cc| {
        lantern_film_ui_egui::framework::install_headless(&cc.egui_ctx);
        app
    });
    for _ in 0..3 {
        harness.step();
    }
    harness
}

#[test]
fn engine_toasts_show_in_the_status_bar() {
    let mut h = harness();
    h.state_mut().session.toast("Saved the thing");
    for _ in 0..2 {
        h.step();
    }
    assert_eq!(h.state().ui.status, "Saved the thing");
    h.state_mut().session.error_toast("test", "It failed");
    for _ in 0..2 {
        h.step();
    }
    assert_eq!(h.state().ui.status, "It failed");
}
