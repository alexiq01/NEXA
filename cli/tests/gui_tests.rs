//! `std::gui` widget-state tests (no server): the v1.1 widgets
//! (heading, separator, textarea, checkbox, slider, select,
//! progress, list) plus remove/clear and the state/page encoders,
//! run on the VM through the real `nexac` binary. The HTTP loop
//! itself is covered by the driver loopback tests and by hand with
//! `examples/gui_widgets.nx` + curl.

use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

static COUNTER: AtomicU64 = AtomicU64::new(0);

fn run_source(source: &str) -> String {
    let unique = COUNTER.fetch_add(1, Ordering::SeqCst);
    let dir = std::env::temp_dir().join(format!("nexa-gui-{}-{unique}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("create temp dir");
    let file = dir.join("main.nx");
    std::fs::write(&file, source).expect("write source");
    let output = Command::new(env!("CARGO_BIN_EXE_nexac"))
        .arg("run")
        .arg(&file)
        .output()
        .expect("run nexac");
    assert!(
        output.status.success(),
        "nexac run failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).expect("utf8 stdout")
}

#[test]
fn gui_widgets_state_and_mutation() {
    let stdout = run_source(
        r#"
module main;

use std::gui;
use std::strings;

fn main() -> i32 {
    var app = gui::new(&"Tour <b>");
    gui::heading(&mut app, &"title", &"Widgets");
    gui::separator(&mut app, &"rule");
    gui::checkbox(&mut app, &"enabled", &"Enabled", true);
    gui::slider(&mut app, &"volume", &"Volume", 0, 100, 250);
    var colors: Vector<String> = ["red", "green"];
    gui::select(&mut app, &"color", &"Color", &colors, &"purple");
    gui::textarea(&mut app, &"notes", &"Notes", &"hi");
    gui::progress(&mut app, &"level", &"Level", -5);
    gui::list(&mut app, &"log", &"Log");
    print(gui::widget_count(&app));
    print(gui::checked(&app, &"enabled"));
    print(gui::number(&app, &"volume"));
    print(gui::value(&app, &"color"));
    print(gui::number(&app, &"level"));
    gui::set_progress(&mut app, &"level", 130);
    print(gui::number(&app, &"level"));
    gui::set_checked(&mut app, &"enabled", false);
    print(gui::checked(&app, &"enabled"));
    gui::add_item(&mut app, &"log", &"one");
    gui::add_item(&mut app, &"log", &"two");
    print(gui::value(&app, &"log"));
    print(gui::remove(&mut app, &"rule"));
    print(gui::remove(&mut app, &"rule"));
    print(gui::widget_count(&app));
    print(gui::has_widget(&app, &"volume"));
    let state = gui::state_json(&app);
    print(strings::contains(&state, &"\"kind\":\"slider\""));
    print(strings::contains(&state, &"\"options\":\"red\\ngreen\""));
    let page = gui::page_html(&app);
    print(strings::contains(&page, &"Tour &lt;b&gt;"));
    print(strings::contains(&page, &"type='range'") || strings::contains(&page, &"range"));
    gui::clear(&mut app);
    print(gui::widget_count(&app));
    return 0;
}
"#,
    );
    assert_eq!(
        stdout,
        "8\ntrue\n100\nred\n0\n100\nfalse\none\ntwo\ntrue\nfalse\n7\ntrue\ntrue\ntrue\ntrue\ntrue\n0\n"
    );
}
