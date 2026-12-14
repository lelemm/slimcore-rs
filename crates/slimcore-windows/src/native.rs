use slimcore_core::transport::{CHANNEL_NAME, ChannelEndpoint, OutboundMessage};
use std::{
    collections::{HashMap, VecDeque},
    ffi::c_void,
    os::windows::ffi::OsStrExt,
    path::Path,
    ptr,
    sync::{Arc, Mutex},
};
use windows::Win32::{
    Foundation::*,
    System::{
        Com::{StructuredStorage::IPropertyBag, *},
        LibraryLoader::*,
        RemoteDesktop::*,
    },
};
use windows_core::{
    BOOL, BSTR, Error, GUID, HRESULT, IUnknown, Interface, PCSTR, PCWSTR, Ref, Result, implement,
    interface, s,
};
use windows_core::{ComObject, IUnknown_Vtbl};

fn at(stage: &str, e: Error) -> Error {
    Error::new(e.code(), format!("{stage} failed ({:#010x})", e.code().0))
}
fn invalid(reason: &str) -> Error {
    Error::new(E_INVALIDARG, reason)
}

struct Apartment;
impl Drop for Apartment {
    fn drop(&mut self) {
        unsafe { CoUninitialize() }
    }
}

// Microsoft Learn /windows/win32/termserv/virtualchannelgetinstance.
// MsTeamsPluginAvd 2026.42.01.9: REA plugin-entry RVA 0x11a0 -> plugin-factory 0x3500.
// Require one object for this adapter. Never index into an unknown-size result.
type Factory = unsafe extern "system" fn(*const GUID, *mut u32, *mut *mut c_void) -> HRESULT;
unsafe fn instantiate(factory: Factory) -> Result<IWTSPlugin> {
    let mut count = 0;
    unsafe { factory(&IWTSPlugin::IID, &mut count, ptr::null_mut()) }
        .ok()
        .map_err(|e| at("VirtualChannelGetInstance(count)", e))?;
    if count != 1 {
        return Err(Error::new(
            E_UNEXPECTED,
            format!("Expected one IWTSPlugin, reported {count}"),
        ));
    }
    let mut raw = ptr::null_mut();
    unsafe { factory(&IWTSPlugin::IID, &mut count, &mut raw) }
        .ok()
        .map_err(|e| at("VirtualChannelGetInstance(instance)", e))?;
    if raw.is_null() {
        return Err(Error::new(E_POINTER, "Missing IWTSPlugin"));
    }
    let plugin = unsafe { IWTSPlugin::from_raw(raw) };
    if count != 1 {
        return Err(Error::new(E_UNEXPECTED, "IWTSPlugin count changed"));
    }
    Ok(plugin)
}

unsafe fn load(path: &Path) -> Result<IWTSPlugin> {
    let path = path.canonicalize().map_err(|e| {
        Error::new(
            HRESULT::from_win32(e.raw_os_error().unwrap_or(1) as u32),
            e.to_string(),
        )
    })?;
    let wide: Vec<_> = path.as_os_str().encode_wide().chain([0]).collect();
    let module = unsafe {
        LoadLibraryExW(
            PCWSTR(wide.as_ptr()),
            None,
            LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_SYSTEM32,
        )
    }
    .map_err(|e| at("LoadLibraryExW", e))?;
    let Some(entry) = (unsafe { GetProcAddress(module, s!("VirtualChannelGetInstance")) }) else {
        let e = Error::from_thread();
        unsafe {
            let _ = FreeLibrary(module);
        }
        return Err(at("GetProcAddress(VirtualChannelGetInstance)", e));
    };
    // Keep one loader reference per DLL for process lifetime. Terminated does
    // not establish that native background work has returned from DLL code.
    static LOADED: Mutex<Vec<usize>> = Mutex::new(Vec::new());
    let mut loaded = LOADED.lock().map_err(|_| E_FAIL)?;
    let address = module.0 as usize;
    let duplicate = loaded.contains(&address);
    if !duplicate {
        loaded.push(address)
    }
    drop(loaded);
    if duplicate {
        unsafe { FreeLibrary(module)? }
    }
    unsafe {
        instantiate(std::mem::transmute::<
            unsafe extern "system" fn() -> isize,
            Factory,
        >(entry))
    }
}

#[implement(IWTSListener)]
struct Listener;
impl IWTSListener_Impl for Listener_Impl {
    fn GetConfiguration(&self) -> Result<IPropertyBag> {
        Err(E_NOTIMPL.into())
    }
}

// tsvirtualchannels.h IWTSVirtualChannelManager. windows-rs 0.62.2 writes
// ppListener unconditionally, but the documented out parameter is optional.
#[interface("a1230205-d6a7-11d8-b9fd-000bdbd1f198")]
unsafe trait IManager: IUnknown {
    fn create_listener(
        &self,
        name: PCSTR,
        flags: u32,
        callback: *mut c_void,
        out: *mut *mut c_void,
    ) -> HRESULT;
}
enum Registration {
    Waiting,
    Registered(IWTSListenerCallback),
    Finished,
}

