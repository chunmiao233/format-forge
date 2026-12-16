//! Binary entry point for `format-forge`.

use std::process;

fn main() {
    let exit_code = format_forge::run();
    process::exit(exit_code as i32);
}
