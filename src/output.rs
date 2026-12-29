//! Writing to standard output.
//!
//! `println!` panics when the reader has gone (`handoff-mcp metrics | head`),
//! which replaces the exit code of the command by 101. [`write_stdout`] drops
//! what nobody reads any more, so the exit code keeps saying how the command
//! ended.

use std::fmt::Arguments;
use std::io::{self, ErrorKind, Write};

/// Writes `text` to standard output and flushes it. A closed pipe is not an
/// error; any other failure (a full disk) ends the process with exit code 1,
/// since the caller would otherwise take a cut answer for the whole one.
pub fn write_stdout(text: Arguments<'_>) {
    let mut stdout = io::stdout().lock();
    if let Err(e) = write_to(&mut stdout, text) {
        let _ = writeln!(io::stderr(), "Error: cannot write to standard output: {e}");
        std::process::exit(1);
    }
}

fn write_to(out: &mut impl Write, text: Arguments<'_>) -> io::Result<()> {
    match out.write_fmt(text).and_then(|()| out.flush()) {
        Err(e) if e.kind() == ErrorKind::BrokenPipe => Ok(()),
        result => result,
    }
}

/// `print!` that survives a closed standard output.
#[macro_export]
macro_rules! out {
    ($($arg:tt)*) => {
        $crate::output::write_stdout(::std::format_args!($($arg)*))
    };
}

/// `println!` that survives a closed standard output.
#[macro_export]
macro_rules! outln {
    () => {
        $crate::out!("\n")
    };
    ($($arg:tt)*) => {
        $crate::output::write_stdout(::std::format_args!(
            "{}\n",
            ::std::format_args!($($arg)*)
        ))
    };
}

/// `eprintln!` that survives a closed standard error.
#[macro_export]
macro_rules! errln {
    ($($arg:tt)*) => {{
        use ::std::io::Write as _;
        let _ = ::std::writeln!(::std::io::stderr(), $($arg)*);
    }};
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Fails(ErrorKind);

    impl Write for Fails {
        fn write(&mut self, _: &[u8]) -> io::Result<usize> {
            Err(self.0.into())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn only_a_closed_pipe_is_no_error() {
        assert!(write_to(&mut Fails(ErrorKind::BrokenPipe), format_args!("x")).is_ok());
        assert!(write_to(&mut Fails(ErrorKind::StorageFull), format_args!("x")).is_err());
        let mut text = Vec::new();
        write_to(&mut text, format_args!("{}\n", 1)).unwrap();
        assert_eq!(text, b"1\n");
    }
}
