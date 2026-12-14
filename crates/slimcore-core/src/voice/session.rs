//! One viewer-side media worker for an already negotiated SRTP audio stream.
//! The caller owns the socket, device consent, control policy and media clock.
use super::{
    call::CallAudio,
    network::{NetworkStats, RtpTransport, SrtpProtection},
};
use crate::{
    media::{MediaResult, Microphone, Speaker},
    negotiation::{CallAction, Event, HandlerAction},
    pie::{AudioCommand, CallKey},
};
use std::time::Duration;

pub struct VoiceSession {
    key: CallKey,
    stream: Option<Stream>,
}

struct Stream {
    audio: CallAudio,
    rtp: RtpTransport<SrtpProtection>,
}

impl VoiceSession {
    pub fn new(
        key: CallKey,
        mic: Box<dyn Microphone>,
        speaker: Box<dyn Speaker>,
        rtp: RtpTransport<SrtpProtection>,
    ) -> Self {
        Self {
            key,
            stream: Some(Stream {
                audio: CallAudio::with_duration(key, mic, speaker, rtp.packet_time()),
                rtp,
            }),
        }
    }

    /// Only call after the viewer approves this operation.
    pub fn apply(&mut self, command: &AudioCommand) -> MediaResult<bool> {
        let Some(stream) = &mut self.stream else {
            return Ok(false);
        };
        let applied = stream.audio.apply(command)?;
        if applied && matches!(command, AudioCommand::Stop(_)) {
            self.stream = None;
        }
        Ok(applied)
    }

    /// Release the devices and transport together on a matching terminal event.
    pub fn observe(&mut self, event: &Event) {
        match event {
            Event::Call {
                call,
                action: CallAction::Leave | CallAction::EndForAll,
            } if *call == self.key => self.stream = None,
            Event::Handler {
                instance_id,
                action: HandlerAction::Release | HandlerAction::Acquire,
            } if *instance_id == self.key.instance_id => self.stream = None,
            _ => {}
        }
    }

    pub fn capture(
        &mut self,
        timeout: Duration,
        mut send: impl FnMut(Vec<u8>) -> MediaResult<()>,
    ) -> MediaResult<usize> {
        let Some(stream) = &mut self.stream else {
            return Ok(0);
        };
        stream
            .audio
            .capture(timeout, |packet| send(stream.rtp.send(packet)?))
    }

    pub fn receive(&mut self, datagram: &[u8], arrival: Duration) -> MediaResult<()> {
        if let Some(stream) = &mut self.stream
            && let Some(packet) = stream.rtp.receive(datagram, arrival)?
        {
            stream.audio.receive(packet)?;
        }
        Ok(())
    }

    pub fn play(&mut self) -> MediaResult<()> {
        if let Some(stream) = &mut self.stream {
            stream.audio.play()?;
        }
        Ok(())
    }

    pub fn stats(&self) -> Option<NetworkStats> {
        self.stream.as_ref().map(|s| s.rtp.stats())
    }
}
