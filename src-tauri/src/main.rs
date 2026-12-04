// No console window for the release desktop build on Windows.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    runllama_app_lib::run()
}
