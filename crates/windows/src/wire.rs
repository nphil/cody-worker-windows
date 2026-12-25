//! What the tray icon and the command line say to the service over its named pipe: one line of JSON each way.

use std::io::{self, BufRead, Write};

use serde::{Deserialize, Serialize};
use shared::{Hold, Refusal, State, Vm};

pub const PIPE: &str = r"\\.\pipe\CodyWorker";
/// The system and administrators may do everything; whoever is signed in may connect. What each may ask for is
/// [`Request::needs_admin`]. The last right is read and write without the right to add a pipe of the name.
pub const SDDL: &str = "D:P(A;;GA;;;SY)(A;;GA;;;BA)(A;;0x12019b;;;IU)";
pub const MAX_LINE: usize = 256 * 1024;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "do", rename_all = "snake_case")]
pub enum Request {
    /// `idle_ms`: how long nobody used the mouse or keyboard, as the tray sees it. `full`: with the machine's load.
    Status {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        idle_ms: Option<u64>,
        #[serde(default)]
        full: bool,
    },
    Takes {
        on: bool,
    },
    /// Stop a job, by its id in [`State::jobs`].
    Stop {
        job: String,
    },
    /// Save the machine now, whoever holds it.
    Sleep,
    Hold {
        who: String,
        minutes: u32,
    },
    Release {
        who: String,
    },
    /// Shut Linux down.
    Off,
}

impl Request {
    /// Holds are the page's and the administrator's: whoever only sits at the PC cannot keep it awake.
    pub fn needs_admin(&self) -> bool {
        matches!(self, Request::Hold { .. } | Request::Release { .. } | Request::Off)
    }
}

/// A holder's name: short, plain letters, as `cody`, `forge`, `sim`.
pub fn name_ok(who: &str) -> bool {
    (1..=32).contains(&who.len()) && who.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Reply {
    pub ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub why: Option<Refusal>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub said: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<Box<Status>>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Status {
    pub vm: Vm,
    /// What the machine steps aside for.
    #[serde(default)]
    pub playing: Option<String>,
    pub in_use: bool,
    pub takes: bool,
    pub holds: Vec<Hold>,
    /// Of the processor, in percent.
    #[serde(default)]
    pub limit: Option<u8>,
    #[serde(default)]
    pub load: Option<u8>,
    #[serde(default)]
    pub memory_gb: Option<u64>,
    /// The page answers.
    pub connected: bool,
    /// Where the page is.
    pub url: String,
    pub version: String,
    #[serde(default)]
    pub trouble: Option<String>,
    /// What the small window shows.
    pub state: State,
}

pub fn write_line<T: Serialize>(to: &mut impl Write, value: &T) -> io::Result<()> {
    let mut line = serde_json::to_vec(value)?;
    line.push(b'\n');
    to.write_all(&line)?;
    to.flush()
}

pub fn read_line<T: for<'de> Deserialize<'de>>(from: &mut impl BufRead) -> io::Result<T> {
    let mut line = Vec::new();
    loop {
        let chunk = from.fill_buf()?;
        if chunk.is_empty() {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        let (take, done) = chunk.iter().position(|&b| b == b'\n').map_or((chunk.len(), false), |at| (at + 1, true));
        line.extend_from_slice(&chunk[..take]);
        from.consume(take);
        if line.len() > MAX_LINE {
            return Err(io::ErrorKind::InvalidData.into());
        }
        if done {
            return Ok(serde_json::from_slice(&line)?);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_line_goes_and_comes() {
        let mut out = Vec::new();
        write_line(&mut out, &Request::Hold { who: "sim".into(), minutes: 60 }).unwrap();
        assert_eq!(out, b"{\"do\":\"hold\",\"who\":\"sim\",\"minutes\":60}\n");
        let back: Request = read_line(&mut &out[..]).unwrap();
        assert!(back.needs_admin());
        assert!(
            !Request::Sleep.needs_admin()
                && !Request::Takes { on: false }.needs_admin()
                && !Request::Stop { job: "x".into() }.needs_admin()
        );
        assert!(name_ok("cody") && !name_ok("") && !name_ok("a b") && !name_ok("..\\x"));
    }
}
