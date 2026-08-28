use pretty_assertions::assert_eq;
use tokio::io::AsyncWriteExt;
use tokio::io::duplex;

use super::*;

#[tokio::test]
async fn frame_round_trip() {
    let (mut writer, mut reader) = duplex(1024);
    write_frame(&mut writer, b"hello", 64).await.unwrap();
    let payload = read_frame(&mut reader, 64).await.unwrap();
    assert_eq!(payload, Some(b"hello".to_vec()));
}

#[tokio::test]
async fn read_frame_returns_none_on_clean_close() {
    let (writer, mut reader) = duplex(1024);
    drop(writer);
    let payload = read_frame(&mut reader, 64).await.unwrap();
    assert_eq!(payload, None);
}

#[tokio::test]
async fn read_frame_rejects_oversized_length_without_reading_body() {
    let (mut writer, mut reader) = duplex(1024);
    let declared = 65u32.to_be_bytes();
    writer.write_all(&declared).await.unwrap();
    let error = read_frame(&mut reader, 64).await.unwrap_err();
    assert_eq!(
        error,
        FrameError::Oversized {
            length: 65,
            max: 64
        }
    );
}

#[tokio::test]
async fn read_frame_detects_truncated_payload() {
    let (mut writer, mut reader) = duplex(1024);
    writer.write_all(&8u32.to_be_bytes()).await.unwrap();
    writer.write_all(b"abc").await.unwrap();
    drop(writer);
    let error = read_frame(&mut reader, 64).await.unwrap_err();
    assert_eq!(error, FrameError::Truncated);
}

#[tokio::test]
async fn write_frame_refuses_payload_beyond_bound() {
    let (mut writer, _reader) = duplex(1024);
    let payload = vec![0u8; 65];
    let error = write_frame(&mut writer, &payload, 64).await.unwrap_err();
    assert_eq!(
        error,
        FrameError::Oversized {
            length: 65,
            max: 64
        }
    );
}
