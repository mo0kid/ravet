//! The Windows MIDI Services backend (`Windows.Devices.Midi2`), on Windows.
//!
//! Types come from the generated [`super::bindings`]. Activation goes through
//! windows-core: `RoGetActivationFactory` first (the copy of the API that
//! comes with Windows), then `DllGetActivationFactory` in
//! `Windows.Devices.Midi2.dll` found with `LOAD_LIBRARY_SEARCH_DEFAULT_DIRS`
//! (beside the executable, or System32), never the current directory. When
//! neither resolves, activation fails with an error and callers use WinMM.
//!
//! The `unsafe` here is of three kinds, each with its safety argument: calls
//! through generated vtables for the static methods whose generated wrappers
//! were removed (see the bindings' header), adopting the owned interface
//! pointers those calls return, and `RtlGetVersion`.
//!
//! Each connection has its own `MidiSession`. Received messages arrive on a
//! service thread, one message per event, and go through a mutex to their
//! queue: the mutex is contended only while the connection closes, never on
//! an audio thread (audio threads read the lock-free [`UmpReceiver`] or
//! [`crate::MidiReceiver`]).
use super::bindings::Windows::Devices::Midi2::{
    Enumeration::{
        IMidiEndpointDeviceInformationStatics, MidiEndpointDeviceInformation,
        MidiEndpointDeviceInformationFilters, MidiEndpointDeviceInformationSortOrder,
        MidiEndpointDevicePurpose, MidiGroupTerminalBlockDirection,
    },
    IMidiApiStatics, IMidiClockStatics, IMidiMessageReceivedEventSource, IMidiSessionStatics,
    MidiApi, MidiApiMode, MidiClock, MidiEndpointConnection, MidiMessageReceivedEventArgs,
    MidiSendMessageResults, MidiSession,
};
use super::{
    ApiMode, BACKEND_VARIABLE, BackendChoice, BlockDirection, EndpointRoles, Probe, TerminalBlock,
    WindowsMidiBackend, choose_backend, endpoint_id, endpoint_roles, port_id,
};
use crate::{
    MAXIMUM_PACKET_WORDS, MidiDeviceError, MidiPortInfo, PreparedMidiInput, PreparedUmpInput,
    UmpProtocol, UmpReceiver, UmpToMidi1, midi1_to_ump,
};
use ravet_foundation::UmpPacket;
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::time::Instant;
use windows::Foundation::TypedEventHandler;
use windows_collections::IVectorView;
use windows_core::{HSTRING, Interface, Ref};

type Handler = TypedEventHandler<IMidiMessageReceivedEventSource, MidiMessageReceivedEventArgs>;

fn backend_error(error: windows_core::Error) -> MidiDeviceError {
    MidiDeviceError::Backend(error.to_string())
}

/// `OSVERSIONINFOW`.
#[repr(C)]
struct OsVersionInfo {
    size: u32,
    major: u32,
    minor: u32,
    build: u32,
    platform: u32,
    service_pack: [u16; 128],
}

windows_core::link!("ntdll.dll" "system" fn RtlGetVersion(info: *mut OsVersionInfo) -> i32);

/// The real Windows build number (`GetVersionEx` reports Windows 8 to
/// processes without a Windows 10 manifest, and plug-in hosts choose theirs).
fn windows_build() -> u32 {
    let mut info = OsVersionInfo {
        size: std::mem::size_of::<OsVersionInfo>() as u32,
        major: 0,
        minor: 0,
        build: 0,
        platform: 0,
        service_pack: [0; 128],
    };
    // SAFETY: `info` is an OSVERSIONINFOW with its size field set, valid for
    // writes during the call; RtlGetVersion has no other preconditions.
    if unsafe { RtlGetVersion(&mut info) } == 0 {
        info.build
    } else {
        0
    }
}

