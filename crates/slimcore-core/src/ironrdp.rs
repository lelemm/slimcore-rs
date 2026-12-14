//! IronRDP 0.10.0 (published b13befa0db86f48f523a0b2b007e399f9811e0ec).
//! This release provides the factory and reassembled process/close hooks of
//! 0db28d5d2925fc6c4b2fbdb81d6d067d5f5a164f plus checked DVC batches.
//! Register once per RDP session. On engine wakeup, call [poll] on the
//! session thread and immediately send each returned batch via its active
//! route. Never retain an encoded batch over a DVC close or ID reuse.

use crate::transport::{CHANNEL_NAME, ChannelEndpoint};
use ironrdp_core::{AsAny, Encode, EncodeResult, WriteCursor, ensure_size};
use ironrdp_dvc::{
    DrdynvcClient, DvcClientProcessor, DvcEncode, DvcMessage, DvcMessageBatch, DvcProcessor,
    encode_dvc_messages, pdu::SoftSyncTunnelType,
};
use ironrdp_pdu::{PduResult, encode_err, pdu_other_err};
use ironrdp_svc::ChannelFlags;
use std::any::Any;

pub fn register<E>(
    client: DrdynvcClient,
    mut factory: impl FnMut() -> E + Send + 'static,
) -> DrdynvcClient
where
    E: ChannelEndpoint + Send + 'static,
    E::Error: Send + Sync + 'static,
{
    client.with_dynamic_channel_factory(CHANNEL_NAME, move || Processor(factory()))
}

/// Drain one complete message by ID. A wake for a closed channel is harmless.
/// Continue polling until None, with a fairness budget in the session loop.
pub fn poll<E>(client: &mut DrdynvcClient, channel_id: u32) -> PduResult<Option<DvcMessageBatch>>
where
    E: ChannelEndpoint + Send + 'static,
    E::Error: Send + Sync + 'static,
{
    let Some(mut channel) = client.get_dvc_by_channel_id_mut::<Processor<E>>(channel_id) else {
        return Ok(None);
    };
    let messages = channel.processor_mut().next(channel_id)?;
    if messages.is_empty() {
        return Ok(None);
    }
    let encoded = encode_dvc_messages(channel_id, messages, ChannelFlags::empty())
        .map_err(|e| encode_err!(e))?;
    DvcMessageBatch::try_new(channel_id, encoded).map(Some)
}

/// Poll a local close after draining [poll]. The returned route belongs to the
/// closed channel, so use it to send the batch immediately on that transport.
pub fn poll_close<E>(
    client: &mut DrdynvcClient,
    channel_id: u32,
) -> PduResult<Option<(DvcMessageBatch, Option<SoftSyncTunnelType>)>>
where
    E: ChannelEndpoint + Send + 'static,
    E::Error: Send + Sync + 'static,
{
    let Some(mut channel) = client.get_dvc_by_channel_id_mut::<Processor<E>>(channel_id) else {
        return Ok(None);
    };
    let Some(closed_id) = channel
        .processor_mut()
        .0
        .poll_close()
        .map_err(|e| pdu_other_err!("SlimCore local close", source: e))?
    else {
        return Ok(None);
    };
    if closed_id != channel_id {
        return Err(pdu_other_err!("incorrectly routed SlimCore close"));
    }
    Ok(client.close_channel_batch(channel_id))
}

struct Processor<E>(E);

impl<E: 'static> AsAny for Processor<E> {
    fn as_any(&self) -> &dyn Any {
        self
    }
    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
}

impl<E: ChannelEndpoint> Processor<E>
where
    E::Error: Send + Sync + 'static,
{
    fn next(&mut self, id: u32) -> PduResult<Vec<DvcMessage>> {
        let Some(message) = self
            .0
            .poll_outbound()
            .map_err(|e| pdu_other_err!("SlimCore poll", source: e))?
        else {
            return Ok(Vec::new());
        };
        if message.channel_id != id || message.payload.is_empty() {
            return Err(pdu_other_err!(
                "incorrectly routed or empty SlimCore message"
            ));
        }
        Ok(vec![Box::new(Payload(message.payload))])
    }
}

impl<E: ChannelEndpoint + Send + 'static> DvcClientProcessor for Processor<E> where
    E::Error: Send + Sync + 'static
{
}

impl<E: ChannelEndpoint + Send + 'static> DvcProcessor for Processor<E>
where
    E::Error: Send + Sync + 'static,
{
    fn channel_name(&self) -> &str {
        CHANNEL_NAME
    }

    fn start(&mut self, id: u32) -> PduResult<Vec<DvcMessage>> {
        self.0
            .open(id)
            .map_err(|e| pdu_other_err!("SlimCore open", source: e))?;
        Ok(Vec::new())
    }

    fn process(&mut self, id: u32, payload: &[u8]) -> PduResult<Vec<DvcMessage>> {
        self.0
            .receive(id, payload)
            .map_err(|e| pdu_other_err!("SlimCore receive", source: e))?;
        self.next(id)
    }

    fn close(&mut self, id: u32) {
        // IronRDP's close hook has no result and drops the processor immediately.
        let _ = self.0.close(id);
    }
}

struct Payload(Vec<u8>);
impl DvcEncode for Payload {}
impl Encode for Payload {
    fn encode(&self, dst: &mut WriteCursor<'_>) -> EncodeResult<()> {
        ensure_size!(in: dst, size: self.size());
        dst.write_slice(&self.0);
        Ok(())
    }
    fn size(&self) -> usize {
        self.0.len()
    }
    fn name(&self) -> &'static str {
        "SlimCore"
    }
}
