//! Windows MIDI Services (the `Windows.Devices.Midi2` WinRT API): the rules
//! that choose it over WinMM and map its endpoints to ports, and, on Windows,
//! the backend itself (decision 0315).
//!
//! The rules are portable, so they are tested on every platform:
//!
//! - [`choose_backend`] asks Microsoft's three questions in order: is this
//!   Windows 11 25H2 (build [`MINIMUM_WINDOWS_BUILD`]) or later, does the API
//!   resolve, and is the service usable (`MidiApi.EnsureServiceAvailable`,
//!   which also starts it). Any "no" keeps WinMM through midir. The
//!   [`BACKEND_VARIABLE`] environment variable can force either backend.
//! - Ports from Windows MIDI Services have IDs that start with
//!   [`ENDPOINT_ID_PREFIX`] followed by the endpoint device ID, so a port ID
//!   says which backend opens it ([`endpoint_id`]).
//! - [`endpoint_roles`] lists an endpoint as an input, an output or both from
//!   its group terminal blocks, and picks the group RAVET sends on.
//!
//! On Windows, [`backend`] makes the choice once per process, and
//! [`crate::input_ports`], [`crate::output_ports`], [`crate::open_input`] and
//! [`crate::open_output`] list and open endpoints through it: MIDI 1 consumers
//! get UMP translated to and from MIDI 1 bytes ([`crate::UmpToMidi1`],
//! [`crate::midi1_to_ump`]). `WindowsUmpInput` (Windows only) connects an
//! endpoint as UMP.
//! The API is found at run time (`RoGetActivationFactory`, then
//! `Windows.Devices.Midi2.dll` beside the executable or in System32), so
//! programs still start where it is missing. This module's Windows backend and
//! its generated bindings are, with the Linux ALSA module, the crate's only
//! `unsafe` code.

#[cfg(windows)]
#[allow(unsafe_code, clippy::undocumented_unsafe_blocks, unused_qualifications)]
#[rustfmt::skip]
mod bindings;
#[cfg(windows)]
#[allow(unsafe_code)]
mod services;
#[cfg(windows)]
pub(crate) use services::{Midi1Input, Output, open_midi1_input, open_output, ports};
#[cfg(windows)]
pub use services::{WindowsMidiEndpoint, WindowsUmpInput, backend, endpoints};

/// Prefix of port IDs that name Windows MIDI Services endpoints; the endpoint
/// device ID follows it.
pub const ENDPOINT_ID_PREFIX: &str = "midisrv:";

/// First Windows build with a supported Windows MIDI Services API: Windows 11
/// 25H2. Windows 11 24H2 (26100) has an older service that does not get the
/// API, so it keeps WinMM even where a copy of the API loads.
pub const MINIMUM_WINDOWS_BUILD: u32 = 26200;

/// Environment variable that overrides the choice: `winmm` always uses WinMM
/// (for example for devices on MIDI 1 drivers in Hybrid Legacy API mode);
/// `services` skips the Windows version check (the API and the service must
/// still be present). Anything else, or unset, chooses automatically.
pub const BACKEND_VARIABLE: &str = "RAVET_WINDOWS_MIDI";

/// The endpoint device ID in a Windows MIDI Services port ID, or `None` for
/// other (midir) port IDs.
pub fn endpoint_id(port_id: &str) -> Option<&str> {
    port_id
        .strip_prefix(ENDPOINT_ID_PREFIX)
        .filter(|id| !id.is_empty())
}

/// The port ID for an endpoint device ID.
pub fn port_id(endpoint_id: &str) -> String {
    format!("{ENDPOINT_ID_PREFIX}{endpoint_id}")
}

/// What [`BACKEND_VARIABLE`] asks for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BackendChoice {
    Automatic,
    WinMm,
    Services,
}

impl BackendChoice {
    /// Parse the variable's value, ignoring case and surrounding space.
    pub fn parse(value: Option<&str>) -> Self {
        match value.map(|v| v.trim().to_ascii_lowercase()).as_deref() {
            Some("winmm") => Self::WinMm,
            Some("services") => Self::Services,
            _ => Self::Automatic,
        }
    }
}

/// The API mode the service reports (`MidiApiMode`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ApiMode {
    /// Every device is on Windows MIDI Services.
    Full,
    /// Devices on MIDI 1 drivers are reachable only through WinMM and WinRT
    /// MIDI 1; class-driver devices only through Windows MIDI Services.
    HybridLegacy,
    /// The customer chose the old MIDI stack.
    Legacy,
    /// A mode this version of RAVET does not know, or unreadable.
    Other(i32),
}

impl ApiMode {
    /// From the `MidiApiMode` value.
    pub fn from_raw(value: i32) -> Self {
        match value {
            0 => Self::Full,
            1 => Self::Legacy,
            2 => Self::HybridLegacy,
            other => Self::Other(other),
        }
    }
}

