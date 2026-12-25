//! A short log file: at 200 KB it keeps its newer half.

use std::fs;
use std::io::Write;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

const LIMIT: u64 = 200 * 1024;

static FILE: Mutex<Option<PathBuf>> = Mutex::new(None);

pub fn to(path: PathBuf) {
    *FILE.lock().unwrap_or_else(|e| e.into_inner()) = Some(path);
}

/// One line with the time (UTC), to the file or else to standard error.
pub fn log(line: &str) {
    let seconds = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs());
    let line = format!("{}  {line}\n", stamp(seconds));
    let file = FILE.lock().unwrap_or_else(|e| e.into_inner());
    let Some(path) = file.as_ref() else {
        eprint!("{line}");
        return;
    };
    if fs::metadata(path).is_ok_and(|m| m.len() > LIMIT)
        && let Ok(text) = fs::read_to_string(path)
    {
        let from = text.len() - LIMIT as usize / 2;
        let keep = text.as_bytes()[from..].iter().position(|&b| b == b'\n').map_or(text.len(), |at| from + at + 1);
        let _ = fs::write(path, &text.as_bytes()[keep..]);
    }
    let written = fs::OpenOptions::new().create(true).append(true).open(path).and_then(|mut f| f.write_all(line.as_bytes()));
    if written.is_err() {
        eprint!("{line}");
    }
}

/// `2026-12-25 14:03:09Z`, from seconds since 1970.
pub fn stamp(seconds: u64) -> String {
    let (days, rest) = (seconds / 86_400, seconds % 86_400);
    // Howard Hinnant's civil-from-days.
    let z = days + 719_468;
    let era = z / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + u64::from(month <= 2);
    format!("{year:04}-{month:02}-{day:02} {:02}:{:02}:{:02}Z", rest / 3600, rest / 60 % 60, rest % 60)
}

#[cfg(test)]
mod tests {
    #[test]
    fn times_are_read_as_dates() {
        assert_eq!(super::stamp(1_798_220_700), "2026-12-25 17:45:00Z");
        assert_eq!(super::stamp(1_709_164_800), "2024-02-29 00:00:00Z");
    }
}