/// The API's own answers: does `MidiApi` resolve, and is the service usable.
fn probe() -> Probe {
    let Ok(api) = windows_core::factory::<MidiApi, IMidiApiStatics>() else {
        return Probe::ApiMissing;
    };
    let mut available = false;
    // SAFETY: `api` is a live IMidiApiStatics from its factory, and the out
    // pointer is valid for the call (a WinRT Boolean is one byte, as `bool`).
    let ensured =
        unsafe { (api.vtable().EnsureServiceAvailable)(api.as_raw(), &mut available) }.is_ok();
    let mut mode = MidiApiMode::default();
    // SAFETY: as above; `MidiApiMode` is the enum's `#[repr(transparent)]` i32.
    let mode =
        if unsafe { (api.vtable().GetCurrentlySelectedApiMode)(api.as_raw(), &mut mode) }.is_ok() {
            ApiMode::from_raw(mode.0)
        } else {
            ApiMode::Other(-1)
        };
    if ensured && available {
        Probe::Available(mode)
    } else {
        Probe::ServiceUnavailable(mode)
    }
}

/// The backend for this process: decided on first use from the Windows build,
/// [`BACKEND_VARIABLE`] and the API ([`choose_backend`]), then kept. The API
/// mode cannot change without a restart; a service that stops later makes
/// connections fail rather than switching backends.
pub fn backend() -> WindowsMidiBackend {
    static BACKEND: OnceLock<WindowsMidiBackend> = OnceLock::new();
    *BACKEND.get_or_init(|| {
        let choice = BackendChoice::parse(std::env::var(BACKEND_VARIABLE).ok().as_deref());
        choose_backend(choice, windows_build(), probe)
    })
}

fn require_services() -> Result<(), MidiDeviceError> {
    match backend() {
        WindowsMidiBackend::Services(_) => Ok(()),
        WindowsMidiBackend::WinMm(_) => Err(MidiDeviceError::Unavailable),
    }
}

/// A Windows MIDI Services endpoint.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WindowsMidiEndpoint {
    /// Port ID: [`super::ENDPOINT_ID_PREFIX`] and the endpoint device ID.
    pub id: String,
    pub name: String,
    pub roles: EndpointRoles,
    /// A diagnostic loopback endpoint.
    pub diagnostic: bool,
}

fn terminal_blocks(info: &MidiEndpointDeviceInformation) -> Vec<TerminalBlock> {
    let Some(list) = info.GetGroupTerminalBlocks() else {
        return Vec::new();
    };
    (0..list.Size().unwrap_or(0))
        .filter_map(|index| list.GetAt(index).ok())
        .map(|block| TerminalBlock {
            direction: match block.Direction() {
                MidiGroupTerminalBlockDirection::BlockInput => BlockDirection::ToDevice,
                MidiGroupTerminalBlockDirection::BlockOutput => BlockDirection::FromDevice,
                _ => BlockDirection::Bidirectional,
            },
            first_group: block.FirstGroup().map_or(0, |group| group.Index()),
        })
        .collect()
}

fn describe(info: &MidiEndpointDeviceInformation) -> WindowsMidiEndpoint {
    WindowsMidiEndpoint {
        id: port_id(&info.EndpointDeviceId().to_string_lossy()),
        name: info.Name().to_string_lossy(),
        roles: endpoint_roles(&terminal_blocks(info)),
        diagnostic: info.EndpointPurpose() == MidiEndpointDevicePurpose::DiagnosticLoopback,
    }
}

/// The standard endpoints (native UMP and MIDI 1 byte-format devices), by
/// name; with `diagnostic`, also the service's diagnostic loopbacks. Fails
/// with [`MidiDeviceError::Unavailable`] unless [`backend`] chose Windows MIDI
/// Services.
pub fn endpoints(diagnostic: bool) -> Result<Vec<WindowsMidiEndpoint>, MidiDeviceError> {
    require_services()?;
    let statics = windows_core::factory::<
        MidiEndpointDeviceInformation,
        IMidiEndpointDeviceInformationStatics,
    >()
    .map_err(|_| MidiDeviceError::Unavailable)?;
    let mut filters = MidiEndpointDeviceInformationFilters::AllStandardEndpoints;
    if diagnostic {
        filters |= MidiEndpointDeviceInformationFilters::DiagnosticLoopback;
    }
    let mut raw = std::ptr::null_mut();
    // SAFETY: `statics` is live; FindAll3 takes the sort order and filters by
    // value and writes an owned IVectorView pointer (or null) to `raw`.
    unsafe {
        (statics.vtable().FindAll3)(
            statics.as_raw(),
            MidiEndpointDeviceInformationSortOrder::Name,
            filters,
            &mut raw,
        )
    }
    .ok()
    .map_err(backend_error)?;
    if raw.is_null() {
        return Ok(Vec::new());
    }
    // SAFETY: a non-null result of FindAll3 is an owned reference to an
    // IVectorView<MidiEndpointDeviceInformation>, adopted exactly once.
    let list = unsafe { IVectorView::<MidiEndpointDeviceInformation>::from_raw(raw) };
    let count = list.Size().map_err(backend_error)?;
    Ok((0..count)
        .filter_map(|index| list.GetAt(index).ok())
        .map(|info| describe(&info))
        .collect())
}

