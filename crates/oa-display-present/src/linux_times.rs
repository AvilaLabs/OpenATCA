//! The kernel's times of a key press and of a flip, on one clock, for the console's measure of the
//! time from a key to the picture that shows it (OA-REG-159).

use super::*;

/// `EVIOCSCLOCKID`, `_IOW('E', 0xa0, int)`: the clock the device stamps its events with.
const EVIOCSCLOCKID: c_ulong = ioc_for(IOC_WRITE, b'E' as u32, 0xa0, 4);
const CLOCK_MONOTONIC: i32 = 1;
/// `DRM_IOCTL_GET_CAP`, and the capability that says flip times are of the monotonic clock.
const GET_CAP: c_ulong = drm_iowr(0x0c, size_of::<GetCap>());
const CAP_TIMESTAMP_MONOTONIC: u64 = 6;

#[repr(C)]
#[derive(Default)]
struct GetCap {
    capability: u64,
    value: u64,
}
const _: () = assert!(size_of::<GetCap>() == 16);

/// The time a flip-complete event carries: `tv_sec` at byte 16 and `tv_usec` at byte 20.
pub(super) fn flip_time_us(event: &[u8]) -> Result<u64, KmsError> {
    let word = |at: usize| {
        event
            .get(at..at + 4)
            .and_then(|bytes| bytes.try_into().ok())
            .map(|bytes| u64::from(u32::from_ne_bytes(bytes)))
            .ok_or(KmsError::MalformedEvent)
    };
    Ok(word(16)? * 1_000_000 + word(20)?)
}

impl EvdevInput {
    /// Has the device stamp its events with the monotonic clock, the clock of a flip complete.
    /// The kernel drops events queued under the other clock: resynchronize after the call.
    pub fn use_monotonic_clock(&mut self) -> Result<(), InputDeviceError> {
        let mut clock = CLOCK_MONOTONIC;
        // SAFETY: EVIOCSCLOCKID reads one 32-bit clock identifier from this live pointer.
        let rc = unsafe { ioctl(self.file.as_raw_fd(), EVIOCSCLOCKID, &mut clock as *mut i32) };
        if rc < 0 {
            return Err(InputDeviceError::System(
                std::io::Error::last_os_error().raw_os_error().unwrap_or(-1),
            ));
        }
        Ok(())
    }
}

impl KmsDisplay {
    /// Whether the device stamps its flip completes with the monotonic clock.
    pub fn flip_times_are_monotonic(&self) -> Result<bool, KmsError> {
        let mut cap = GetCap {
            capability: CAP_TIMESTAMP_MONOTONIC,
            value: 0,
        };
        call(self.drm.as_raw_fd(), GET_CAP, &mut cap)?;
        Ok(cap.value == 1)
    }

    /// The kernel's time of the newest flip complete since the last call, in microseconds.
    pub fn take_flip_us(&mut self) -> Option<u64> {
        self.flip_us.take()
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing)]
mod tests {
    use super::*;

    // REQ: OA-REG-159
    #[test]
    fn a_flip_time_and_a_key_time_are_read_on_one_scale() {
        let mut flip = [0u8; 32];
        flip[16..20].copy_from_slice(&90u32.to_ne_bytes());
        flip[20..24].copy_from_slice(&250_000u32.to_ne_bytes());
        let mut key = [0u8; 24];
        key[..8].copy_from_slice(&90i64.to_ne_bytes());
        key[8..16].copy_from_slice(&100_000i64.to_ne_bytes());
        key[16..18].copy_from_slice(&crate::EV_KEY.to_ne_bytes());
        key[18..20].copy_from_slice(&30u16.to_ne_bytes());
        key[20..24].copy_from_slice(&1i32.to_ne_bytes());
        let key = crate::decode_evdev_event(&key).unwrap().unwrap();
        assert_eq!(flip_time_us(&flip), Ok(90_250_000));
        assert_eq!(flip_time_us(&flip).unwrap() - key.at_us().unwrap(), 150_000);
        assert_eq!(flip_time_us(&flip[..23]), Err(KmsError::MalformedEvent));
    }

    // REQ: OA-REG-159
    #[test]
    fn the_clock_requests_are_the_kernels_and_a_refusal_is_told() {
        assert_eq!(EVIOCSCLOCKID, 0x400445a0);
        assert_eq!(GET_CAP, 0xC010640C);
        // Not an input device: the kernel refuses the request.
        let file = std::fs::File::open("/dev/null").unwrap();
        let mut input = EvdevInput {
            file,
            record: [0; 24],
            filled: 0,
            desynchronized: false,
            discarded: 0,
        };
        assert!(matches!(
            input.use_monotonic_clock(),
            Err(InputDeviceError::System(_))
        ));
    }
}