#[implement(IManager)]
struct Manager {
    owner: std::thread::ThreadId,
    registration: Mutex<Registration>,
}
impl IManager_Impl for Manager_Impl {
    unsafe fn create_listener(
        &self,
        name: PCSTR,
        flags: u32,
        callback: *mut c_void,
        out: *mut *mut c_void,
    ) -> HRESULT {
        if !out.is_null() {
            unsafe { out.write(ptr::null_mut()) }
        }
        if std::thread::current().id() != self.owner {
            return RPC_E_WRONG_THREAD;
        }
        if name.is_null() || callback.is_null() {
            return E_POINTER;
        }
        // Observed at plugin-init RVA 0x4120 for 2026.42.01.9.
        if flags != 0 || unsafe { name.as_bytes() } != CHANNEL_NAME.as_bytes() {
            return E_INVALIDARG;
        }
        let Some(callback) = (unsafe { IWTSListenerCallback::from_raw_borrowed(&callback) }) else {
            return E_POINTER;
        };
        let callback = callback.clone();
        let Ok(mut slot) = self.registration.lock() else {
            return E_FAIL;
        };
        if !matches!(*slot, Registration::Waiting) {
            return E_UNEXPECTED;
        }
        *slot = Registration::Registered(callback);
        drop(slot);
        if !out.is_null() {
            let listener: IWTSListener = Listener.into();
            unsafe { out.write(listener.into_raw()) }
        }
        S_OK
    }
}

// A native worker can Write or Close while the endpoint is in another
// callback. Never call back into COM while holding this lock.
#[derive(Default)]
struct Queue {
    messages: VecDeque<OutboundMessage>,
    bytes: usize,
}
const MAX_BYTES: usize = 16 * 1024 * 1024;
const MAX_MESSAGES: usize = 4096;
#[derive(Default)]
struct Pipe {
    closed: bool,
    queue: Queue,
}
#[implement(IWTSVirtualChannel)]
struct Channel(Arc<Mutex<Pipe>>, u32);
impl IWTSVirtualChannel_Impl for Channel_Impl {
    fn Write(&self, len: u32, data: *const u8, reserved: Ref<IUnknown>) -> Result<()> {
        if !reserved.is_null() {
            return Err(E_INVALIDARG.into());
        }
        if len != 0 && data.is_null() {
            return Err(E_POINTER.into());
        }
        let mut pipe = self.0.lock().map_err(|_| E_FAIL)?;
        if pipe.closed {
            return Err(RO_E_CLOSED.into());
        }
        let q = &mut pipe.queue;
        let len = len as usize;
        if len > MAX_BYTES - q.bytes || q.messages.len() >= MAX_MESSAGES {
            return Err(E_OUTOFMEMORY.into());
        }
        let payload = if len == 0 {
            vec![]
        } else {
            unsafe { std::slice::from_raw_parts(data, len) }.to_vec()
        };
        q.messages.push_back(OutboundMessage {
            channel_id: self.1,
            payload,
        });
        q.bytes += len;
        Ok(())
    }
    fn Close(&self) -> Result<()> {
        self.0.lock().map_err(|_| E_FAIL)?.closed = true;
        Ok(())
    }
}

struct Connection {
    callback: IWTSVirtualChannelCallback,
    _channel: IWTSVirtualChannel,
    pipe: Arc<Mutex<Pipe>>,
}