/// MIDI 1 port lists from Windows MIDI Services, or `None` when [`backend`]
/// chose WinMM.
pub(crate) fn ports(input: bool) -> Option<Result<Vec<MidiPortInfo>, MidiDeviceError>> {
    if !matches!(backend(), WindowsMidiBackend::Services(_)) {
        return None;
    }
    Some(endpoints(false).map(|list| {
        list.into_iter()
            .filter(|endpoint| {
                if input {
                    endpoint.roles.input
                } else {
                    endpoint.roles.output
                }
            })
            .map(|endpoint| MidiPortInfo {
                id: endpoint.id,
                name: endpoint.name,
            })
            .collect()
    }))
}

/// An open endpoint connection in its own session. Dropping it removes the
/// handler, disconnects and closes the session.
struct Endpoint {
    session: MidiSession,
    connection: MidiEndpointConnection,
    token: Option<i64>,
}

impl Endpoint {
    fn open(
        session_name: &str,
        endpoint_id: &str,
        handler: Option<&Handler>,
    ) -> Result<Self, MidiDeviceError> {
        let statics = windows_core::factory::<MidiSession, IMidiSessionStatics>()
            .map_err(|_| MidiDeviceError::Unavailable)?;
        let name = HSTRING::from(session_name);
        let mut raw = std::ptr::null_mut();
        // SAFETY: `statics` is live; Create borrows the HSTRING handle (the
        // same ABI value the generated wrappers pass) for the call and writes
        // an owned MidiSession pointer (or null) to `raw`.
        unsafe {
            (statics.vtable().Create)(statics.as_raw(), std::mem::transmute_copy(&name), &mut raw)
        }
        .ok()
        .map_err(backend_error)?;
        if raw.is_null() {
            return Err(MidiDeviceError::Unavailable);
        }
        // SAFETY: a non-null result of Create is an owned MidiSession
        // reference, adopted exactly once.
        let session = unsafe { MidiSession::from_raw(raw) };
        let Some(connection) = session.CreateEndpointConnection(&HSTRING::from(endpoint_id)) else {
            let _ = session.Close();
            return Err(MidiDeviceError::Unavailable);
        };
        let mut endpoint = Self {
            session,
            connection,
            token: None,
        };
        if let Some(handler) = handler {
            endpoint.token = Some(
                endpoint
                    .connection
                    .MessageReceived(handler)
                    .map_err(backend_error)?,
            );
        }
        if !endpoint.connection.Open() {
            return Err(MidiDeviceError::Unavailable);
        }
        Ok(endpoint)
    }
}

impl Drop for Endpoint {
    fn drop(&mut self) {
        if let Some(token) = self.token.take() {
            let _ = self.connection.RemoveMessageReceived(token);
        }
        self.session
            .DisconnectEndpointConnection(self.connection.ConnectionId());
        let _ = self.session.Close();
    }
}

/// A message handler that passes each received message's words and
/// timestamp to `deliver` with the state, while the state is present.
fn handler<S: Send + 'static>(
    state: Arc<Mutex<Option<S>>>,
    deliver: impl Fn(&mut S, &[u32], u64) + Send + 'static,
) -> Handler {
    Handler::new(
        move |_: Ref<IMidiMessageReceivedEventSource>, args: Ref<MidiMessageReceivedEventArgs>| {
            let Ok(args) = args.ok() else {
                return Ok(());
            };
            let mut words = [0u32; 4];
            let [first, second, third, fourth] = &mut words;
            let count = usize::from(args.FillWords(first, second, third, fourth)).min(4);
            if count == 0 {
                return Ok(());
            }
            let timestamp = args.Timestamp();
            let mut state = state.lock().unwrap_or_else(PoisonError::into_inner);
            if let Some(state) = state.as_mut() {
                deliver(state, &words[..count], timestamp);
            }
            Ok(())
        },
    )
}

