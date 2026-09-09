use super::tests::collect_events;
use super::*;
use serde_json::json;

#[tokio::test]
async fn malformed_created_identity_cannot_be_overwritten_by_later_outcomes() {
    for response in [
        json!({}),
        json!({"id": ""}),
        json!({"id": "   "}),
        json!({"id": 7}),
        json!({"id": "x".repeat(513)}),
    ] {
        for later in [
            json!({"type": "response.failed", "response": {"error": {"code": "server_is_overloaded"}}}),
            json!({"type": "response.created", "response": {"id": "later-valid"}}),
            json!({"type": "response.completed", "response": {"id": "later-valid", "output": []}}),
        ] {
            let first = json!({"type": "response.created", "response": response});
            let stream = format!("data: {first}\n\ndata: {later}\n\n");
            let events = collect_events(&[stream.as_bytes()]).await;
            assert_eq!(events.len(), 1);
            assert!(
                matches!(&events[0], Err(ApiError::InvalidRequest { message })
                if message == "response.created has no bounded nonblank response identity")
            );
        }
    }
}
