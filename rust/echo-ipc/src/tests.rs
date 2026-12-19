use super::*;
#[test]
fn private_frames_only_belong_to_staged_rows() {
    let request = Request {
        grant: Grant {
            station: Uuid::new_v4(),
            worker: Uuid::new_v4(),
            sequence: 1,
        },
        op: Operation::Withdraw,
    };
    assert!(encode(&request, direct(b"invalid")).is_err());
    let plain = encode(&request, CredentialSpans::default()).unwrap();
    let (copy, password) = decode(&plain).unwrap();
    assert!(copy.grant == request.grant);
    assert!(password.directory.is_none() && password.proxy.is_none());
    let mut payload = serde_json::to_value(&request).unwrap();
    assert!(decode(br#"{"request":1,"request":2}"#).is_err());
    assert!(
        decode(
            &serde_json::to_vec(
                &serde_json::json!({"request":payload.take(),"credential_b64":"eA=="})
            )
            .unwrap()
        )
        .is_err()
    );
}

fn staged() -> Request {
    Request {
        grant: Grant {
            station: Uuid::new_v4(),
            worker: Uuid::new_v4(),
            sequence: 2,
        },
        op: Operation::Row {
            attempt: 1,
            key: Binding {
                port: Uuid::new_v4(),
                account: Uuid::new_v4(),
                version: Uuid::new_v4(),
                proxy_credential_version: None,
                label: 42,
            },
            role: 1,
            jitter: [40, 80, 240],
            settings: serde_json::from_str(include_str!("../../../tests/direct.json")).unwrap(),
        },
    }
}

#[test]
fn staged_secrets_round_trip_without_public_projection() {
    let request = staged();
    let expected = serde_json::to_value(&request).unwrap();
    for size in [1, 2, 4095, 4096] {
        let bytes = vec![0xfe; size];
        let frame = encode(&request, direct(&bytes)).unwrap();
        let (record, copy) = decode(&frame).unwrap();
        assert_eq!(&copy.directory.unwrap()[..], &bytes);
        assert_eq!(serde_json::to_value(&record).unwrap(), expected);
    }
    assert!(encode(&request, CredentialSpans::default()).is_err());
    for size in [0, 4097] {
        assert!(encode(&request, direct(&vec![0; size])).is_err());
    }
    for bad in [
        String::new(),
        "#invalid#".to_owned(),
        STANDARD.encode([4; 4097]),
        STANDARD.encode([4; 4100]),
    ] {
        let payload = serde_json::json!({"request":expected,"credential_b64":bad});
        assert!(decode(&serde_json::to_vec(&payload).unwrap()).is_err());
    }
    let missing = serde_json::json!({"request":expected});
    assert!(decode(&serde_json::to_vec(&missing).unwrap()).is_err());
    let mut invalid = serde_json::json!({"request":expected,"credential_b64":"YQ=="});
    invalid["request"]["op"]["row"]["settings"]["proxy_host"] = "forbidden".into();
    assert!(decode(&serde_json::to_vec(&invalid).unwrap()).is_err());
}

#[test]
fn bounded_private_frame_rejects_truncated_suffix_or_overflow() {
    let mut request = staged();
    let secret = b"abc";
    let initial = encode(&request, direct(secret)).unwrap().len();
    for extra in [0, 1, 3, 100] {
        let Operation::Row { settings, .. } = &mut request.op else {
            panic!()
        };
        settings.status_message = "x".repeat(LIMIT as usize - initial + extra);
        let result = encode(&request, direct(secret));
        if extra == 0 {
            let record = result.unwrap();
            assert_eq!(record.len(), LIMIT as usize);
            assert!(decode(&record).is_ok());
        } else {
            assert!(result.is_err());
        }
    }
}

#[test]
fn proxy_secret_is_exactly_bound_and_absent_from_the_public_request() {
    let mut request = staged();
    let Operation::Row { key, settings, .. } = &mut request.op else {
        panic!()
    };
    settings.proxy = Some(ProxySettings {
        host: "127.0.0.1".into(),
        port: 8100,
    });
    key.proxy_credential_version = Some(Uuid::new_v4());
    let expected = serde_json::to_value(&request).unwrap();
    let secrets = CredentialSpans {
        directory: Some(b"local-directory"),
        proxy: Some(b"local-test-proxy"),
    };
    let frame = encode(&request, secrets).unwrap();
    let (record, decoded) = decode(&frame).unwrap();
    assert_eq!(
        decoded.directory.as_deref().map(Vec::as_slice),
        secrets.directory
    );
    assert_eq!(decoded.proxy.as_deref().map(Vec::as_slice), secrets.proxy);
    assert_eq!(serde_json::to_value(&record).unwrap(), expected);
    assert!(
        encode(
            &request,
            CredentialSpans {
                proxy: None,
                ..secrets
            }
        )
        .is_err()
    );
    let mut wire: serde_json::Value = serde_json::from_slice(&frame).unwrap();
    wire["request"]["op"]["row"]["key"]
        .as_object_mut()
        .unwrap()
        .remove("proxy_credential_version");
    assert!(decode(&serde_json::to_vec(&wire).unwrap()).is_err());
    wire["request"] = expected.clone();
    wire["request"]["op"]["row"]["settings"]
        .as_object_mut()
        .unwrap()
        .remove("proxy");
    wire.as_object_mut().unwrap().remove("proxy_credential_b64");
    assert!(decode(&serde_json::to_vec(&wire).unwrap()).is_err());
    wire["request"] = expected;
    wire["proxy_credential_b64"] = STANDARD.encode(vec![0; 4097]).into();
    assert!(decode(&serde_json::to_vec(&wire).unwrap()).is_err());
}

fn direct(bytes: &[u8]) -> CredentialSpans<'_> {
    CredentialSpans {
        directory: Some(bytes),
        proxy: None,
    }
}

#[test]
fn receive_silence_is_a_positive_backward_compatible_numeric_setting() {
    let old: Direct = serde_json::from_str(include_str!("../../../tests/direct.json")).unwrap();
    assert_eq!(old.receive_silence_timeout_ms.get(), 500);
    let mut wire = serde_json::to_value(&old).unwrap();
    assert!(wire.get("receive_silence_timeout_ms").is_none());
    wire["receive_silence_timeout_ms"] = serde_json::json!(680);
    let settings: Direct = serde_json::from_value(wire.clone()).unwrap();
    assert_eq!(settings.receive_silence_timeout_ms.get(), 680);
    assert_eq!(
        serde_json::to_value(settings).unwrap()["receive_silence_timeout_ms"],
        680
    );
    wire["receive_silence_timeout_ms"] = serde_json::json!(0);
    assert!(serde_json::from_value::<Direct>(wire).is_err());
}