/// `MidiClock` ticks per second (the performance counter), or 0 if unknown.
fn timestamp_frequency() -> u64 {
    static FREQUENCY: OnceLock<u64> = OnceLock::new();
    *FREQUENCY.get_or_init(|| {
        let Ok(clock) = windows_core::factory::<MidiClock, IMidiClockStatics>() else {
            return 0;
        };
        let mut frequency = 0;
        // SAFETY: `clock` is live and the out pointer is valid for the call.
        match unsafe { (clock.vtable().TimestampFrequency)(clock.as_raw(), &mut frequency) }.ok() {
            Ok(()) => frequency,
            Err(_) => 0,
        }
    })
}

/// The timestamp that asks the service to send at once.
fn send_immediately() -> u64 {
    let Ok(clock) = windows_core::factory::<MidiClock, IMidiClockStatics>() else {
        return 0;
    };
    let mut value = 0;
    // SAFETY: `clock` is live and the out pointer is valid for the call.
    match unsafe { (clock.vtable().TimestampConstantSendImmediately)(clock.as_raw(), &mut value) }
        .ok()
    {
        Ok(()) => value,
        Err(_) => 0,
    }
}

/// A Windows MIDI Services endpoint connected as UMP input. Every group is
/// read. Packets keep the endpoint's protocol: MIDI 1 devices send MIDI 1.0
/// channel voice (type 2), MIDI 2.0 devices MIDI 2.0 messages (type 4); the
/// service does not translate between them for UMP clients. Labels follow the
/// message type: types 0 to 3, which MIDI 1.0 protocol also uses, are
/// [`UmpProtocol::Midi1`], type 4 and the UMP-only types
/// [`UmpProtocol::Midi2`]. Timestamps are 0; use
/// [`UmpReceiver::pop_received`] for arrival times. Dropping it disconnects;
/// do that outside audio callbacks.
pub struct WindowsUmpInput {
    endpoint: Option<Endpoint>,
    state: Arc<Mutex<Option<PreparedUmpInput>>>,
}

impl Drop for WindowsUmpInput {
    fn drop(&mut self) {
        // Disconnect first, then drop the producer even if the service still
        // holds the handler, so the receiver sees it gone.
        self.endpoint.take();
        let producer = self
            .state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        drop(producer);
    }
}

impl WindowsUmpInput {
    /// Connect the endpoint of port `id` (from [`crate::input_ports`] or
    /// [`endpoints`]), in a session named `session_name`. Fails with
    /// [`MidiDeviceError::Unavailable`] for other port IDs, when [`backend`]
    /// chose WinMM, or when the endpoint does not open.
    pub fn connect(
        session_name: &str,
        id: &str,
        capacity: usize,
    ) -> Result<(Self, UmpReceiver), MidiDeviceError> {
        let endpoint_id = endpoint_id(id).ok_or(MidiDeviceError::Unavailable)?;
        require_services()?;
        let (producer, receiver) =
            PreparedUmpInput::new(capacity).map_err(|_| MidiDeviceError::Capacity)?;
        let state = Arc::new(Mutex::new(Some(producer)));
        let handler = handler(
            state.clone(),
            |producer: &mut PreparedUmpInput, words, _| {
                // Types MIDI 1.0 protocol also uses (utility, system, MIDI 1
                // channel voice, SysEx7) are labelled MIDI 1; MIDI 2.0
                // channel voice and the UMP-only types MIDI 2.
                let protocol = if words[0] >> 28 < 4 {
                    UmpProtocol::Midi1
                } else {
                    UmpProtocol::Midi2
                };
                let _ = producer.push_words_received(0, protocol, words, Instant::now());
            },
        );
        let endpoint = Endpoint::open(session_name, endpoint_id, Some(&handler))?;
        Ok((
            Self {
                endpoint: Some(endpoint),
                state,
            },
            receiver,
        ))
    }
}

/// An endpoint read as MIDI 1 bytes ([`UmpToMidi1`]) into a MIDI 1 queue.
pub(crate) struct Midi1Input {
    endpoint: Endpoint,
    state: Arc<Mutex<Option<(PreparedMidiInput, UmpToMidi1)>>>,
}

