// Under GitHub Actions the tool registers every address it requests as a secret, so the runner hides it in the
// public log.

use std::ffi::OsStr;
use std::io::{self, Write};

pub const RUNNER_VARIABLE: &str = "GITHUB_ACTIONS";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Masking {
    Runner,
    Off,
}

impl Masking {
    pub fn from_env(value: Option<&OsStr>) -> Masking {
        if value == Some(OsStr::new("true")) {
            Masking::Runner
        } else {
            Masking::Off
        }
    }

    pub fn host() -> Masking {
        Masking::from_env(std::env::var_os(RUNNER_VARIABLE).as_deref())
    }
}

pub struct Masker<W: Write> {
    masking: Masking,
    out: W,
}

impl<W: Write> Masker<W> {
    pub fn new(masking: Masking, out: W) -> Masker<W> {
        Masker { masking, out }
    }

    pub fn mask(&mut self, address: &str) -> io::Result<()> {
        match self.masking {
            Masking::Runner => {
                writeln!(self.out, "::add-mask::{}", escape(address))?;
                self.out.flush()
            }
            Masking::Off => Ok(()),
        }
    }

    #[cfg(test)]
    pub fn into_inner(self) -> W {
        self.out
    }
}

fn escape(value: &str) -> String {
    value.replace('%', "%25").replace('\r', "%0D").replace('\n', "%0A")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_runner_value_true_turns_masking_on() {
        assert_eq!(Masking::from_env(Some(OsStr::new("true"))), Masking::Runner);
        assert_eq!(Masking::from_env(Some(OsStr::new("false"))), Masking::Off);
        assert_eq!(Masking::from_env(Some(OsStr::new("1"))), Masking::Off);
        assert_eq!(Masking::from_env(Some(OsStr::new(""))), Masking::Off);
        assert_eq!(Masking::from_env(None), Masking::Off);
    }

    #[test]
    fn a_line_break_in_an_address_cannot_start_another_runner_command() {
        let mut masker = Masker::new(Masking::Runner, Vec::new());
        masker
            .mask("https://example.invalid/a%20b\r\n::stop-commands::x")
            .unwrap();
        assert_eq!(
            String::from_utf8(masker.into_inner()).unwrap(),
            "::add-mask::https://example.invalid/a%2520b%0D%0A::stop-commands::x\n"
        );
    }
}
