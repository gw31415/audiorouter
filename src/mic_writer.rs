//! HAL output for microphone-only mixes. CPAL enumerates public devices,
//! so open the paired hidden sink by UID. No intermediate audio queue.
use super::{Callback, OutputState};
use crate::direct_monitor::{address, device_id};
use objc2_core_audio::*;
use objc2_core_audio_types::{AudioBufferList, AudioTimeStamp};
use std::{
    ffi::c_void,
    ptr::NonNull,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

struct Render {
    channels: u32,
    callback: Callback<OutputState>,
    invalid: Arc<AtomicBool>,
}

unsafe extern "C-unwind" fn render(
    _: u32,
    _: NonNull<AudioTimeStamp>,
    _: NonNull<AudioBufferList>,
    _: NonNull<AudioTimeStamp>,
    mut output: NonNull<AudioBufferList>,
    _playback: NonNull<AudioTimeStamp>,
    context: *mut c_void,
) -> i32 {
    // SAFETY: HAL serializes this IOProc. Context is exclusively owned by
    // the callback from Start until Stop, and the output is valid this cycle.
    let (state, list) = unsafe { (&mut *context.cast::<Render>(), output.as_mut()) };
    let b = &mut list.mBuffers[0];
    if list.mNumberBuffers != 1
        || b.mNumberChannels != state.channels
        || b.mData.is_null()
        || !b.mDataByteSize.is_multiple_of(4 * state.channels)
    {
        state.invalid.store(true, Ordering::Release);
        return 0;
    }
    // SAFETY: the paired driver's sole stream is interleaved native Float32.
    let data = unsafe {
        std::slice::from_raw_parts_mut(b.mData.cast::<f32>(), b.mDataByteSize as usize / 4)
    };
    if crate::daemon::blocked() {
        data.fill(0.)
    } else {
        #[cfg(not(feature = "route-profile"))]
        {
            state.callback.begin().process(data)
        }
        #[cfg(feature = "route-profile")]
        {
            // SAFETY: the IOProc provides its output timestamp for this callback.
            let host = unsafe { _playback.as_ref().mHostTime };
            state.callback.begin().profiled(
                data.len() / state.channels as usize,
                super::route_profile::host_nanos(host),
                |s| s.process(data),
            )
        }
        // A panic can arrive during a long DSP block.
        if crate::daemon::blocked() {
            data.fill(0.);
        }
    }
    0
}

pub(super) struct Writer {
    device: u32,
    proc_id: AudioDeviceIOProcID,
    context: NonNull<Render>,
}
// SAFETY: moving this handle does not move the callback allocation.
// HAL owns callback access until teardown on the control thread.
unsafe impl Send for Writer {}

fn check(status: i32) -> Result<(), cpal::Error> {
    if status == 0 {
        Ok(())
    } else {
        Err(cpal::Error::with_message(
            cpal::ErrorKind::DeviceNotAvailable,
            format!("virtual microphone writer: HAL {status:#x}"),
        ))
    }
}
impl Writer {
    pub(super) fn new(
        uid: &str,
        channels: u16,
        frames: u32,
        callback: Callback<OutputState>,
        invalid: Arc<AtomicBool>,
    ) -> Result<Self, cpal::Error> {
        let device = device_id(&format!("{uid}.writer"))
            .ok_or_else(|| cpal::Error::new(cpal::ErrorKind::DeviceNotAvailable))?;
        let mut proc_id = None;
        let mut state = Box::new(Render {
            channels: channels.into(),
            callback,
            invalid,
        });
        // SAFETY: the frame count and IOProc out parameter have HAL's exact
        // types. The heap allocation is stable until DestroyIOProcID.
        unsafe {
            check(AudioObjectSetPropertyData(
                device,
                NonNull::from(&address(kAudioDevicePropertyBufferFrameSize)),
                0,
                std::ptr::null(),
                4,
                NonNull::from(&frames).cast(),
            ))?;
            check(AudioDeviceCreateIOProcID(
                device,
                Some(render),
                std::ptr::from_mut(&mut *state).cast(),
                NonNull::from(&mut proc_id),
            ))?;
        }
        Ok(Self {
            device,
            proc_id,
            context: NonNull::from(Box::leak(state)),
        })
    }
    pub(super) fn buffer_size(&self) -> Result<u32, cpal::Error> {
        let mut frames = 0u32;
        let mut size = 4;
        // SAFETY: BufferFrameSize is a UInt32.
        unsafe {
            check(AudioObjectGetPropertyData(
                self.device,
                NonNull::from(&address(kAudioDevicePropertyBufferFrameSize)),
                0,
                std::ptr::null(),
                NonNull::from(&mut size),
                NonNull::from(&mut frames).cast(),
            ))?;
        }
        Ok(frames)
    }
    pub(super) fn play(&self) -> Result<(), cpal::Error> {
        // SAFETY: proc_id belongs to this device and is live until Drop.
        unsafe { check(AudioDeviceStart(self.device, self.proc_id)) }
    }
}
impl Drop for Writer {
    fn drop(&mut self) {
        // SAFETY: only reclaim the allocation after HAL has detached the
        // callback. A failed detach must never free a live callback.
        unsafe {
            AudioDeviceStop(self.device, self.proc_id);
            if AudioDeviceDestroyIOProcID(self.device, self.proc_id) == 0 {
                drop(Box::from_raw(self.context.as_ptr()));
            }
        }
    }
}
