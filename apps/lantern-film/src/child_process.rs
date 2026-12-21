//! The one place a child process is built.
//!
//! The control-server credential (`LANTERN_FILM_CONTROL_TOKEN`) lives in this process's
//! environment, so every child inherits it unless it is taken out. A program the editor starts for
//! the user (a file manager, a settings tool) has no business holding it: [`external`] builds those
//! commands with the variable removed. The program's own restarts ([`own`]) are the same program
//! with the same protocol and keep it. Every other `Command::new` in the code base is a test.

use std::ffi::OsStr;
use std::process::Command;

/// The environment variable that holds the control-server credential.
pub const CONTROL_TOKEN: &str = "LANTERN_FILM_CONTROL_TOKEN";

/// A command for a program that is not Lantern Film: it does not inherit the control credential.
pub fn external(program: impl AsRef<OsStr>) -> Command {
    let mut command = Command::new(program);
    command.env_remove(CONTROL_TOKEN);
    command
}

/// A command that starts Lantern Film itself again: the environment, token included, is kept.
pub fn own(program: impl AsRef<OsStr>) -> Command {
    Command::new(program)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn removed(command: &Command) -> bool {
        command.get_envs().any(|(key, value)| key == OsStr::new(CONTROL_TOKEN) && value.is_none())
    }

    #[test]
    fn an_external_command_does_not_inherit_the_token() {
        assert!(removed(&external("xdg-open")));
        assert!(!removed(&own("lantern-film")));
    }

    fn sources(dir: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
        let Ok(entries) = std::fs::read_dir(dir) else { return };
        for entry in entries.flatten() {
            let path = entry.path();
            let name = entry.file_name().to_string_lossy().into_owned();
            if path.is_dir() {
                if !matches!(name.as_str(), "tests" | "examples" | "benches" | "target" | "testkit") {
                    sources(&path, out);
                }
            } else if name.ends_with(".rs") && name != "tests.rs" && !name.ends_with("_tests.rs") {
                out.push(path);
            }
        }
    }

    /// Production code builds children through this module; test code (an inline test module, or
    /// test files) may spawn what it likes.
    #[test]
    fn no_code_outside_this_module_spawns_a_raw_command() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let mut files = Vec::new();
        sources(&root.join("apps"), &mut files);
        sources(&root.join("crates"), &mut files);
        assert!(files.len() > 50, "found only {} source files", files.len());
        let mut offenders = Vec::new();
        for file in files {
            if file.ends_with("child_process.rs") {
                continue;
            }
            let Ok(text) = std::fs::read_to_string(&file) else { continue };
            let lines: Vec<&str> = text.lines().collect();
            for (n, line) in lines.iter().enumerate() {
                // an inline test module runs to the end of the file
                let inline_tests = line.trim() == "#[cfg(test)]" && lines.get(n + 1).is_some_and(|next| next.trim_start().starts_with("mod ") && next.trim_end().ends_with('{'));
                if inline_tests {
                    break;
                }
                let code = line.trim_start();
                if !code.starts_with("//") && code.contains("Command::new(") {
                    offenders.push(format!("{}:{}", file.display(), n + 1));
                }
            }
        }
        assert!(offenders.is_empty(), "raw Command::new outside child_process.rs: {offenders:?}");
    }
}
