use super::PublishCompleteFileIfAbsentRequest;
use super::protocol;
use super::protocol::Handshake;
use super::protocol::WireResponse;
use super::protocol::WireResult;
use pretty_assertions::assert_eq;
use std::io::Cursor;

#[test]
fn request_frame_round_trips_exact_bytes() {
    let request = PublishCompleteFileIfAbsentRequest {
        operation_id: "operation-17".to_string(),
        target: "/tmp/publication-target".into(),
        content: b"complete bytes".to_vec(),
    };
    let encoded = protocol::encode_request(&request).expect("request should encode");
    assert_eq!(
        protocol::read_request(&mut Cursor::new(encoded)).expect("request should decode"),
        request
    );
}

#[test]
fn protocol_round_trips_every_helper_message() {
    for handshake in [
        Handshake::Ready,
        Handshake::Rejected("unexpected privilege state".to_string()),
    ] {
        let expected = handshake.clone();
        let mut encoded = Vec::new();
        protocol::write_handshake(&mut encoded, handshake).expect("handshake should encode");
        assert_eq!(
            protocol::read_handshake(&mut Cursor::new(encoded)).expect("handshake should decode"),
            expected
        );
    }
    let responses = [
        WireResult::Applied,
        WireResult::ExpectedStateMismatch,
        WireResult::Unsupported(super::FailureReason {
            message: "unsupported".to_string(),
            errno: Some(libc::EOPNOTSUPP),
        }),
        WireResult::NoMutationFailure(super::FailureReason {
            message: "known failure".to_string(),
            errno: Some(libc::EIO),
        }),
    ];
    for result in responses {
        let response = WireResponse {
            operation_id: "operation-18".to_string(),
            result,
        };
        let expected = response.clone();
        let mut encoded = Vec::new();
        protocol::write_response(&mut encoded, response).expect("response should encode");
        assert_eq!(
            protocol::read_response(&mut Cursor::new(encoded)).expect("response should decode"),
            expected
        );
    }
}

#[test]
fn request_bounds_are_enforced_before_spawn() {
    let mut request = PublishCompleteFileIfAbsentRequest {
        operation_id: "x".to_string(),
        target: "/tmp/publication-target".into(),
        content: vec![0; super::MAX_CONTENT_LEN + 1],
    };
    assert!(protocol::encode_request(&request).is_err());
    request.content.clear();
    request.operation_id = "x".repeat(super::MAX_OPERATION_ID_LEN + 1);
    assert!(protocol::encode_request(&request).is_err());
    request.operation_id = "x".to_string();
    request.target = format!("/{}", "x".repeat(super::MAX_TARGET_LEN)).into();
    assert!(protocol::encode_request(&request).is_err());
}

#[test]
fn helper_rejects_a_second_request_before_private_state() {
    let request = PublishCompleteFileIfAbsentRequest {
        operation_id: "one-request".to_string(),
        target: "/tmp/publication-target".into(),
        content: Vec::new(),
    };
    let mut encoded = protocol::encode_request(&request).expect("request should encode");
    encoded.push(0);
    assert!(protocol::read_request(&mut Cursor::new(encoded)).is_err());
}
