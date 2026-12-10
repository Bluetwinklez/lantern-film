// Modified from upstream by Bluetwinklez (renamed for Lantern); see NOTICE.
mod cli;
mod workflows;

fn lantern_film_command() -> std::process::Command {
    let executable = std::env::var_os("NEXTEST_BIN_EXE_lantern_film_cli").unwrap_or_else(|| env!("CARGO_BIN_EXE_lantern-film-cli").into());
    std::process::Command::new(executable)
}

#[test]
fn cli_executable_is_resolved() {
    assert!(std::path::Path::new(lantern_film_command().get_program()).is_file());
}
