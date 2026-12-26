use crate::wire;
use serde_json::Value;

#[tokio::test]
async fn python_frames() {
    let vectors: Value =
        serde_json::from_str(include_str!("../tests/vectors/v1/contracts.json")).unwrap();
    for label in ["valid", "invalid"] {
        for entry in vectors[label].as_array().unwrap() {
            let s = entry.as_str().unwrap();
            let bytes: Vec<u8> = (0..s.len())
                .step_by(2)
                .map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
                .collect();
            let msg = wire::receive(&mut &bytes[..], 1).await;
            assert_eq!(msg.is_ok(), label == "valid");
            if let Ok(v) = msg {
                let mut roundtrip = Vec::new();
                wire::send(&mut roundtrip, &v).await.unwrap();
                assert_eq!(wire::receive(&mut &roundtrip[..], 1).await.unwrap(), v);
            }
        }
    }
    assert_eq!(wire::CHUNK, 49152);
}

#[test]
fn python_task_timestamp_round_trips() {
    let input = "1797997103.9857721";
    let value: Value = serde_json::from_str(input).unwrap();
    assert_eq!(value.to_string(), input);
}
