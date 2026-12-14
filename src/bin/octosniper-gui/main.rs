//! `octosniper-gui`: a small Qt Quick front end over the OctoSniper library.
//!
//! Build with `cargo build --release --features gui` (needs Qt 5.15 and
//! `qmake` on PATH). The UI lives in `main.qml`; all logic is in the library.

#![cfg_attr(windows, windows_subsystem = "windows")]

// qmetaobject's QObject derive expands to a transmute that clippy flags.
#[allow(clippy::useless_transmute)]
mod backend;

use cstr::cstr;
use qmetaobject::prelude::*;

fn main() {
    // A plain, native-looking style unless the user picked one.
    if std::env::var_os("QT_QUICK_CONTROLS_STYLE").is_none() {
        // SAFETY: called before any other thread exists.
        unsafe { std::env::set_var("QT_QUICK_CONTROLS_STYLE", "Fusion") };
    }
    qml_register_type::<backend::Backend>(cstr!("OctoSniper"), 1, 0, cstr!("Backend"));
    let mut engine = QmlEngine::new();
    engine.load_data(include_str!("main.qml").into());
    engine.exec();
}
