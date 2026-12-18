//! The `udfkit` command line (the same commands, arguments, output and exit
//! codes as `python -m udfkit`).

fn main() {
    std::process::exit(udfkit::cli::main());
}