/// Answers to the second and third questions, from the API itself.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Probe {
    /// `Windows.Devices.Midi2.MidiApi` did not resolve.
    ApiMissing,
    /// The API resolved but `EnsureServiceAvailable` said no (Legacy API mode,
    /// or the service is off or failed to start).
    ServiceUnavailable(ApiMode),
    /// The service is running.
    Available(ApiMode),
}

/// Why WinMM is in use.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WinMmReason {
    /// [`BACKEND_VARIABLE`] asked for it.
    Chosen,
    /// Older than [`MINIMUM_WINDOWS_BUILD`]; the build number is given.
    UnsupportedWindows(u32),
    /// The API is not installed.
    ApiMissing,
    /// The service is not usable in this API mode.
    ServiceUnavailable(ApiMode),
    /// Not Windows.
    NotWindows,
}

/// The MIDI backend for this process.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WindowsMidiBackend {
    /// Windows MIDI Services, in this API mode.
    Services(ApiMode),
    /// WinMM through midir.
    WinMm(WinMmReason),
}

impl std::fmt::Display for WindowsMidiBackend {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Services(ApiMode::HybridLegacy) => {
                f.write_str("Windows MIDI Services (Hybrid Legacy API mode)")
            }
            Self::Services(_) => f.write_str("Windows MIDI Services"),
            Self::WinMm(WinMmReason::Chosen) => write!(f, "WinMM ({BACKEND_VARIABLE})"),
            Self::WinMm(WinMmReason::UnsupportedWindows(build)) => {
                write!(f, "WinMM (Windows build {build} is older than 25H2)")
            }
            Self::WinMm(WinMmReason::ApiMissing) => {
                f.write_str("WinMM (Windows MIDI Services API not installed)")
            }
            Self::WinMm(WinMmReason::ServiceUnavailable(ApiMode::Legacy)) => {
                f.write_str("WinMM (Legacy API mode)")
            }
            Self::WinMm(WinMmReason::ServiceUnavailable(_)) => {
                f.write_str("WinMM (MIDI service unavailable)")
            }
            Self::WinMm(WinMmReason::NotWindows) => f.write_str("not Windows"),
        }
    }
}

/// Decide the backend. `probe` runs only when the Windows version allows the
/// API (or the choice skips that check), because asking it can start the
/// MIDI service.
pub fn choose_backend(
    choice: BackendChoice,
    build: u32,
    probe: impl FnOnce() -> Probe,
) -> WindowsMidiBackend {
    match choice {
        BackendChoice::WinMm => return WindowsMidiBackend::WinMm(WinMmReason::Chosen),
        BackendChoice::Automatic if build < MINIMUM_WINDOWS_BUILD => {
            return WindowsMidiBackend::WinMm(WinMmReason::UnsupportedWindows(build));
        }
        _ => {}
    }
    match probe() {
        Probe::ApiMissing => WindowsMidiBackend::WinMm(WinMmReason::ApiMissing),
        Probe::ServiceUnavailable(mode) => {
            WindowsMidiBackend::WinMm(WinMmReason::ServiceUnavailable(mode))
        }
        Probe::Available(mode) => WindowsMidiBackend::Services(mode),
    }
}

/// Direction of a group terminal block, from the device's side
/// (`MidiGroupTerminalBlockDirection`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BlockDirection {
    Bidirectional,
    /// The block receives from the host (`BlockInput`): a RAVET output.
    ToDevice,
    /// The block sends to the host (`BlockOutput`): a RAVET input.
    FromDevice,
}

/// One group terminal block of an endpoint: its direction and first group.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TerminalBlock {
    pub direction: BlockDirection,
    /// Zero-based first group.
    pub first_group: u8,
}

/// How an endpoint appears in port lists.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EndpointRoles {
    /// Listed as a MIDI input: some block sends to the host.
    pub input: bool,
    /// Listed as a MIDI output: some block receives from the host.
    pub output: bool,
    /// The group MIDI 1 messages are sent on: the first group of the first
    /// block that receives from the host, else 0.
    pub output_group: u8,
}

/// Roles of an endpoint with these group terminal blocks. An endpoint that
/// declares none (native UMP endpoints may rely on function blocks instead)
/// is listed both ways and sent to on group 0. Input reads every group.
pub fn endpoint_roles(blocks: &[TerminalBlock]) -> EndpointRoles {
    if blocks.is_empty() {
        return EndpointRoles {
            input: true,
            output: true,
            output_group: 0,
        };
    }
    let receives = |block: &&TerminalBlock| {
        matches!(
            block.direction,
            BlockDirection::Bidirectional | BlockDirection::ToDevice
        )
    };
    EndpointRoles {
        input: blocks.iter().any(|block| {
            matches!(
                block.direction,
                BlockDirection::Bidirectional | BlockDirection::FromDevice
            )
        }),
        output: blocks.iter().any(|block| receives(&block)),
        output_group: blocks
            .iter()
            .find(receives)
            .map_or(0, |block| block.first_group.min(15)),
    }
}

