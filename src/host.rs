//! Everything that touches the machine: the clock, files, program calls, the network, the terminal.

use crate::{Error, printable};
use jiff::civil::Date;
use std::fmt;
use std::fs;
use std::io::{self, Read, Write};
use std::os::unix::fs::DirBuilderExt;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::Duration;

/// Found on the PATH: where sudo lives differs between sudo and sudo-rs.
pub const SUDO: &str = "sudo";
const NETWORK_TIME_LIMIT: Duration = Duration::from_secs(20);
/// The most of one answer sysup reads: Arch's news feed is some 30 kB.
const ANSWER_LIMIT: usize = 2 * 1024 * 1024;
const MARK_FILE: &str = "news_seen";

/// One program call; `as_root` runs it through `sudo`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Call {
    pub as_root: bool,
    pub program: &'static str,
    pub args: Vec<String>,
}

impl Call {
    pub fn new(program: &'static str, args: &[&str]) -> Call {
        Call {
            as_root: false,
            program,
            args: args.iter().map(ToString::to_string).collect(),
        }
    }

    pub fn with_sudo(self) -> Call {
        Call {
            as_root: true,
            ..self
        }
    }
}

impl fmt::Display for Call {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.as_root {
            f.write_str("sudo ")?;
        }
        f.write_str(self.program)?;
        for arg in &self.args {
            write!(f, " {arg}")?;
        }
        Ok(())
    }
}

/// Every error text a `Host` gives is already cleaned for the terminal.
pub trait Host {
    /// Today's date in the machine's time zone.
    fn today(&self) -> Date;
    /// One line (or several) for the owner.
    fn say(&self, text: &str);
    /// A file's text; an error when it is not a regular file (the server list, and the second
    /// file sysup writes beside it).
    fn read_file(&self, path: &str) -> Result<String, Error>;
    /// The mark file's bytes; empty when there is no such file.
    fn read_mark(&self) -> Result<Vec<u8>, Error>;
    /// Replaces the mark file: a temporary file, flushed to disk, then a rename.
    fn write_mark(&self, text: &str) -> Result<(), Error>;
    /// The body of an HTTP 200 answer of at most 2 MiB.
    fn get(&self, url: &str) -> Result<String, String>;
    /// The status of a HEAD request.
    fn head(&self, url: &str) -> Result<u16, String>;
    /// Runs a program whose output sysup reads, in the C locale so that its labels are not
    /// translated; its standard output, or the last line of its error output.
    fn output(&self, call: &Call) -> Result<String, String>;
    /// Runs a program on the owner's terminal (sudo may ask for a password there).
    fn run(&self, call: &Call) -> Result<(), String>;
    /// Runs a program on the owner's terminal with `input` on its standard input.
    fn run_with_input(&self, call: &Call, input: &str) -> Result<(), String>;
}

pub struct RealHost {
    agent: ureq::Agent,
}

impl RealHost {
    pub fn new() -> RealHost {
        let tls = ureq::tls::TlsConfig::builder()
            .root_certs(ureq::tls::RootCerts::PlatformVerifier)
            .build();
        let config = ureq::Agent::config_builder()
            .timeout_global(Some(NETWORK_TIME_LIMIT))
            .http_status_as_error(false)
            .tls_config(tls)
            .build();
        RealHost {
            agent: ureq::Agent::new_with_config(config),
        }
    }

    /// `$XDG_STATE_HOME/sysup`, or `~/.local/state/sysup` when that is unset, empty or relative.
    fn state_dir(&self) -> Result<PathBuf, Error> {
        let absolute = |name: &str| {
            std::env::var_os(name)
                .map(PathBuf::from)
                .filter(|p| p.is_absolute())
        };
        let base = match absolute("XDG_STATE_HOME") {
            Some(state) => state,
            None => absolute("HOME")
                .ok_or_else(|| Error::new("HOME is not set to an absolute path"))?
                .join(".local/state"),
        };
        Ok(base.join("sysup"))
    }

