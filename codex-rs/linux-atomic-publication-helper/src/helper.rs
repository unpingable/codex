use crate::FailureReason;
use crate::protocol;
use crate::protocol::Handshake;
use crate::protocol::WireResponse;
use crate::protocol::WireResult;
use crate::test_control::Control;
use std::io;
use std::io::Read;
use std::io::Write;

pub(crate) fn run(mut reader: impl Read, mut writer: impl Write) -> io::Result<()> {
    if let Err(error) = codex_process_hardening::disable_process_dumping() {
        protocol::write_handshake(&mut writer, Handshake::Rejected(error.to_string()))?;
        return writer.flush();
    }
    #[cfg(target_os = "linux")]
    if let Err(error) = crate::linux::establish_required_state() {
        protocol::write_handshake(&mut writer, Handshake::Rejected(error.to_string()))?;
        return writer.flush();
    }
    let mut control = match Control::new() {
        Ok(control) => control,
        Err(error) => {
            protocol::write_handshake(&mut writer, Handshake::Rejected(error.to_string()))?;
            return writer.flush();
        }
    };
    protocol::write_handshake(&mut writer, Handshake::Ready)?;
    writer.flush()?;
    let request = match protocol::read_request(&mut reader) {
        Ok(request) => request,
        Err(error) => {
            protocol::write_response(
                &mut writer,
                WireResponse {
                    operation_id: String::new(),
                    result: WireResult::ProtocolRejected(error.to_string()),
                },
            )?;
            return writer.flush();
        }
    };
    #[cfg(target_os = "linux")]
    let result = crate::linux::publish(&request, &mut control)?;
    #[cfg(not(target_os = "linux"))]
    let result = WireResult::Unsupported(FailureReason {
        message: "atomic publication helper is Linux-only".to_string(),
        errno: None,
    });
    protocol::write_response(
        &mut writer,
        WireResponse {
            operation_id: request.operation_id,
            result,
        },
    )?;
    writer.flush()
}

pub(crate) fn failure(message: impl Into<String>, error: &io::Error) -> FailureReason {
    FailureReason {
        message: message.into(),
        errno: error.raw_os_error(),
    }
}