/// Connect `endpoint_id` for [`crate::open_input`]. Packet timestamps are the
/// service's microseconds (its performance-counter clock).
pub(crate) fn open_midi1_input(
    endpoint_id: &str,
    prepared: PreparedMidiInput,
) -> Result<Midi1Input, MidiDeviceError> {
    require_services()?;
    let frequency = timestamp_frequency();
    let state = Arc::new(Mutex::new(Some((prepared, UmpToMidi1::new()))));
    let handler = handler(
        state.clone(),
        move |(prepared, translator): &mut (PreparedMidiInput, UmpToMidi1), words, ticks| {
            let Ok(packet) = UmpPacket::from_words(words) else {
                return;
            };
            let microseconds = if frequency == 0 {
                0
            } else {
                (u128::from(ticks) * 1_000_000 / u128::from(frequency)) as u64
            };
            translator.push(packet, |bytes| {
                prepared.capture(microseconds, bytes);
            });
        },
    );
    let endpoint = Endpoint::open("RAVET input", endpoint_id, Some(&handler))?;
    Ok(Midi1Input { endpoint, state })
}

impl Midi1Input {
    /// Disconnect, then return the producer.
    pub(crate) fn close(self) -> PreparedMidiInput {
        let Self { endpoint, state } = self;
        drop(endpoint);
        let taken = state.lock().unwrap_or_else(PoisonError::into_inner).take();
        // Only `close` takes the state, and it consumes the input.
        taken.expect("the input state is taken once").0
    }
}

/// An endpoint written as MIDI 1.0 protocol UMP ([`midi1_to_ump`]) on its
/// output group ([`endpoint_roles`]).
pub(crate) struct Output {
    endpoint: Endpoint,
    group: u8,
    immediately: u64,
    maximum_words: usize,
    words: Box<[u32; MAXIMUM_PACKET_WORDS]>,
}

/// Connect `endpoint_id` for [`crate::open_output`].
pub(crate) fn open_output(endpoint_id: &str) -> Result<Output, MidiDeviceError> {
    require_services()?;
    let statics = windows_core::factory::<
        MidiEndpointDeviceInformation,
        IMidiEndpointDeviceInformationStatics,
    >()
    .map_err(|_| MidiDeviceError::Unavailable)?;
    let id = HSTRING::from(endpoint_id);
    let mut raw = std::ptr::null_mut();
    // SAFETY: `statics` is live; CreateFromEndpointDeviceId borrows the HSTRING
    // handle for the call and writes an owned pointer (or null) to `raw`.
    unsafe {
        (statics.vtable().CreateFromEndpointDeviceId)(
            statics.as_raw(),
            std::mem::transmute_copy(&id),
            &mut raw,
        )
    }
    .ok()
    .map_err(backend_error)?;
    if raw.is_null() {
        return Err(MidiDeviceError::Unavailable);
    }
    // SAFETY: a non-null result is an owned MidiEndpointDeviceInformation
    // reference, adopted exactly once.
    let info = unsafe { MidiEndpointDeviceInformation::from_raw(raw) };
    let group = endpoint_roles(&terminal_blocks(&info)).output_group;
    let endpoint = Endpoint::open("RAVET output", endpoint_id, None)?;
    let maximum_words = (endpoint
        .connection
        .GetSupportedMaxMidiWordsPerTransmission() as usize)
        .clamp(4, MAXIMUM_PACKET_WORDS);
    Ok(Output {
        endpoint,
        group,
        immediately: send_immediately(),
        maximum_words,
        words: Box::new([0; MAXIMUM_PACKET_WORDS]),
    })
}

impl Output {
    /// Send one validated MIDI 1 packet at once, whole packets per call and
    /// at most the endpoint's words per transmission.
    pub(crate) fn send(&mut self, bytes: &[u8]) -> Result<(), MidiDeviceError> {
        let count = midi1_to_ump(bytes, self.group, &mut self.words)?;
        let mut start = 0;
        while start < count {
            let mut end = start;
            while end < count {
                let size = UmpPacket::word_count(self.words[end]);
                if end > start && end + size - start > self.maximum_words {
                    break;
                }
                end += size;
            }
            let result = self.endpoint.connection.SendMultipleMessagesWordArray(
                self.immediately,
                start as u32,
                (end - start) as u32,
                &self.words[..count],
            );
            if result.0 & MidiSendMessageResults::Failed.0 != 0 {
                return Err(MidiDeviceError::Backend(format!(
                    "Windows MIDI Services send failed ({:#010x})",
                    result.0
                )));
            }
            start = end;
        }
        Ok(())
    }
}