    fn ensure_state_dir(&self) -> Result<PathBuf, Error> {
        let dir = self.state_dir()?;
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&dir)
            .map_err(|e| {
                Error::new(cleaned(format!(
                    "could not make the folder {} ({e})",
                    dir.display()
                )))
            })?;
        Ok(dir)
    }
}

impl Host for RealHost {
    fn today(&self) -> Date {
        jiff::ZonedDateTime::now().date()
    }

    fn say(&self, text: &str) {
        // A closed terminal must not stop sysup half way through a step.
        let _ = writeln!(io::stdout().lock(), "{text}");
    }

    fn read_file(&self, path: &str) -> Result<String, Error> {
        read_regular_file(path)
    }

    fn read_mark(&self) -> Result<Vec<u8>, Error> {
        let path = self.state_dir()?.join(MARK_FILE);
        match fs::read(&path) {
            Ok(bytes) => Ok(bytes),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Vec::new()),
            Err(e) => Err(Error::new(cleaned(format!(
                "could not read {} ({e})",
                path.display()
            )))),
        }
    }

    fn write_mark(&self, text: &str) -> Result<(), Error> {
        let dir = self.ensure_state_dir()?;
        let (temp, path) = (dir.join(format!("{MARK_FILE}.new")), dir.join(MARK_FILE));
        fs::File::create(&temp)
            .and_then(|mut file| {
                file.write_all(text.as_bytes())?;
                file.sync_all()
            })
            .and_then(|()| fs::rename(&temp, &path))
            .map_err(|e| Error::new(cleaned(format!("could not write {} ({e})", path.display()))))
    }

    fn get(&self, url: &str) -> Result<String, String> {
        let mut answer = self.agent.get(url).call().map_err(cleaned)?;
        match answer.status().as_u16() {
            200 => read_limited(answer.body_mut().as_reader()),
            status => Err(format!("HTTP {status}")),
        }
    }

    fn head(&self, url: &str) -> Result<u16, String> {
        let answer = self.agent.head(url).call().map_err(cleaned)?;
        Ok(answer.status().as_u16())
    }

    fn output(&self, call: &Call) -> Result<String, String> {
        let out = command(call)
            .env("LC_ALL", "C")
            .stdin(Stdio::null())
            .output()
            .map_err(|e| cleaned(format!("{} did not start ({e})", call.program)))?;
        if !out.status.success() {
            let stderr = String::from_utf8_lossy(&out.stderr);
            let last = stderr
                .lines()
                .rev()
                .find(|l| !l.trim().is_empty())
                .unwrap_or("");
            return Err(cleaned(format!("{}: {}", out.status, last.trim())));
        }
        String::from_utf8(out.stdout)
            .map_err(|_| format!("{} wrote text that is not UTF-8", call.program))
    }

    fn run(&self, call: &Call) -> Result<(), String> {
        let status = command(call)
            .status()
            .map_err(|e| cleaned(format!("{} did not start ({e})", call.program)))?;
        if status.success() {
            Ok(())
        } else {
            Err(status.to_string())
        }
    }

    fn run_with_input(&self, call: &Call, input: &str) -> Result<(), String> {
        let mut child = command(call)
            .stdin(Stdio::piped())
            .spawn()
            .map_err(|e| cleaned(format!("{} did not start ({e})", call.program)))?;
        // Dropping the pipe at the end of this statement ends the program's input.
        let handed = match child.stdin.take() {
            Some(mut pipe) => pipe
                .write_all(input.as_bytes())
                .map_err(|e| cleaned(format!("its input could not be written ({e})"))),
            None => Err("its input could not be opened".to_string()),
        };
        let status = child
            .wait()
            .map_err(|e| cleaned(format!("{} could not be waited for ({e})", call.program)))?;
        handed?;
        if status.success() {
            Ok(())
        } else {
            Err(status.to_string())
        }
    }
}

/// Error text from another program, the network or the system, made safe for the terminal.
fn cleaned(text: impl fmt::Display) -> String {
    printable(&text.to_string())
}

