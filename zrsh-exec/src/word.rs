//! Convert source and argument bytes at the native process boundary.
#[cfg(windows)]
use crate::Fault;
use crate::Result;
use std::ffi::OsStr;
use zrsh_lex::SourceEncoding;

pub(crate) fn native(bytes: &[u8]) -> Result<&OsStr> {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        Ok(OsStr::from_bytes(bytes))
    }
    #[cfg(windows)]
    {
        std::str::from_utf8(bytes)
            .map(OsStr::new)
            .map_err(|_| Fault::unsupported("non-Unicode Windows path or argument"))
    }
}

pub fn push(out: &mut Vec<u8>, c: char, encoding: SourceEncoding) {
    match encoding {
        SourceEncoding::Utf8 => out.extend_from_slice(c.encode_utf8(&mut [0; 4]).as_bytes()),
        SourceEncoding::SingleByte => out.push(c as u8),
    }
}

pub fn bytes(s: &str, encoding: SourceEncoding) -> Vec<u8> {
    match encoding {
        SourceEncoding::Utf8 => s.as_bytes().into(),
        SourceEncoding::SingleByte => s.chars().map(|c| c as u8).collect(),
    }
}
