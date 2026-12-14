//! Call-scoped voice processing on a viewer media worker. The viewer grants
//! access by supplying already-open devices. PIE records cannot open devices.
use super::{Downlink, FRAME, Packet, Uplink};
use crate::codecs::PacketTime;
use crate::{
    media::{MediaResult, Microphone, Speaker},
    pie::{AudioCommand, CallKey},
};
use std::time::Duration;

struct Devices {
    input: Box<dyn Microphone>,
    output: Box<dyn Speaker>,
}

pub struct CallAudio {
    duration: PacketTime,
    key: CallKey,
    devices: Option<Devices>,
    active: Option<(Uplink, Downlink)>,
    muted: bool,
    speaker_muted: bool,
}

impl CallAudio {
    pub fn new(key: CallKey, input: Box<dyn Microphone>, output: Box<dyn Speaker>) -> Self {
        Self::with_duration(key, input, output, PacketTime::Ms10)
    }

    pub fn with_duration(
        key: CallKey,
        input: Box<dyn Microphone>,
        output: Box<dyn Speaker>,
        duration: PacketTime,
    ) -> Self {
        Self {
            duration,
            key,
            devices: Some(Devices { input, output }),
            active: None,
            muted: false,
            speaker_muted: false,
        }
    }

    /// Only apply commands accepted by local call policy. Return false for
    /// unrelated calls or device-selection requests handled by the viewer.
    pub fn apply(&mut self, action: &AudioCommand) -> MediaResult<bool> {
        if self.devices.is_none() {
            return Ok(false);
        }
        match action {
            AudioCommand::Start(t) if t.call == self.key => {
                if self.active.is_none() {
                    self.active = Some((
                        Uplink::with_duration(self.duration)?,
                        Downlink::with_duration(self.duration)?,
                    ));
                }
            }
            AudioCommand::Stop(t) if t.call == self.key => {
                self.active = None;
                self.devices = None;
            }
            AudioCommand::Mute { call, mute, .. } if *call == self.key => {
                if *mute && !self.muted {
                    self.muted = true;
                    if let Some((tx, _)) = &mut self.active {
                        tx.pending.fill(0);
                        tx.encoder.reset_state()?;
                    }
                }
                self.muted = *mute;
            }
            AudioCommand::MuteSpeaker { call, mute } if *call == self.key => {
                self.speaker_muted = *mute
            }
            _ => return Ok(false),
        }
        Ok(true)
    }

    /// Drain the mic while muted so stale samples cannot build up in the backend.
    pub fn capture(
        &mut self,
        timeout: Duration,
        send: impl FnMut(Packet) -> MediaResult<()>,
    ) -> MediaResult<usize> {
        let Some((tx, _)) = &mut self.active else {
            return Ok(0);
        };
        let Some(devices) = &mut self.devices else {
            return Ok(0);
        };
        if !self.muted {
            return tx.capture(&mut *devices.input, timeout, send);
        }
        let Some(mut samples) = devices.input.read(timeout)? else {
            return Ok(0);
        };
        samples.fill(0);
        tx.encode(&samples, send)?;
        Ok(samples.len())
    }

    pub fn receive(&mut self, packet: Packet) -> MediaResult<()> {
        if let Some((_, rx)) = &mut self.active {
            rx.push(packet)?;
        }
        Ok(())
    }

    pub fn play(&mut self) -> MediaResult<()> {
        if let Some((_, rx)) = &mut self.active {
            let Some(devices) = &mut self.devices else {
                return Ok(());
            };
            if self.speaker_muted {
                rx.render()?;
                let channels = devices.output.format().channels;
                match channels {
                    1 => devices.output.write(&[0; FRAME])?,
                    2 => devices.output.write(&[0; FRAME * 2])?,
                    _ => return Err("expected mono or stereo".into()),
                }
            } else {
                rx.play(&mut *devices.output)?;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{media::AudioFormat, pie::audio_command, voice::MONO};
    use std::{cell::Cell, rc::Rc};

    struct Input;
    impl Microphone for Input {
        fn format(&self) -> AudioFormat {
            MONO
        }
        fn read(&mut self, _: Duration) -> MediaResult<Option<Vec<i16>>> {
            Ok(Some(
                (0..FRAME)
                    .map(|i| (8000.0 * (i as f32 * 0.13).sin()) as i16)
                    .collect(),
            ))
        }
    }

    struct Output(Rc<Cell<bool>>);
    impl Speaker for Output {
        fn format(&self) -> AudioFormat {
            MONO
        }
        fn write(&mut self, pcm: &[i16]) -> MediaResult<()> {
            self.0.set(pcm.iter().any(|v| v.unsigned_abs() > 100));
            Ok(())
        }
    }

    fn command(name: &str, id: u32) -> AudioCommand {
        let record = format!(
            r#"{{"contentType":"app/pie","messageName":"SlimCorePIE.CallHandlerCall{name}","args_":{{"instanceId":1,"callObjectId":{id},"mute":true}}}}"#
        );
        audio_command(record.as_bytes()).unwrap().unwrap()
    }

    #[test]
    fn local_echo_obeys_call_scope_mute_and_stop() -> MediaResult<()> {
        let audible = Rc::new(Cell::new(false));
        let mut call = CallAudio::new(
            CallKey {
                instance_id: 1,
                call_object_id: 2,
            },
            Box::new(Input),
            Box::new(Output(audible.clone())),
        );
        assert!(!call.apply(&command("StartAudio", 3))?);
        assert_eq!(call.capture(Duration::ZERO, |_| panic!())?, 0);
        assert!(call.apply(&command("StartAudio", 2))?);
        for tick in 0..14 {
            if tick == 6 {
                assert!(call.apply(&command("Mute", 2))?);
            }
            let mut packet = None;
            call.capture(Duration::ZERO, |p| {
                packet = Some(p);
                Ok(())
            })?;
            call.receive(packet.unwrap())?;
            call.play()?;
            if tick == 5 {
                assert!(audible.get());
            }
        }
        assert!(!audible.get());
        assert!(call.apply(&command("StopAudio", 2))?);
        assert!(call.devices.is_none());
        assert!(!call.apply(&command("StartAudio", 2))?);
        Ok(())
    }
}
