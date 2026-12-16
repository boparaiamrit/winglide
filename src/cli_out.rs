//! What the command line prints, written so that nobody reading it cannot crash WinGlide.
//!
//! winglide.exe is a Windows GUI program (`windows_subsystem = "windows"`), so a shell does not
//! wait for it: PowerShell hands `& winglide.exe --version` a pipe and closes the pipe when its
//! prompt comes back. The standard `println!` panics when its write fails, and on 16 Dec 2026
//! (v0.10.15) that panic ("failed printing to stdout: The pipe is being closed. (os error 232)")
//! put a false `CRASH PANIC` line into winglide.log and winglide-crash.log. These functions write
//! and flush, and give up quietly when the write fails: there is nobody left to tell. The
//! `outln!`, `out!` and `errln!` macros in main.rs call them, and `tests/cli_closed_output.rs`
//! fails when one of the panicking print macros comes back anywhere under src.
//!
//! Std only, so its tests run without the Windows build: `rustc --test src/cli_out.rs`.

use std::io::Write;

/// Writes `text` to `w` and flushes it. False when the write or the flush failed.
pub fn write_text(w: &mut impl Write, text: &str) -> bool {
    w.write_all(text.as_bytes())
        .and_then(|()| w.flush())
        .is_ok()
}

/// Writes `text` and a line break to `w` and flushes it. False when the write or the flush failed.
pub fn write_line(w: &mut impl Write, text: &str) -> bool {
    let mut line = String::with_capacity(text.len() + 1);
    line.push_str(text);
    line.push('\n');
    write_text(w, &line)
}

/// `print!` that never panics.
pub fn out_text(text: &str) -> bool {
    write_text(&mut std::io::stdout().lock(), text)
}

/// `println!` that never panics.
pub fn out_line(text: &str) -> bool {
    write_line(&mut std::io::stdout().lock(), text)
}

/// `eprintln!` that never panics.
pub fn err_line(text: &str) -> bool {
    write_line(&mut std::io::stderr().lock(), text)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io;

    /// A pipe whose reader has gone: every write fails the way Windows reports it.
    struct ClosedPipe;

    impl Write for ClosedPipe {
        fn write(&mut self, _: &[u8]) -> io::Result<usize> {
            // ERROR_NO_DATA, "The pipe is being closed."
            Err(io::Error::from_raw_os_error(232))
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    /// Takes the bytes, then finds the pipe closed when it flushes them, as a buffered stdout does.
    #[derive(Default)]
    struct ClosesOnFlush(Vec<u8>);

    impl Write for ClosesOnFlush {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            self.0.extend_from_slice(buf);
            Ok(buf.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Err(io::Error::from_raw_os_error(232))
        }
    }

    #[test]
    fn a_line_reaches_its_reader_with_a_line_break() {
        let mut out = Vec::new();
        assert!(write_line(&mut out, "winglide 0.10.16"));
        assert_eq!(out, b"winglide 0.10.16\n");
    }

    #[test]
    fn text_is_written_as_it_is() {
        let mut out = Vec::new();
        assert!(write_text(&mut out, "line one\nline two"));
        assert_eq!(out, b"line one\nline two");
        assert!(write_text(&mut out, ""));
        assert_eq!(out, b"line one\nline two");
    }

    #[test]
    fn a_closed_pipe_is_reported_not_a_panic() {
        assert!(!write_line(&mut ClosedPipe, "winglide 0.10.16"));
        assert!(!write_text(&mut ClosedPipe, "winglide 0.10.16"));
    }

    #[test]
    fn a_pipe_found_closed_at_the_flush_is_reported() {
        let mut pipe = ClosesOnFlush::default();
        assert!(!write_line(&mut pipe, "winglide 0.10.16"));
        assert_eq!(pipe.0, b"winglide 0.10.16\n");
        assert!(!write_text(&mut ClosesOnFlush::default(), "x"));
    }
}
