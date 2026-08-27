use crate::FailureReason;
use crate::MAX_CONTENT_LEN;
use crate::MAX_OPERATION_ID_LEN;
use crate::MAX_TARGET_LEN;
use crate::PublishCompleteFileIfAbsentRequest;
use std::ffi::OsString;
use std::io;
use std::io::Cursor;
use std::io::Read;
use std::io::Write;
#[cfg(unix)]
use std::os::unix::ffi::OsStrExt;
#[cfg(unix)]
use std::os::unix::ffi::OsStringExt;
#[cfg(unix)]
use std::path::Path;
use std::path::PathBuf;

const MAX_REASON_LEN: usize = 512;
const MAX_REQUEST_FRAME: usize = MAX_CONTENT_LEN + MAX_TARGET_LEN + MAX_OPERATION_ID_LEN + 16;
const MAX_RESPONSE_FRAME: usize = MAX_OPERATION_ID_LEN + MAX_REASON_LEN + 16;

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum Handshake {
    Ready,
    Rejected(String),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum WireResult {
    Applied,
    ExpectedStateMismatch,
    Unsupported(FailureReason),
    NoMutationFailure(FailureReason),
    ProtocolRejected(String),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct WireResponse {
    pub operation_id: String,
    pub result: WireResult,
}

pub(crate) fn encode_request(request: &PublishCompleteFileIfAbsentRequest) -> io::Result<Vec<u8>> {
    let operation_id = request.operation_id.as_bytes();
    let target = path_bytes(&request.target)?;
    if operation_id.is_empty() || operation_id.len() > MAX_OPERATION_ID_LEN {
        return Err(invalid("operation identifier length is out of bounds"));
    }
    if target.is_empty() || target.len() > MAX_TARGET_LEN {
        return Err(invalid("target path length is out of bounds"));
    }
    if request.content.len() > MAX_CONTENT_LEN {
        return Err(invalid("content length is out of bounds"));
    }
    let mut payload = vec![0x10];
    put_bytes_u16(&mut payload, operation_id)?;
    put_bytes_u16(&mut payload, &target)?;
    payload.extend_from_slice(&(request.content.len() as u32).to_be_bytes());
    payload.extend_from_slice(&request.content);
    frame(payload, MAX_REQUEST_FRAME)
}

pub(crate) fn read_request(
    reader: &mut impl Read,
) -> io::Result<PublishCompleteFileIfAbsentRequest> {
    let frame = read_frame(reader, MAX_REQUEST_FRAME)?;
    let mut cursor = Cursor::new(frame.as_slice());
    expect_tag(&mut cursor, /*expected*/ 0x10)?;
    let operation_id = String::from_utf8(take_u16(&mut cursor, MAX_OPERATION_ID_LEN)?)
        .map_err(|_| invalid("operation identifier is not UTF-8"))?;
    let target = path_from_bytes(take_u16(&mut cursor, MAX_TARGET_LEN)?)?;
    let content_len = take_u32(&mut cursor)? as usize;
    if content_len > MAX_CONTENT_LEN {
        return Err(invalid("content length is out of bounds"));
    }
    let content = take(&mut cursor, content_len)?;
    finish(&cursor)?;
    let mut trailing = [0_u8; 1];
    if reader.read(&mut trailing)? != 0 {
        return Err(invalid("helper accepts exactly one request"));
    }
    if operation_id.is_empty() {
        return Err(invalid("operation identifier must not be empty"));
    }
    Ok(PublishCompleteFileIfAbsentRequest {
        operation_id,
        target,
        content,
    })
}

pub(crate) fn write_handshake(writer: &mut impl Write, handshake: Handshake) -> io::Result<()> {
    let mut payload = Vec::new();
    match handshake {
        Handshake::Ready => payload.push(0x01),
        Handshake::Rejected(reason) => {
            payload.push(0x02);
            put_bytes_u16(&mut payload, bounded_reason(reason).as_bytes())?;
        }
    }
    writer.write_all(&frame(payload, MAX_RESPONSE_FRAME)?)
}

pub(crate) fn read_handshake(reader: &mut impl Read) -> io::Result<Handshake> {
    let frame = read_frame(reader, MAX_RESPONSE_FRAME)?;
    let mut cursor = Cursor::new(frame.as_slice());
    let tag = take_u8(&mut cursor)?;
    let value = match tag {
        0x01 => Handshake::Ready,
        0x02 => Handshake::Rejected(
            String::from_utf8(take_u16(&mut cursor, MAX_REASON_LEN)?)
                .map_err(|_| invalid("handshake reason is not UTF-8"))?,
        ),
        _ => return Err(invalid("unknown handshake tag")),
    };
    finish(&cursor)?;
    Ok(value)
}

pub(crate) fn write_response(writer: &mut impl Write, response: WireResponse) -> io::Result<()> {
    let mut payload = Vec::new();
    let (tag, reason) = match response.result {
        WireResult::Applied => (
            0x20,
            FailureReason {
                message: String::new(),
                errno: None,
            },
        ),
        WireResult::ExpectedStateMismatch => (
            0x21,
            FailureReason {
                message: String::new(),
                errno: None,
            },
        ),
        WireResult::Unsupported(reason) => (0x22, reason),
        WireResult::NoMutationFailure(reason) => (0x23, reason),
        WireResult::ProtocolRejected(message) => (
            0x24,
            FailureReason {
                message,
                errno: None,
            },
        ),
    };
    payload.push(tag);
    put_bytes_u16(&mut payload, response.operation_id.as_bytes())?;
    payload.extend_from_slice(&reason.errno.unwrap_or(-1).to_be_bytes());
    put_bytes_u16(&mut payload, bounded_reason(reason.message).as_bytes())?;
    writer.write_all(&frame(payload, MAX_RESPONSE_FRAME)?)
}

pub(crate) fn read_response(reader: &mut impl Read) -> io::Result<WireResponse> {
    let frame = read_frame(reader, MAX_RESPONSE_FRAME)?;
    let mut cursor = Cursor::new(frame.as_slice());
    let tag = take_u8(&mut cursor)?;
    let operation_id = String::from_utf8(take_u16(&mut cursor, MAX_OPERATION_ID_LEN)?)
        .map_err(|_| invalid("response operation identifier is not UTF-8"))?;
    let errno = i32::from_be_bytes(take_array(&mut cursor)?);
    let message = String::from_utf8(take_u16(&mut cursor, MAX_REASON_LEN)?)
        .map_err(|_| invalid("response reason is not UTF-8"))?;
    finish(&cursor)?;
    let reason = FailureReason {
        message,
        errno: (errno != -1).then_some(errno),
    };
    let result = match tag {
        0x20 => WireResult::Applied,
        0x21 => WireResult::ExpectedStateMismatch,
        0x22 => WireResult::Unsupported(reason),
        0x23 => WireResult::NoMutationFailure(reason),
        0x24 => WireResult::ProtocolRejected(reason.message),
        _ => return Err(invalid("unknown response tag")),
    };
    Ok(WireResponse {
        operation_id,
        result,
    })
}

fn frame(payload: Vec<u8>, max: usize) -> io::Result<Vec<u8>> {
    if payload.len() > max {
        return Err(invalid("frame is oversized"));
    }
    let mut framed = Vec::with_capacity(payload.len() + 4);
    framed.extend_from_slice(&(payload.len() as u32).to_be_bytes());
    framed.extend_from_slice(&payload);
    Ok(framed)
}

fn read_frame(reader: &mut impl Read, max: usize) -> io::Result<Vec<u8>> {
    let mut len = [0_u8; 4];
    reader.read_exact(&mut len)?;
    let len = u32::from_be_bytes(len) as usize;
    if len > max {
        return Err(invalid("frame is oversized"));
    }
    let mut frame = vec![0_u8; len];
    reader.read_exact(&mut frame)?;
    Ok(frame)
}

fn put_bytes_u16(output: &mut Vec<u8>, bytes: &[u8]) -> io::Result<()> {
    let len = u16::try_from(bytes.len()).map_err(|_| invalid("field is oversized"))?;
    output.extend_from_slice(&len.to_be_bytes());
    output.extend_from_slice(bytes);
    Ok(())
}

fn take_u8(cursor: &mut Cursor<&[u8]>) -> io::Result<u8> {
    Ok(take(cursor, /*len*/ 1)?[0])
}

fn take_u32(cursor: &mut Cursor<&[u8]>) -> io::Result<u32> {
    Ok(u32::from_be_bytes(take_array(cursor)?))
}

fn take_u16(cursor: &mut Cursor<&[u8]>, max: usize) -> io::Result<Vec<u8>> {
    let len = u16::from_be_bytes(take_array(cursor)?) as usize;
    if len > max {
        return Err(invalid("field is oversized"));
    }
    take(cursor, len)
}

fn take_array<const N: usize>(cursor: &mut Cursor<&[u8]>) -> io::Result<[u8; N]> {
    take(cursor, N)?
        .try_into()
        .map_err(|_| invalid("truncated field"))
}

fn take(cursor: &mut Cursor<&[u8]>, len: usize) -> io::Result<Vec<u8>> {
    let start = cursor.position() as usize;
    let end = start
        .checked_add(len)
        .ok_or_else(|| invalid("field length overflow"))?;
    let bytes = cursor
        .get_ref()
        .get(start..end)
        .ok_or_else(|| invalid("truncated field"))?;
    cursor.set_position(end as u64);
    Ok(bytes.to_vec())
}

fn expect_tag(cursor: &mut Cursor<&[u8]>, expected: u8) -> io::Result<()> {
    if take_u8(cursor)? == expected {
        Ok(())
    } else {
        Err(invalid("unexpected message tag"))
    }
}

fn finish(cursor: &Cursor<&[u8]>) -> io::Result<()> {
    if cursor.position() as usize == cursor.get_ref().len() {
        Ok(())
    } else {
        Err(invalid("trailing bytes in frame"))
    }
}

fn bounded_reason(mut reason: String) -> String {
    if reason.len() > MAX_REASON_LEN {
        let mut boundary = MAX_REASON_LEN;
        while !reason.is_char_boundary(boundary) {
            boundary -= 1;
        }
        reason.truncate(boundary);
    }
    reason
}

#[cfg(unix)]
fn path_bytes(path: &Path) -> io::Result<Vec<u8>> {
    Ok(path.as_os_str().as_bytes().to_vec())
}

#[cfg(unix)]
fn path_from_bytes(bytes: Vec<u8>) -> io::Result<PathBuf> {
    Ok(PathBuf::from(OsString::from_vec(bytes)))
}

#[cfg(not(unix))]
fn path_bytes(_path: &std::path::Path) -> io::Result<Vec<u8>> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "Linux-only path protocol",
    ))
}

#[cfg(not(unix))]
fn path_from_bytes(_bytes: Vec<u8>) -> io::Result<PathBuf> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "Linux-only path protocol",
    ))
}

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}
