// Modified from upstream by Bluetwinklez (renamed for Lantern); see NOTICE.
use super::{LanternFilmApp, Session, Tick, json};
use crate::menus;

#[test]
fn program_range_playback_rests_on_inclusive_out_frame() {
    let mut session = Session::default();
    session.execute("file.openDemoProject", json!({})).unwrap();
    let rate = session.sequence_rate();
    let out = rate.tick_of(24);
    let fd = rate.frame_duration();
    session.execute("markers.markIn", json!({"time": 0})).unwrap();
    session.execute("markers.markOut", json!({"time": out.0})).unwrap();

    let mut app = LanternFilmApp::new(session);
    let ctx = egui::Context::default();

    for command in ["playback.inToOut", "playback.toOut"] {
        app.session.set_playhead(Tick::ZERO);
        menus::invoke(&mut app, &ctx, command, json!({"monitor": "program"})).unwrap();
        assert_eq!(app.playback.stop_at, Some(out + fd));
        assert_eq!(app.playback.rest_at, Some(out));

        // Start the transport clock directly so the test does not wait on decoder preroll.
        app.end_preroll(0.0);
        app.set_now_for_test(out.seconds());
        app.advance_playback(&ctx);
        assert!(app.playback.playing, "{command} stopped before playing Out");
        assert_eq!(app.session.playhead(), out);

        app.set_now_for_test(out.seconds() + 2.0 * fd.seconds());
        app.advance_playback(&ctx);
        assert!(!app.playback.playing, "{command} did not stop");
        assert_eq!(app.session.playhead(), out, "{command} must rest on Out");
        assert_eq!(app.playback.rest_at, None);
    }

    // Ordinary end-of-sequence playback still rests on the last visible frame.
    let duration = app.session.active_sequence().unwrap().duration();
    app.session.set_playhead(duration - rate.tick_of(6));
    menus::invoke(&mut app, &ctx, "playback.forward", json!({"monitor": "program"})).unwrap();
    app.end_preroll(0.0);
    app.set_now_for_test(rate.tick_of(7).seconds());
    app.advance_playback(&ctx);
    assert!(!app.playback.playing);
    assert_eq!(app.session.playhead(), duration - fd);

    // The deliberately extended preroll/postroll command is not snapped to Out.
    menus::invoke(&mut app, &ctx, "playback.inToOutPreroll", json!({"monitor": "program"})).unwrap();
    let post = Tick::from_seconds_f64(app.session.prefs.playback.postroll_seconds);
    assert!(post > Tick::ZERO);
    assert_eq!(app.playback.stop_at, Some(out + fd + post));
    assert_eq!(app.playback.rest_at, None);
    app.stop();
}