/// Owns one native plug-in in the calling thread's COM MTA. Poll on
/// that same thread even when idle, so asynchronous closes are delivered.
pub struct AvdEndpoint {
    channels: HashMap<u32, Connection>,
    closed: VecDeque<u32>,
    listener: Option<IWTSListenerCallback>,
    plugin: IWTSPlugin,
    _manager: IWTSVirtualChannelManager,
    connected: bool,
    terminated: bool,
    // Last field: release COM objects before balancing CoInitializeEx.
    _apartment: Apartment,
}
impl AvdEndpoint {
    /// Load, initialize, and connect the native plug-in.
    ///
    /// # Safety
    /// Supply a trusted native AVD DLL and dependency directory. The DLL
    /// must implement the documented factory and IWTS COM contracts.
    pub unsafe fn load(path: impl AsRef<Path>) -> Result<Self> {
        unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }
            .ok()
            .map_err(|e| at("CoInitializeEx(MTA)", e))?;
        let apartment = Apartment;
        let plugin = unsafe { load(path.as_ref()) }?;
        let host = ComObject::new(Manager {
            owner: std::thread::current().id(),
            registration: Mutex::new(Registration::Waiting),
        });
        let manager: IWTSVirtualChannelManager = host.cast()?;
        let init = unsafe { plugin.Initialize(&manager) };
        // Seal registration even on failure. The plug-in may hold the manager.
        // Move its callback back to our MTA thread to break any reference cycle.
        let registration = std::mem::replace(
            &mut *host.registration.lock().map_err(|_| E_FAIL)?,
            Registration::Finished,
        );
        init.map_err(|e| at("IWTSPlugin::Initialize", e))?;
        let mut endpoint = Self {
            plugin,
            _manager: manager,
            channels: HashMap::new(),
            closed: VecDeque::new(),
            listener: None,
            connected: false,
            terminated: false,
            _apartment: apartment,
        };
        let Registration::Registered(callback) = registration else {
            return Err(Error::new(
                E_FAIL,
                format!("No listener for {CHANNEL_NAME}"),
            ));
        };
        endpoint.listener = Some(callback);
        unsafe { endpoint.plugin.Connected() }.map_err(|e| at("IWTSPlugin::Connected", e))?;
        endpoint.connected = true;
        Ok(endpoint)
    }

    /// Finish every lifecycle step and report the first failure. Drop is best effort.
    pub fn shutdown(mut self) -> Result<()> {
        self.finish()
    }

    fn finish(&mut self) -> Result<()> {
        if self.terminated {
            return Ok(());
        }
        let mut result = Ok(());
        while let Some(&id) = self.channels.keys().next() {
            result = result.and(self.close(id));
        }
        if self.connected {
            result = result
                .and(unsafe { self.plugin.Disconnected(0) }.map_err(|e| at("Disconnected", e)));
        }
        self.terminated = true;
        result.and(unsafe { self.plugin.Terminated() }.map_err(|e| at("Terminated", e)))
    }

    /// A plug-in initiated close discovered by poll_outbound. Forward it to the DVC peer.
    pub fn take_closed(&mut self) -> Option<u32> {
        self.closed.pop_front()
    }
}

impl ChannelEndpoint for AvdEndpoint {
    type Error = Error;
    fn open(&mut self, id: u32) -> Result<()> {
        if self.channels.contains_key(&id) || self.closed.contains(&id) {
            return Err(invalid("Channel already in use"));
        }
        let pipe = Arc::new(Mutex::new(Pipe::default()));
        let channel: IWTSVirtualChannel = Channel(pipe.clone(), id).into();
        let mut accept = BOOL::default();
        let mut callback = None;
        let listener = self.listener.as_ref().ok_or(E_FAIL)?;
        // REA plugin-accept RVA 0x4600 creates the per-open callback.
        let result = unsafe {
            listener.OnNewChannelConnection(&channel, &BSTR::new(), &mut accept, &mut callback)
        };
        if result.is_err() || !accept.as_bool() || callback.is_none() {
            unsafe { channel.Close()? }
            result.map_err(|e| at("OnNewChannelConnection", e))?;
            if !accept.as_bool() {
                return Err(Error::new(E_ACCESSDENIED, "Channel declined"));
            }
            return Err(Error::new(E_POINTER, "Missing channel callback"));
        }
        self.channels.insert(
            id,
            Connection {
                callback: callback.ok_or(E_POINTER)?,
                _channel: channel,
                pipe,
            },
        );
        Ok(())
    }
    fn receive(&mut self, id: u32, payload: &[u8]) -> Result<()> {
        let conn = self
            .channels
            .get(&id)
            .ok_or_else(|| invalid("Unknown channel"))?;
        if conn.pipe.lock().map_err(|_| E_FAIL)?.closed {
            return Err(RO_E_CLOSED.into());
        }
        if payload.len() > u32::MAX as usize {
            return Err(invalid("Message exceeds ULONG"));
        }
        // REA on-data RVA 0x44e0 consumes the reassembled buffer and length.
        unsafe { conn.callback.OnDataReceived(payload) }.map_err(|e| at("OnDataReceived", e))
    }
    fn poll_outbound(&mut self) -> Result<Option<OutboundMessage>> {
        loop {
            let mut closing = None;
            for (&id, conn) in &self.channels {
                let mut pipe = conn.pipe.lock().map_err(|_| E_FAIL)?;
                if let Some(message) = pipe.queue.messages.pop_front() {
                    pipe.queue.bytes -= message.payload.len();
                    return Ok(Some(message));
                }
                if pipe.closed {
                    closing = Some(id);
                    break;
                }
            }
            let Some(id) = closing else { return Ok(None) };
            self.closed.push_back(id);
            self.close(id)?;
        }
    }
    fn poll_close(&mut self) -> Result<Option<u32>> {
        Ok(self.take_closed())
    }

