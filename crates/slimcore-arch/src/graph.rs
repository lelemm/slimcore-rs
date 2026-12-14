use pipewire::{
    self as pw, core::CoreRc, main_loop::MainLoopRc, metadata::Metadata, types::ObjectType,
};
use slimcore_core::media::*;
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    time::{Duration, Instant},
};

pub struct Graph {
    _listener: pw::core::Listener,
    pub core: CoreRc,
    main: MainLoopRc,
    pub error: Rc<RefCell<Option<String>>>,
}

impl Graph {
    pub fn connect() -> MediaResult<Self> {
        pw::init();
        let main = MainLoopRc::new(None)?;
        let core = pw::context::ContextRc::new(&main, None)?.connect_rc(None)?;
        let error = Rc::new(RefCell::new(None));
        let failure = error.clone();
        let listener = core
            .add_listener_local()
            .error(move |_, _, code, message| {
                failure.replace(Some(format!("PipeWire {code}: {message}")));
            })
            .register();
        Ok(Self {
            _listener: listener,
            core,
            main,
            error,
        })
    }

    pub fn step(&self) -> MediaResult<()> {
        let result = self
            .main
            .loop_()
            .iterate(pw::loop_::Timeout::Finite(Duration::from_millis(20)));
        if let Some(message) = self.error.take() {
            return Err(message.into());
        }
        if result < 0 {
            return Err(std::io::Error::from_raw_os_error(-result).into());
        }
        Ok(())
    }

    fn sync(&self) -> MediaResult<()> {
        let pending = self.core.sync(0)?;
        let done = Rc::new(Cell::new(false));
        let flag = done.clone();
        let _listener = self
            .core
            .add_listener_local()
            .done(move |id, seq| {
                if id == pw::core::PW_ID_CORE && seq == pending {
                    flag.set(true);
                }
            })
            .register();
        let start = Instant::now();
        while !done.get() {
            if start.elapsed() > Duration::from_secs(5) {
                return Err("PipeWire registry timeout".into());
            }
            self.step()?;
        }
        Ok(())
    }

    pub fn devices(&self) -> MediaResult<Vec<Device>> {
        let registry = self.core.get_registry()?;
        let nodes = Rc::new(RefCell::new(Vec::new()));
        let metadata = Rc::new(RefCell::new(None));
        let output = nodes.clone();
        let default = metadata.clone();
        let _listener = registry
            .add_listener_local()
            .global(move |obj| {
                let Some(props) = obj.props else { return };
                if obj.type_ == ObjectType::Metadata
                    && props.get("metadata.name") == Some("default")
                {
                    default.replace(Some(obj.to_owned()));
                }
                if obj.type_ != ObjectType::Node {
                    return;
                }
                let kind = match props.get("media.class") {
                    Some("Audio/Sink") => DeviceKind::Speaker,
                    Some("Audio/Source") => DeviceKind::Microphone,
                    Some("Video/Source") => DeviceKind::Camera,
                    _ => return,
                };
                let Some(name) = props.get("node.name") else {
                    return;
                };
                output.borrow_mut().push(Device {
                    id: name.into(),
                    label: props.get("node.description").unwrap_or(name).into(),
                    kind,
                    access: Access::Unknown,
                    is_default: false,
                });
            })
            .register();
        self.sync()?;
        if let Some(obj) = metadata.take() {
            let meta: Metadata = registry.bind(&obj)?;
            let devices = nodes.clone();
            let _properties = meta
                .add_listener_local()
                .property(move |subject, key, _, value| {
                    if subject != 0 {
                        return 0;
                    }
                    let kind = match key {
                        Some("default.audio.sink") => DeviceKind::Speaker,
                        Some("default.audio.source") => DeviceKind::Microphone,
                        Some("default.video.source") => DeviceKind::Camera,
                        _ => return 0,
                    };
                    let json =
                        value.and_then(|s| serde_json::from_str::<serde_json::Value>(s).ok());
                    let name = json.as_ref().and_then(|v| v.get("name")?.as_str());
                    for device in devices.borrow_mut().iter_mut().filter(|d| d.kind == kind) {
                        device.is_default = Some(device.id.as_str()) == name;
                    }
                    0
                })
                .register();
            self.sync()?;
        }
        Ok(nodes.take())
    }
}