/// Reads an answer's body, but never more than 2 MiB: a longer one is an error that says so.
fn read_limited(body: impl Read) -> Result<String, String> {
    let mut bytes = Vec::new();
    body.take(ANSWER_LIMIT as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(cleaned)?;
    if bytes.len() > ANSWER_LIMIT {
        return Err(format!(
            "its answer is larger than 2 MiB ({ANSWER_LIMIT} bytes); sysup reads no more"
        ));
    }
    String::from_utf8(bytes).map_err(|_| "its answer is not UTF-8 text".to_string())
}

/// Reads the file at `path`; a link, or anything else that is not a regular file, is an error,
/// because the write would replace it with a regular file.
fn read_regular_file(path: &str) -> Result<String, Error> {
    let failed = |e: io::Error| match e.kind() {
        io::ErrorKind::NotFound => Error::new(format!("the file {path} is missing")),
        _ => Error::new(cleaned(format!("could not read the file {path} ({e})"))),
    };
    if !fs::symlink_metadata(path).map_err(failed)?.is_file() {
        return Err(Error::new(format!(
            "the file {path} is not a regular file (a link, say); sysup changes only a regular file"
        )));
    }
    fs::read_to_string(path).map_err(failed)
}

fn command(call: &Call) -> Command {
    let mut command = if call.as_root {
        let mut sudo = Command::new(SUDO);
        sudo.arg(call.program);
        sudo
    } else {
        Command::new(call.program)
    };
    command.args(&call.args);
    command
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    /// A folder for this test's files, inside the crate's build folder.
    fn scratch(name: &str) -> PathBuf {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("target/test-scratch")
            .join(name);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn a_server_list_that_is_a_link_is_rejected_and_a_regular_one_is_read() {
        let dir = scratch("server_list_link");
        let (file, link) = (dir.join("server_list.real"), dir.join("server_list"));
        fs::write(&file, "Server = x\n").unwrap();
        let _ = fs::remove_file(&link);
        std::os::unix::fs::symlink(&file, &link).unwrap();
        let file = file.to_str().unwrap();
        let link = link.to_str().unwrap();
        assert_eq!(read_regular_file(file), Ok("Server = x\n".to_string()));
        assert_eq!(
            read_regular_file(link).unwrap_err().to_string(),
            format!(
                "the file {link} is not a regular file (a link, say); sysup changes only a regular file"
            )
        );
        let missing = dir.join("none");
        let missing = missing.to_str().unwrap();
        assert_eq!(
            read_regular_file(missing).unwrap_err().to_string(),
            format!("the file {missing} is missing")
        );
    }

    #[test]
    fn an_answer_larger_than_2_mib_is_not_read() {
        let limit = 2 * 1024 * 1024;
        let whole = "a".repeat(limit);
        assert_eq!(read_limited(whole.as_bytes()), Ok(whole.clone()));
        assert_eq!(
            read_limited(format!("{whole}a").as_bytes()),
            Err("its answer is larger than 2 MiB (2097152 bytes); sysup reads no more".to_string())
        );
    }

    #[test]
    fn the_error_text_of_a_program_is_cleaned_where_it_enters() {
        let script = r"printf 'no \033[2J\342\200\256such\n' >&2; exit 3";
        let failed = RealHost::new().output(&Call::new("/bin/sh", &["-c", script]));
        assert_eq!(failed, Err("exit status: 3: no [2Jsuch".to_string()));
    }

    #[test]
    fn a_program_gets_the_text_on_its_standard_input() {
        let host = RealHost::new();
        let wants =
            |text: &str| Call::new("/bin/sh", &["-c", &format!("test \"$(cat)\" = '{text}'")]);
        assert_eq!(
            host.run_with_input(&wants("two\nlines"), "two\nlines\n"),
            Ok(())
        );
        assert!(
            host.run_with_input(&wants("other"), "two\nlines\n")
                .is_err()
        );
    }

    #[test]
    fn a_program_whose_output_sysup_reads_runs_in_the_c_locale() {
        let env = RealHost::new()
            .output(&Call::new("/usr/bin/env", &[]))
            .unwrap();
        assert!(env.lines().any(|line| line == "LC_ALL=C"), "{env}");
    }
}
