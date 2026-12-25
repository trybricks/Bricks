//! Bounded stdin lookahead for PEP 723 rejection and non-blocking replay pump.

use std::io::{ErrorKind, Read, Write};
use std::process::ChildStdin;
use std::thread::JoinHandle;

/// Maximum bytes read from stdin during PEP 723 header lookahead.
pub const STDIN_LOOKAHEAD_LIMIT: usize = 8 * 1024;

/// Result of inspecting the leading bytes of stdin for `bricks-python -`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StdinCheck {
    /// Leading PEP 723 `# /// script` header detected; reject before invoking `uv`.
    Pep723Detected,
    /// No leading PEP 723 header found; replay these exact bytes before streaming the rest.
    Clear(Vec<u8>),
}

/// Read up to [`STDIN_LOOKAHEAD_LIMIT`] bytes from `reader`, stopping as soon as
/// the leading header resolves.
///
/// Allows an optional UTF-8 BOM, a leading `#!` shebang on line 1, PEP 263
/// encoding comments on lines 1 or 2, and blank lines before checking whether
/// the first remaining line is `# /// script`.
///
/// Never modifies or drops any bytes from the returned buffer.
pub fn inspect_stdin_pep723<R: Read>(reader: &mut R) -> std::io::Result<StdinCheck> {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 1024];

    loop {
        if buf.len() >= STDIN_LOOKAHEAD_LIMIT {
            return Ok(StdinCheck::Clear(buf));
        }

        let remaining = STDIN_LOOKAHEAD_LIMIT - buf.len();
        let to_read = remaining.min(chunk.len());
        let n = reader.read(&mut chunk[..to_read])?;
        if n == 0 {
            // EOF reached: inspect whatever we buffered (including incomplete last line).
            return match classify_header(&buf, true) {
                HeaderState::Pep723 => Ok(StdinCheck::Pep723Detected),
                HeaderState::Clear | HeaderState::NeedMore => Ok(StdinCheck::Clear(buf)),
            };
        }

        buf.extend_from_slice(&chunk[..n]);
        match classify_header(&buf, false) {
            HeaderState::Pep723 => return Ok(StdinCheck::Pep723Detected),
            HeaderState::Clear => return Ok(StdinCheck::Clear(buf)),
            HeaderState::NeedMore => continue,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HeaderState {
    Pep723,
    Clear,
    NeedMore,
}

fn classify_header(bytes: &[u8], eof: bool) -> HeaderState {
    // Strip UTF-8 BOM for inspection only.
    let inspect = if bytes.starts_with(&[0xEF, 0xBB, 0xBF]) {
        &bytes[3..]
    } else if !eof && bytes.len() < 3 && [0xEF, 0xBB, 0xBF].starts_with(bytes) {
        return HeaderState::NeedMore;
    } else {
        bytes
    };

    let mut offset = 0usize;
    let mut line_index = 0usize;

    while offset < inspect.len() {
        let rest = &inspect[offset..];
        let (line, complete) = match rest.iter().position(|&b| b == b'\n') {
            Some(pos) => (&rest[..pos], true),
            None => (rest, eof),
        };
        if !complete {
            return HeaderState::NeedMore;
        }
        offset += line.len() + usize::from(rest.len() > line.len());

        let line = line.strip_suffix(b"\r").unwrap_or(line);

        // Blank / whitespace-only line.
        if line.iter().all(|b| matches!(b, b' ' | b'\t')) {
            line_index += 1;
            continue;
        }

        // Line 1 may be a shebang.
        if line_index == 0 && line.starts_with(b"#!") {
            line_index += 1;
            continue;
        }

        // Lines 1 or 2 may be a PEP 263 encoding declaration.
        if line_index <= 1 && is_encoding_comment(line) {
            line_index += 1;
            continue;
        }

        // Check exact PEP 723 script metadata block opener.
        let trimmed = trim_ascii_horizontal(line);
        if trimmed == b"# /// script" {
            return HeaderState::Pep723;
        }

        return HeaderState::Clear;
    }

    if eof {
        HeaderState::Clear
    } else {
        HeaderState::NeedMore
    }
}

fn trim_ascii_horizontal(bytes: &[u8]) -> &[u8] {
    let start = bytes
        .iter()
        .position(|b| !matches!(b, b' ' | b'\t'))
        .unwrap_or(bytes.len());
    let end = bytes
        .iter()
        .rposition(|b| !matches!(b, b' ' | b'\t'))
        .map(|i| i + 1)
        .unwrap_or(start);
    &bytes[start..end]
}

/// Match PEP 263 encoding comment: `^[ \t\f]*#.*?coding[:=][ \t]*([-_.a-zA-Z0-9]+)`.
fn is_encoding_comment(line: &[u8]) -> bool {
    let s = line
        .iter()
        .position(|b| !matches!(b, b' ' | b'\t' | 0x0C))
        .map(|i| &line[i..])
        .unwrap_or(&[]);
    if !s.starts_with(b"#") {
        return false;
    }
    let after_hash = &s[1..];
    let Some(pos) = after_hash
        .windows(6)
        .position(|w| w == b"coding" && after_hash.len() > 6)
    else {
        return false;
    };
    let tail = &after_hash[pos + 6..];
    let Some((&sep, mut rest)) = tail.split_first() else {
        return false;
    };
    if sep != b':' && sep != b'=' {
        return false;
    }
    while let Some((&b, r)) = rest.split_first() {
        if b == b' ' || b == b'\t' {
            rest = r;
        } else {
            break;
        }
    }
    rest.first()
        .is_some_and(|&b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
}

/// Spawn a background thread that writes `prefix` verbatim to `child_stdin`
/// followed by streaming all remaining bytes from `source`.
///
/// Handles `BrokenPipe` cleanly so an early-exiting child never panics.
pub fn spawn_stdin_pump<R>(
    prefix: Vec<u8>,
    mut source: R,
    mut child_stdin: ChildStdin,
) -> JoinHandle<()>
where
    R: Read + Send + 'static,
{
    std::thread::spawn(move || {
        if !prefix.is_empty() && child_stdin.write_all(&prefix).is_err() {
            return;
        }
        let mut buf = [0u8; 64 * 1024];
        loop {
            match source.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => {
                    if let Err(e) = child_stdin.write_all(&buf[..n]) {
                        if e.kind() == ErrorKind::BrokenPipe {
                            break;
                        }
                        break;
                    }
                }
                Err(e) if e.kind() == ErrorKind::Interrupted => continue,
                Err(_) => break,
            }
        }
        let _ = child_stdin.flush();
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn detects_pep723_with_bom_shebang_encoding_and_blanks() {
        let mut input = Vec::new();
        input.extend_from_slice(&[0xEF, 0xBB, 0xBF]);
        input.extend_from_slice(b"#!/usr/bin/env python3\n# -*- coding: utf-8 -*-\n\n# /// script\n# dependencies = [\"rich\"]\n# ///\n");
        let res = inspect_stdin_pep723(&mut Cursor::new(input)).unwrap();
        assert_eq!(res, StdinCheck::Pep723Detected);
    }

    #[test]
    fn does_not_misdetect_pep723_in_body_or_past_lookahead() {
        let body = b"print('hello')\n# /// script\n";
        let res = inspect_stdin_pep723(&mut Cursor::new(body)).unwrap();
        assert_eq!(res, StdinCheck::Clear(body.to_vec()));

        let mut past_limit = vec![b'\n'; STDIN_LOOKAHEAD_LIMIT + 32];
        past_limit.extend_from_slice(b"# /// script\n");
        let res = inspect_stdin_pep723(&mut Cursor::new(&past_limit)).unwrap();
        match res {
            StdinCheck::Clear(buf) => assert_eq!(buf.len(), STDIN_LOOKAHEAD_LIMIT),
            StdinCheck::Pep723Detected => panic!("must not detect past lookahead limit"),
        }
    }

    #[test]
    fn preserves_bom_and_bytes_verbatim_when_clear() {
        let mut input = Vec::new();
        input.extend_from_slice(&[0xEF, 0xBB, 0xBF]);
        input.extend_from_slice(b"# -*- coding: utf-8 -*-\r\nprint('caf\xc3\xa9')\n");
        let expected = input.clone();
        let res = inspect_stdin_pep723(&mut Cursor::new(input)).unwrap();
        assert_eq!(res, StdinCheck::Clear(expected));
    }
}
