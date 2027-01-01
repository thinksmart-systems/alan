use alan_ap::{Document, ErrorCode};

#[test]
fn only_successful_writes_supply_a_document() {
    let mut doc = Document::seeded(b"abc".to_vec()).unwrap();
    assert_eq!(
        Document::seeded(b"abc".to_vec()).unwrap().finish(),
        Ok(None)
    );
    assert_eq!(doc.write(1, b"x", 3), Ok(1));
    assert_eq!(doc.written(), Some(&b"axc"[..]));
    assert_eq!(doc.finish(), Ok(Some(b"axc".to_vec())));

    let mut empty = Document::default();
    assert_eq!(empty.write(0, b"", 3), Ok(0));
    assert_eq!(empty.finish(), Ok(Some(Vec::new())));
}

#[test]
fn invalid_offsets_and_owner_rejections_permanently_fail_a_document() {
    for offset in [3, u64::MAX] {
        let mut doc = Document::default();
        assert_eq!(doc.write(2, b"x", 3), Ok(1));
        assert_eq!(doc.written(), Some(&b"\0\0x"[..]));
        assert_eq!(doc.write(offset, b"!", 3), Err(ErrorCode::BadRequest));
        assert_eq!(doc.write(0, b"new", 3), Err(ErrorCode::BadRequest));
        assert_eq!(doc.written(), None);
        assert_eq!(doc.finish(), Err(ErrorCode::BadRequest));
    }
    let mut rejected = Document::default();
    assert_eq!(rejected.write(0, b"{}", 3), Ok(2));
    rejected.fail();
    assert_eq!(rejected.write(0, b"", 3), Err(ErrorCode::BadRequest));
    assert_eq!(rejected.finish(), Err(ErrorCode::BadRequest));

    let mut doc = Document::default();
    assert_eq!(doc.append(0, b"{}", 3), Ok(2));
    assert_eq!(doc.append(0, b"x", 3), Err(ErrorCode::BadRequest));
    assert_eq!(doc.append(2, b"x", 3), Err(ErrorCode::BadRequest));
    assert_eq!(doc.finish(), Err(ErrorCode::BadRequest));
}
