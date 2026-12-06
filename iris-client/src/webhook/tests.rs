use super::is_open_chat;

#[test]
fn open_chat_follows_room_type_or_link() {
    for (room_type, link_id, want) in [
        ("OM", "", true),
        ("od", "", true),
        ("OpenChat", "", true),
        ("", "55", true),
        ("DirectChat", "", false),
        ("MultiChat", "", false),
        ("", "", false),
        ("MultiChat", "9", true),
        ("  om ", "", true),
        ("MultiChat", "  ", false),
        ("\u{d6c4}", "", false),
    ] {
        assert_eq!(
            is_open_chat(room_type, link_id),
            want,
            "{room_type:?} {link_id:?}"
        );
    }
}