/// [`backend`] where Windows MIDI Services does not exist.
#[cfg(not(windows))]
pub fn backend() -> WindowsMidiBackend {
    WindowsMidiBackend::WinMm(WinMmReason::NotWindows)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn never() -> Probe {
        panic!("the API must not be asked")
    }

    #[test]
    fn port_ids_carry_the_backend() {
        let endpoint =
            r"\\?\SWD#MIDISRV#MIDIU_DIAG_LOOPBACK_A#{e7cce071-3c03-423f-88d3-f1045d02552b}";
        let id = port_id(endpoint);
        assert!(id.starts_with("midisrv:"));
        assert_eq!(endpoint_id(&id), Some(endpoint));
        assert_eq!(endpoint_id("midisrv:"), None);
        // midir's WinMM, CoreMIDI and ALSA IDs.
        assert_eq!(endpoint_id("0"), None);
        assert_eq!(endpoint_id("128:0"), None);
    }

    #[test]
    fn choice_follows_the_variable() {
        assert_eq!(BackendChoice::parse(None), BackendChoice::Automatic);
        assert_eq!(BackendChoice::parse(Some(" WinMM ")), BackendChoice::WinMm);
        assert_eq!(
            BackendChoice::parse(Some("services")),
            BackendChoice::Services
        );
        assert_eq!(BackendChoice::parse(Some("yes")), BackendChoice::Automatic);
    }

    #[test]
    fn questions_are_asked_in_order() {
        use WindowsMidiBackend::{Services, WinMm};
        // 1: Windows 10 and Windows 11 24H2 never ask the API.
        for build in [19045, 26100, 26199] {
            assert_eq!(
                choose_backend(BackendChoice::Automatic, build, never),
                WinMm(WinMmReason::UnsupportedWindows(build))
            );
        }
        // Forced WinMM asks nothing, even on 25H2.
        assert_eq!(
            choose_backend(BackendChoice::WinMm, 26200, never),
            WinMm(WinMmReason::Chosen)
        );
        // 2 and 3 on 25H2 and later.
        assert_eq!(
            choose_backend(BackendChoice::Automatic, 26200, || Probe::ApiMissing),
            WinMm(WinMmReason::ApiMissing)
        );
        assert_eq!(
            choose_backend(BackendChoice::Automatic, 27000, || {
                Probe::ServiceUnavailable(ApiMode::Legacy)
            }),
            WinMm(WinMmReason::ServiceUnavailable(ApiMode::Legacy))
        );
        assert_eq!(
            choose_backend(BackendChoice::Automatic, 26200, || {
                Probe::Available(ApiMode::Full)
            }),
            Services(ApiMode::Full)
        );
        // `services` skips only the version check.
        assert_eq!(
            choose_backend(BackendChoice::Services, 26100, || {
                Probe::Available(ApiMode::HybridLegacy)
            }),
            Services(ApiMode::HybridLegacy)
        );
        assert_eq!(
            choose_backend(BackendChoice::Services, 26100, || Probe::ApiMissing),
            WinMm(WinMmReason::ApiMissing)
        );
        assert_eq!(ApiMode::from_raw(2), ApiMode::HybridLegacy);
        assert_eq!(ApiMode::from_raw(9), ApiMode::Other(9));
        assert_eq!(
            WinMm(WinMmReason::UnsupportedWindows(26100)).to_string(),
            "WinMM (Windows build 26100 is older than 25H2)"
        );
    }

    #[test]
    fn roles_come_from_group_terminal_blocks() {
        let block = |direction, first_group| TerminalBlock {
            direction,
            first_group,
        };
        // No blocks: both ways, group 0.
        assert_eq!(
            endpoint_roles(&[]),
            EndpointRoles {
                input: true,
                output: true,
                output_group: 0
            }
        );
        // A MIDI 1 interface with one input port (group 0) and one output
        // port (group 1).
        assert_eq!(
            endpoint_roles(&[
                block(BlockDirection::FromDevice, 0),
                block(BlockDirection::ToDevice, 1)
            ]),
            EndpointRoles {
                input: true,
                output: true,
                output_group: 1
            }
        );
        // Input-only and output-only devices.
        let input = endpoint_roles(&[block(BlockDirection::FromDevice, 0)]);
        assert!(input.input && !input.output);
        let output = endpoint_roles(&[block(BlockDirection::ToDevice, 4)]);
        assert!(!output.input && output.output);
        assert_eq!(output.output_group, 4);
        assert_eq!(
            endpoint_roles(&[block(BlockDirection::Bidirectional, 20)]).output_group,
            15
        );
    }

    #[cfg(not(windows))]
    #[test]
    fn other_platforms_report_winmm_not_windows() {
        assert_eq!(
            backend(),
            WindowsMidiBackend::WinMm(WinMmReason::NotWindows)
        );
    }
}
