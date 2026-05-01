use super::runtime::*;

#[test]
fn build_subscriber_with_info_does_not_panic() {
    let _guard = build_subscriber("info");
}

#[test]
fn build_subscriber_falls_back_on_invalid_level() {
    let _guard = build_subscriber("BARK");
}
