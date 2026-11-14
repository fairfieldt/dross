//! The multi-surface window messages: AddSurface, SurfaceAdded, PresentSurface and SurfaceReleased.
use oscar_desktop::canvas::Rect;
use oscar_desktop::protocol::{MAX_PRESENT_DAMAGE, MAX_SURFACES, Message, Packet};

fn round_trip(message: Message) {
    let packet = Packet::new(7, 3, message);
    assert_eq!(Packet::decode(&packet.encode().unwrap()).unwrap(), packet);
}

#[test]
fn surface_messages_round_trip() {
    round_trip(Message::AddSurface);
    round_trip(Message::SurfaceAdded { index: 2 });
    round_trip(Message::SurfaceReleased { index: 1 });
    round_trip(Message::PresentSurface { index: 1, damage: vec![] });
    round_trip(Message::PresentSurface { index: 2, damage: vec![Rect::new(-4, 5, 6, 7), Rect::new(0, 0, 640, 400)] });
}

#[test]
fn present_surface_refuses_an_index_or_damage_out_of_range() {
    assert!(Packet::new(1, 1, Message::PresentSurface { index: MAX_SURFACES, damage: vec![] }).encode().is_err());
    let damage = vec![Rect::new(0, 0, 1, 1); MAX_PRESENT_DAMAGE + 1];
    assert!(Packet::new(1, 1, Message::PresentSurface { index: 0, damage }).encode().is_err());
    // A hand-made packet with index 3 doesn't decode either.
    let mut bytes = Packet::new(1, 1, Message::PresentSurface { index: 0, damage: vec![] }).encode().unwrap();
    let at = bytes.len() - 4;
    bytes[at..].copy_from_slice(&MAX_SURFACES.to_le_bytes());
    assert!(Packet::decode(&bytes).is_err());
}

#[test]
fn adjusted_and_understands_round_trip_and_an_unknown_kind_is_refused() {
    use oscar_desktop::protocol::Adjustment;
    round_trip(Message::Adjusted { what: Adjustment::Size, width: 1914, height: 1053 });
    round_trip(Message::Adjusted { what: Adjustment::Minimum, width: 120, height: 80 });
    round_trip(Message::Understands { features: 1 });
    let mut bytes = Packet::new(1, 1, Message::Adjusted { what: Adjustment::Size, width: 1, height: 1 }).encode().unwrap();
    let at = bytes.len() - 12;
    bytes[at..at + 4].copy_from_slice(&3u32.to_le_bytes());
    assert!(Packet::decode(&bytes).is_err());
}