    fn close(&mut self, id: u32) -> Result<()> {
        let conn = self
            .channels
            .remove(&id)
            .ok_or_else(|| invalid("Unknown channel"))?;
        {
            let mut pipe = conn.pipe.lock().map_err(|_| E_FAIL)?;
            pipe.closed = true;
            pipe.queue = Queue::default();
        }
        // REA on-close RVA 0x43f0 tears down the associated connection.
        unsafe { conn.callback.OnClose() }.map_err(|e| at("OnClose", e))
    }
}
impl Drop for AvdEndpoint {
    fn drop(&mut self) {
        let _ = self.finish();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writes_own_their_bytes_and_stop_at_close() -> Result<()> {
        let pipe = Arc::new(Mutex::new(Pipe::default()));
        let channel: IWTSVirtualChannel = Channel(pipe.clone(), 7).into();
        let mut bytes = [1, 2, 3];
        unsafe { channel.Write(&bytes, None)? }
        bytes.fill(0);
        let worker = pipe.clone();
        std::thread::spawn(move || {
            let writer: IWTSVirtualChannel = Channel(worker, 7).into();
            unsafe {
                writer.Write(&[], None).unwrap();
                writer.Close().unwrap();
            }
        })
        .join()
        .unwrap();
        unsafe {
            channel.Close()?;
            assert_eq!(channel.Write(&bytes, None).unwrap_err().code(), RO_E_CLOSED);
        }
        let state = pipe.lock().unwrap();
        assert_eq!(state.queue.bytes, 3);
        assert_eq!(
            state.queue.messages[0],
            OutboundMessage {
                channel_id: 7,
                payload: vec![1, 2, 3]
            }
        );
        assert_eq!(state.queue.messages.len(), 2);
        assert!(state.queue.messages[1].payload.is_empty());
        Ok(())
    }

    #[test]
    fn backpressure_and_pointer_validation() {
        let pipe = Arc::new(Mutex::new(Pipe::default()));
        let channel: IWTSVirtualChannel = Channel(pipe.clone(), 3).into();
        unsafe {
            let vtable = channel.vtable();
            assert_eq!(
                (vtable.Write)(channel.as_raw(), 1, ptr::null(), ptr::null_mut()),
                E_POINTER
            );
            for _ in 0..MAX_MESSAGES {
                channel.Write(&[], None).unwrap()
            }
            assert_eq!(channel.Write(&[], None).unwrap_err().code(), E_OUTOFMEMORY);
        }
        assert_eq!(pipe.lock().unwrap().queue.messages.len(), MAX_MESSAGES);
    }

    #[test]
    #[ignore = "requires a trusted native DLL path in SLIMCORE_AVD_DLL"]
    fn native_lifecycle() -> Result<()> {
        let path = std::env::var_os("SLIMCORE_AVD_DLL").expect("set SLIMCORE_AVD_DLL");
        let mut endpoint = unsafe { AvdEndpoint::load(path) }?;
        // Pass the actual native callback through the raw manager ABI. Exercise
        // both forms of the optional ppListener with separate registrations.
        assert_eq!(IManager::IID, IWTSVirtualChannelManager::IID);
        for want_listener in [true, false] {
            let manager: IManager = Manager {
                owner: std::thread::current().id(),
                registration: Mutex::new(Registration::Waiting),
            }
            .into();
            let callback = endpoint.listener.as_ref().unwrap().as_raw();
            let name = std::ffi::CString::new(CHANNEL_NAME).unwrap();
            let name = PCSTR(name.as_ptr().cast());
            let mut raw = ptr::null_mut::<c_void>();
            let out = if want_listener {
                &mut raw as *mut _
            } else {
                ptr::null_mut()
            };
            unsafe {
                assert_eq!(
                    manager.create_listener(name, 1, callback, out),
                    E_INVALIDARG
                );
                assert_eq!(manager.create_listener(name, 0, callback, out), S_OK);
                if want_listener {
                    assert!(!raw.is_null());
                    drop(IWTSListener::from_raw(raw));
                }
                assert_eq!(
                    manager.create_listener(name, 0, callback, ptr::null_mut()),
                    E_UNEXPECTED
                );
            }
        }
        assert!(endpoint.receive(9, &[]).is_err());
        endpoint.open(9)?;
        assert!(endpoint.open(9).is_err());
        let retained = endpoint.channels[&9]._channel.clone();
        unsafe { retained.Close()? }
        assert!(endpoint.receive(9, &[]).is_err());
        while endpoint.poll_outbound()?.is_some() {}
        assert_eq!(endpoint.take_closed(), Some(9));
        assert_eq!(endpoint.take_closed(), None);
        assert!(endpoint.close(9).is_err());
        endpoint.open(9)?;
        assert_eq!(
            unsafe { retained.Write(&[1], None) }.unwrap_err().code(),
            RO_E_CLOSED
        );
        drop(retained);
        endpoint.close(9)?;
        endpoint.shutdown()
    }
}
