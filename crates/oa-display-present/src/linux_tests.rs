use super::*;
#[test]
fn uapi_layouts_match_linux_64_bit_abi() {
    assert_eq!(size_of::<ModeInfo>(), 68);
    assert_eq!(size_of::<CardResources>(), 64);
    assert_eq!(size_of::<Crtc>(), 104);
    assert_eq!(size_of::<Connector>(), 80);
    assert_eq!(size_of::<CreateDumb>(), 32);
    assert_eq!(size_of::<PageFlip>(), 24);
    assert_eq!(GETRESOURCES, 0xC04064A0);
    assert_eq!(GETCONNECTOR, 0xC05064A7);
    assert_eq!(EVIOCGVERSION, 0x80044501);
}
#[test]
fn explicit_device_paths_only() {
    assert!(valid_card_path("/dev/dri/card0"));
    assert!(!valid_card_path("/dev/dri/renderD128"));
    assert!(valid_tty_path("/dev/tty7"));
    assert!(!valid_tty_path("/dev/tty17"));
    assert!(!valid_tty_path("/dev/ttyS0"));
}
#[test]
fn only_kernel_generated_vt_signals_drive_lifecycle() {
    let mut info = [0u8; SIGNAL_INFO_BYTES];
    info[0..4].copy_from_slice(&(SIGUSR1 as u32).to_ne_bytes());
    info[8..12].copy_from_slice(&SI_KERNEL.to_ne_bytes());
    assert_eq!(decode_vt_signal_info(&info), Ok(SIGUSR1));
    info[8..12].copy_from_slice(&SI_USER.to_ne_bytes());
    assert_eq!(
        decode_vt_signal_info(&info),
        Err(KmsError::UnexpectedSignal(SIGUSR1))
    );
}
#[test]
fn plain_input_records_have_explicit_zero_padding() {
    let record = input_record(
        InputRecordKind::SyncReport,
        InputEvent::default(),
        crate::input_snapshot_new(),
    );
    assert_eq!(record.reserved, [0; 7]);
    assert_eq!(record.snapshot.reserved, [0; 3]);
}
