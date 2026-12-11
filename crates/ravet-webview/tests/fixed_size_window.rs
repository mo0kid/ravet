//! A fixed-size standalone window keeps its content size against programmatic
//! resizes, on every platform, and clearing the policy makes it resizable
//! again. Runs on the main thread (`harness = false`).
//!
//! The window is hidden unless `RAVET_WINDOW_TESTS=visible`. A hidden GTK window
//! is never laid out, so on Linux the size measurements need the visible mode;
//! without a display the test reports a skip and passes.
use ravet_webview::{ContentConstraints, StandaloneOptions, StandaloneWindow};

fn settle(window: &StandaloneWindow) {
    for _ in 0..20 {
        window.pump(0.02);
    }
}

fn near(size: Option<(f64, f64)>, expected: (f64, f64)) -> bool {
    size.is_some_and(|(w, h)| (w - expected.0).abs() <= 1.0 && (h - expected.1).abs() <= 1.0)
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let visible = std::env::var("RAVET_WINDOW_TESTS").is_ok_and(|v| v == "visible");
    let window = match StandaloneWindow::new(StandaloneOptions {
        title: "RAVET fixed-size fixture".into(),
        width: 800.,
        height: 600.,
        hidden: !visible,
        ..StandaloneOptions::default()
    }) {
        Ok(window) => window,
        Err(error) => {
            println!("SKIP fixed-size window: no window could be created ({error})");
            return Ok(());
        }
    };
    // Installed before the first pump: a window not yet laid out fits its
    // creation size to the policy.
    let fixed = ContentConstraints::new(700., 500., 700., 500.);
    assert!(
        window.set_content_constraints(fixed),
        "fixed policy refused"
    );
    assert_eq!(window.content_constraints(), fixed);
    settle(&window);
    let measured = window.content_size();
    if measured.is_none() {
        println!(
            "SKIP fixed-size measurements: the hidden window has no layout (use RAVET_WINDOW_TESTS=visible)"
        );
    } else {
        assert!(near(measured, (700., 500.)), "fixed size {measured:?}");
        // A programmatic resize resolves to the fixed size.
        assert!(window.set_size(1000., 800.));
        settle(&window);
        assert!(
            near(window.content_size(), (700., 500.)),
            "after resize {:?}",
            window.content_size()
        );
    }
    // Clearing the policy makes the window resizable again.
    assert!(window.set_content_constraints(None));
    assert!(window.set_size(900., 700.));
    settle(&window);
    if measured.is_some() {
        assert!(
            near(window.content_size(), (900., 700.)),
            "after clearing {:?}",
            window.content_size()
        );
    }
    assert!(window.request_close());
    println!(
        "PASS fixed-size window ({}): {:?} fixed, resizable after clearing",
        if visible { "visible" } else { "hidden" },
        measured
    );
    Ok(())
}
