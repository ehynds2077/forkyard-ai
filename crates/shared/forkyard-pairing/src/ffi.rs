//! A pointer-free C ABI for Swift. Handles are single-use and bounded; callers
//! cancel abandoned exchanges. No allocation or Rust object crosses the ABI.
use super::*;
use std::{
    collections::HashMap,
    sync::{
        Mutex, OnceLock,
        atomic::{AtomicU64, Ordering},
    },
};

#[repr(C)]
pub struct Bytes32 {
    pub bytes: [u8; 32],
}
#[repr(C)]
pub struct Bytes33 {
    pub bytes: [u8; 33],
}
#[repr(C)]
pub struct Start {
    pub handle: u64,
    pub message: Bytes33,
}
#[repr(C)]
pub struct Finish {
    pub success: u32,
    pub key: Bytes32,
}

static EXCHANGES: OnceLock<Mutex<HashMap<u64, Exchange>>> = OnceLock::new();
static NEXT: AtomicU64 = AtomicU64::new(1);
fn exchanges() -> &'static Mutex<HashMap<u64, Exchange>> {
    EXCHANGES.get_or_init(Default::default)
}

#[unsafe(no_mangle)]
pub extern "C" fn forkyard_pairing_start(code: u32, pin: Bytes32) -> Start {
    let failed = Start {
        handle: 0,
        message: Bytes33 { bytes: [0; 33] },
    };
    if code >= 1_000_000 {
        return failed;
    }
    let Ok(mut states) = exchanges().lock() else {
        return failed;
    };
    if states.len() >= 8 {
        return failed;
    }
    let (state, message) = start(&format!("{code:06}"), &pin.bytes, true);
    let Ok(bytes) = message.try_into() else {
        return failed;
    };
    let handle = NEXT.fetch_add(1, Ordering::Relaxed);
    states.insert(handle, state);
    Start {
        handle,
        message: Bytes33 { bytes },
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn forkyard_pairing_finish(handle: u64, message: Bytes33) -> Finish {
    let failed = Finish {
        success: 0,
        key: Bytes32 { bytes: [0; 32] },
    };
    let Ok(mut states) = exchanges().lock() else {
        return failed;
    };
    let Some(state) = states.remove(&handle) else {
        return failed;
    };
    let Ok(key) = state.finish(&message.bytes) else {
        return failed;
    };
    let Ok(bytes) = key.try_into() else {
        return failed;
    };
    Finish {
        success: 1,
        key: Bytes32 { bytes },
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn forkyard_pairing_cancel(handle: u64) {
    if let Ok(mut states) = exchanges().lock() {
        states.remove(&handle);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn bridge_handles_are_single_use_and_cancelable() {
        let first = forkyard_pairing_start(12345, Bytes32 { bytes: [7; 32] });
        assert_ne!(first.handle, 0);
        let (server, message) = start("012345", &[7; 32], false);
        let key = server.finish(&first.message.bytes).unwrap();
        let result = forkyard_pairing_finish(
            first.handle,
            Bytes33 {
                bytes: message.clone().try_into().unwrap(),
            },
        );
        assert_eq!(result.success, 1);
        assert_eq!(result.key.bytes.as_slice(), key);
        assert_eq!(
            forkyard_pairing_finish(
                first.handle,
                Bytes33 {
                    bytes: message.try_into().unwrap()
                }
            )
            .success,
            0
        );
        let second = forkyard_pairing_start(1, Bytes32 { bytes: [0; 32] });
        forkyard_pairing_cancel(second.handle);
        assert_eq!(
            forkyard_pairing_finish(second.handle, Bytes33 { bytes: [0; 33] }).success,
            0
        );
    }
}
