use super::*;

#[test]
fn literal_text_is_bounded_in_time_length_and_capacity() {
    assert!(Text::copy(b"", b"x", 50).is_none());
    assert!(Text::copy(&[b'a'; 65], b"x", 50).is_none());
    assert!(Text::copy(b"\xff", b"x", 50).is_none());
    assert!(Text::copy(b"a", b"", 50).is_none());
    assert!(Text::copy(b"a", b"x\n", 50).is_none());
    assert!(Text::copy(b"a", &[b'a'; 4097], 50).is_none());
    let (mut a, mut b) = pair::<u32>();
    let span = || Text::copy(&[b'a'; 64], &[b'b'; 4096], 50).unwrap();
    for _ in 0..CAPACITY {
        assert!(a.text.queue(span()));
    }
    assert!(!a.text.queue(span()));
    assert!(b.text.outgoing(50).is_none());
    assert!(b.text.outgoing(0).is_none());
    let mut text = Text::copy(b"A", b"literal *1#", 50).unwrap();
    text.represented = 123;
    assert!(a.text.queue(text));
    let mut message = b.text.outgoing(0).unwrap();
    assert_eq!(message.sender, "A");
    assert_eq!(message.body, "literal *1#");
    message.expires = 51;
    assert!(b.text.incoming(message, 0, 50).is_err());
    let message = |n| Message {
        sender: "a".into(),
        body: "b".into(),
        expires: n,
        represented: 123,
    };
    assert!(b.text.incoming(message(TTL + 1), 0, u64::MAX).is_err());
    assert!(
        b.text
            .incoming(
                Message {
                    body: "\0".into(),
                    ..message(50)
                },
                0,
                50
            )
            .is_err()
    );
    b.text.incoming(message(49), 49, 50).unwrap();
    assert!(a.text.outgoing(0).is_none());
    b.text.incoming(message(50), 49, 50).unwrap();
    assert_eq!(a.text.outgoing(49).unwrap().represented, 123);
    assert_eq!(b.latest(), None);
    for i in 1..=CAPACITY + 1 {
        a.publish(i as u32);
    }
    assert_eq!(b.latest(), Some(CAPACITY as u32));
    assert_eq!(b.latest(), Some(CAPACITY as u32));
}
