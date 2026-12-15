//! One-shot private child stdout protocol; never listens or polls during idle.
use std::io::{self, Read, Write};

const STOP: &[u8] = b"NATIVE STOP 1\n";

pub fn write_stop(mut output: impl Write) -> io::Result<()> {
    output.write_all(STOP)?;
    output.flush()
}

pub fn read_stop(mut input: impl Read) -> io::Result<()> {
    let mut line = [0u8; STOP.len()];
    input.read_exact(&mut line)?;
    if line != STOP {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "invalid stop request"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn exact_protocol() {
        let mut bytes = Vec::new();
        write_stop(&mut bytes).unwrap();
        assert!(read_stop(bytes.as_slice()).is_ok());
        assert!(read_stop(b"NATIVE STOP 2\n".as_slice()).is_err());
        assert!(read_stop(b"NATIVE STOP".as_slice()).is_err());
        assert!(read_stop(b"unrelated text\n".as_slice()).is_err());
    }
}
