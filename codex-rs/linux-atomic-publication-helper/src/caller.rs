use crate::FailureReason;
use crate::PublishCompleteFileIfAbsentRequest;
use crate::PublishCompleteFileIfAbsentResult;
use crate::protocol;
use crate::protocol::Handshake;
use crate::protocol::WireResult;
#[cfg(test)]
use crate::test_control::Phase;
use std::io::Write;
use std::path::Path;
use std::process::Command;
use std::process::Stdio;

pub fn publish_complete_file_if_absent(
    helper: &Path,
    request: &PublishCompleteFileIfAbsentRequest,
) -> PublishCompleteFileIfAbsentResult {
    let request_frame = match protocol::encode_request(request) {
        Ok(frame) => frame,
        Err(error) => return no_mutation(error.to_string()),
    };
    let mut child = match Command::new(helper)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()
    {
        Ok(child) => child,
        Err(error) => return no_mutation(format!("failed to start publication helper: {error}")),
    };
    let handshake = child
        .stdout
        .as_mut()
        .and_then(|stdout| protocol::read_handshake(stdout).ok());
    match handshake {
        Some(Handshake::Ready) => {}
        Some(Handshake::Rejected(reason)) => {
            let _ = child.wait();
            return no_mutation(reason);
        }
        None => {
            let _ = child.wait();
            return classify_transport_loss(LossKnowledge::BeforeRequest);
        }
    }
    let write_result = child
        .stdin
        .take()
        .ok_or_else(|| std::io::Error::other("helper stdin is unavailable"))
        .and_then(|mut stdin| stdin.write_all(&request_frame));
    if let Err(error) = write_result {
        let _ = child.wait();
        return unknown(format!("request delivery was interrupted: {error}"));
    }
    let response = child
        .stdout
        .as_mut()
        .and_then(|stdout| protocol::read_response(stdout).ok());
    let _ = child.wait();
    let Some(response) = response else {
        return classify_transport_loss(LossKnowledge::AfterRequest);
    };
    if response.operation_id != request.operation_id {
        return unknown("helper response operation identifier did not match".to_string());
    }
    match response.result {
        WireResult::Applied => PublishCompleteFileIfAbsentResult::Applied,
        WireResult::ExpectedStateMismatch => {
            PublishCompleteFileIfAbsentResult::ExpectedStateMismatch
        }
        WireResult::Unsupported(reason) => {
            PublishCompleteFileIfAbsentResult::Unsupported { reason }
        }
        WireResult::NoMutationFailure(reason) => {
            PublishCompleteFileIfAbsentResult::NoMutationFailure { reason }
        }
        WireResult::ProtocolRejected(reason) => no_mutation(reason),
    }
}

pub(crate) fn no_mutation(message: String) -> PublishCompleteFileIfAbsentResult {
    PublishCompleteFileIfAbsentResult::NoMutationFailure {
        reason: FailureReason {
            message,
            errno: None,
        },
    }
}

pub(crate) fn unknown(message: String) -> PublishCompleteFileIfAbsentResult {
    PublishCompleteFileIfAbsentResult::OutcomeUnknown {
        reason: FailureReason {
            message,
            errno: None,
        },
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum LossKnowledge {
    BeforeRequest,
    AfterRequest,
    #[cfg(test)]
    Observed(Phase),
}

pub(crate) fn classify_transport_loss(
    knowledge: LossKnowledge,
) -> PublishCompleteFileIfAbsentResult {
    match knowledge {
        LossKnowledge::BeforeRequest => {
            no_mutation("helper loss is known to precede publication".to_string())
        }
        LossKnowledge::AfterRequest => {
            unknown("helper loss may have followed publication".to_string())
        }
        #[cfg(test)]
        LossKnowledge::Observed(phase) => match phase {
            Phase::BeforePrivateCreation
            | Phase::PrivateObjectCreated
            | Phase::PartialContentWritten
            | Phase::CompleteContentWritten
            | Phase::BeforePublication => {
                no_mutation("helper loss is known to precede publication".to_string())
            }
            Phase::AfterPublication | Phase::BeforeReply => {
                unknown("helper loss may have followed publication".to_string())
            }
        },
    }
}
