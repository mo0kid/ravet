//! Product and parameter descriptions shared by every export format.
use crate::identity::{Identities, IdentityOverrides};
use crate::policy::{AutomationPolicy, BypassPolicy};
use ravet_foundation::{AudioLayout, ParameterId, ParameterRange, ParameterScale};

/// Maximum parameters per product, matching the native table limit.
pub const MAXIMUM_PARAMETERS: usize = 1024;
/// Maximum length of a parameter key, matching the LV2 symbol limit used here.
pub const MAXIMUM_KEY_BYTES: usize = 64;

/// The host-facing role of a product.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Category {
    /// Processes audio input into audio output.
    Effect,
    /// Generates audio from notes or MIDI.
    Instrument,
    /// Transforms notes or MIDI; audio is passed through or absent.
    MidiEffect,
}

/// The precision the product's processor runs at in the generic exports.
///
/// The processor must implement [`Processor<f32>`](ravet_foundation::Processor),
/// [`Processor<f64>`](ravet_foundation::Processor) or both to match; a product
/// whose processor lacks the declared precision does not compile with
/// [`export_plugin!`](crate::export_plugin). Internal precision is independent
/// of the host's buffer precision: where the two differ, the export converts
/// samples while copying them into and out of its prepared scratch (f32
/// inputs widen exactly; f64 results narrow to the nearest f32, so values
/// beyond the f32 range become infinities).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(u8)]
pub enum Precision {
    /// 32-bit float processing (the default). Hosts are offered f32 buffers only.
    #[default]
    F32 = 0,
    /// 64-bit float processing in every format. CLAP and VST3 hosts are
    /// offered f64 buffers; other formats, and hosts that keep f32 buffers,
    /// are converted at the format boundary.
    F64 = 1,
    /// The processor implements both precisions and runs at the host's: f64
    /// when a VST3 host selects 64-bit processing, f32 otherwise (CLAP, AUv2,
    /// AAX and LV2 hosts are offered f32 buffers).
    Both = 2,
}

/// Note and MIDI ports the product exposes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct NotePorts {
    pub input: bool,
    pub output: bool,
}

/// What the processor receives on its note input and may send on its note
/// output; see [decision 0302](https://github.com/mo0kid/ravet/blob/main/docs/decisions/0302-expressive-note-models.md).
///
/// The export converts the host's notes, MIDI 1, MPE and MIDI 2.0 to the
/// declared model before the processor runs, on the audio thread and without
/// allocating. [`Product::with_raw_midi`] also delivers the original messages.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(u8)]
pub enum NoteModel {
    /// MIDI 1 short messages ([`EventData::Midi`]), exactly as before 0.2.0.
    /// The default.
    ///
    /// [`EventData::Midi`]: ravet_foundation::EventData::Midi
    #[default]
    Midi1 = 0,
    /// Notes with identities ([`EventData::NoteWithId`]) and per-note
    /// expressions at f64 ([`EventData::NoteExpression`]). MPE member channels
    /// are already decoded. Channel-wide messages stay [`EventData::Midi`], or
    /// [`EventData::Ump`] when they came from MIDI 2.0.
    ///
    /// [`EventData::NoteWithId`]: ravet_foundation::EventData::NoteWithId
    /// [`EventData::NoteExpression`]: ravet_foundation::EventData::NoteExpression
    /// [`EventData::Midi`]: ravet_foundation::EventData::Midi
    /// [`EventData::Ump`]: ravet_foundation::EventData::Ump
    Expressive = 1,
    /// MIDI 2.0 channel voice messages as UMP ([`EventData::Ump`], message
    /// type 4). MIDI 1 input is translated by the MIDI 2.0 specification's
    /// default translation, so MPE stays on its member channels.
    ///
    /// [`EventData::Ump`]: ravet_foundation::EventData::Ump
    Midi2 = 2,
}

/// The MPE zones a product expects, and the pitch bend ranges it assumes until
/// the host says otherwise.
///
/// The lower zone has its master on channel 1 (zero-based 0) and members from
/// channel 2 upwards; the upper zone has its master on channel 16 and members
/// from channel 15 downwards. A host's MPE configuration message (RPN 6 on a
/// master channel) and bend range messages (RPN 0) replace these values for
/// the instance until it is reset.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MpeZones {
    /// Member channels of the lower zone, 0 (no zone) to 15.
    pub lower_members: u8,
    /// Member channels of the upper zone, 0 (no zone) to 15.
    pub upper_members: u8,
    /// Member channel pitch bend range in semitones, 0 to 96. MPE's default is 48.
    /// It is also the per-note pitch bend range assumed for MIDI 2.0 until the
    /// host sends RPN 00/07, which the specification gives no default.
    pub member_bend_range: u8,
    /// Master channel pitch bend range in semitones, 0 to 96. MPE's default is 2.
    pub master_bend_range: u8,
}

impl MpeZones {
    /// No zones: notes and pitch bend are read as ordinary MIDI until a host
    /// configures a zone.
    pub const NONE: Self = Self {
        lower_members: 0,
        upper_members: 0,
        member_bend_range: 48,
        master_bend_range: 2,
    };
    /// A lower zone with all fifteen member channels, the usual MPE controller setup.
    pub const LOWER: Self = Self {
        lower_members: 15,
        ..Self::NONE
    };
    /// Whether the zones fit the sixteen channels: both together use at most
    /// fourteen member channels, and the ranges are at most 96 semitones.
    pub const fn is_valid(self) -> bool {
        let both = self.lower_members > 0 && self.upper_members > 0;
        self.lower_members <= 15
            && self.upper_members <= 15
            && (!both || self.lower_members + self.upper_members <= 14)
            && self.member_bend_range <= 96
            && self.master_bend_range <= 96
    }
}

impl Default for MpeZones {
    fn default() -> Self {
        Self::NONE
    }
}

/// How a parameter behaves for hosts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ParameterRole {
    /// An ordinary parameter.
    Normal,
    /// The host bypass control: a toggle where 1 means bypassed.
    Bypass,
}

/// One parameter, identified permanently by its key.
///
/// The key is a stable identifier of up to 64 bytes: an ASCII letter or
/// underscore followed by letters, digits or underscores. Formats use it as the
/// LV2 symbol and the editor protocol address. The numeric host ID is either
/// supplied with [`Parameter::with_id`], to keep sessions from an earlier
/// product loading, or derived from the key by [`derive_parameter_id`]. It never
/// depends on declaration order.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Parameter<'a> {
    key: &'a str,
    id: Option<ParameterId>,
    name: &'a str,
    unit: &'a str,
    range: ParameterRange,
    default: f32,
    role: ParameterRole,
    automatable: bool,
    hidden: bool,
    read_only: bool,
    value_names: &'a [&'a str],
    display_range: Option<(f32, f32)>,
    processor_editable: bool,
}

/// Most names in [`Parameter::with_value_names`].
pub const MAXIMUM_VALUE_NAMES: usize = 256;
/// Most bytes in one value name.
pub const MAXIMUM_VALUE_NAME_BYTES: usize = 64;

const fn range(
    minimum: f32,
    maximum: f32,
    scale: ParameterScale,
    steps: Option<u16>,
) -> ParameterRange {
    match ParameterRange::new(minimum, maximum, scale, steps) {
        Ok(range) => range,
        Err(_) => panic!("invalid parameter range"),
    }
}

impl<'a> Parameter<'a> {
    /// A parameter over an explicit range. Validation happens in [`Product::resolve`].
    pub const fn new(key: &'a str, name: &'a str, range: ParameterRange, default: f32) -> Self {
        Self {
            key,
            id: None,
            name,
            unit: "",
            range,
            default,
            role: ParameterRole::Normal,
            automatable: true,
            hidden: false,
            read_only: false,
            value_names: &[],
            display_range: None,
            processor_editable: false,
        }
    }
    /// A continuous linear parameter.
    ///
    /// # Panics
    /// If the range is invalid (nonfinite, or minimum not below maximum). In a
    /// `const` product description, as recommended, this is a compile error
    /// rather than a run-time panic.
    pub const fn linear(
        key: &'a str,
        name: &'a str,
        minimum: f32,
        maximum: f32,
        default: f32,
    ) -> Self {
        Self::new(
            key,
            name,
            range(minimum, maximum, ParameterScale::Linear, None),
            default,
        )
    }
    /// A continuous logarithmic parameter with strictly positive bounds.
    ///
    /// # Panics
    /// If the range is invalid; a compile error in a `const` description.
    pub const fn logarithmic(
        key: &'a str,
        name: &'a str,
        minimum: f32,
        maximum: f32,
        default: f32,
    ) -> Self {
        Self::new(
            key,
            name,
            range(minimum, maximum, ParameterScale::Logarithmic, None),
            default,
        )
    }
    /// A stepped parameter with `steps + 1` equally spaced values.
    ///
    /// # Panics
    /// If the range or step count is invalid; a compile error in a `const`
    /// description.
    pub const fn stepped(
        key: &'a str,
        name: &'a str,
        minimum: f32,
        maximum: f32,
        steps: u16,
        default: f32,
    ) -> Self {
        Self::new(
            key,
            name,
            range(minimum, maximum, ParameterScale::Linear, Some(steps)),
            default,
        )
    }
    /// An on/off parameter with values 0 and 1.
    pub const fn toggle(key: &'a str, name: &'a str, default: bool) -> Self {
        Self::stepped(key, name, 0.0, 1.0, 1, if default { 1.0 } else { 0.0 })
    }
    /// The host bypass toggle, off by default.
    pub const fn bypass(key: &'a str, name: &'a str) -> Self {
        let mut parameter = Self::toggle(key, name, false);
        parameter.role = ParameterRole::Bypass;
        parameter
    }
    /// Use an explicit permanent host ID instead of the derived one.
    pub const fn with_id(mut self, id: u32) -> Self {
        self.id = Some(ParameterId(id));
        self
    }
    /// Display unit, for example "dB".
    pub const fn with_unit(mut self, unit: &'a str) -> Self {
        self.unit = unit;
        self
    }
    /// Hosts may not record automation for this parameter.
    pub const fn not_automatable(mut self) -> Self {
        self.automatable = false;
        self
    }
    /// Hidden from host-generated parameter lists.
    pub const fn hidden(mut self) -> Self {
        self.hidden = true;
        self
    }
    /// Written by the processor only, for example a meter or status value.
    /// The processor sets it with an output event (see
    /// [`set_parameter`](crate::set_parameter)); hosts show the value but
    /// cannot change it.
    pub const fn read_only(mut self) -> Self {
        self.read_only = true;
        self.automatable = false;
        self
    }
    /// Name every value of a stepped parameter, lowest first: hosts show and
    /// list these names instead of numbers, and accept them as typed text.
    ///
    /// The parameter must have integer steps (an integral minimum and
    /// `maximum - minimum == steps`), and there must be one name per value
    /// (at most [`MAXIMUM_VALUE_NAMES`]). Names are nonblank, at most
    /// [`MAXIMUM_VALUE_NAME_BYTES`] bytes, without control characters and
    /// distinct ignoring case; the unit is not shown after them. Not for the
    /// bypass parameter, and not together with
    /// [`with_display_range`](Self::with_display_range). Checked by
    /// [`Product::resolve`].
    ///
    /// ```
    /// use ravet_plugin::Parameter;
    /// const WAVEFORM: Parameter = Parameter::toggle("waveform", "Waveform", false)
    ///     .with_value_names(&["Saw", "Square"]);
    /// const SYNC: Parameter = Parameter::stepped("sync", "Sync", 0.0, 2.0, 2, 0.0)
    ///     .with_value_names(&["Internal", "Host", "MIDI clock"]);
    /// # let _ = (WAVEFORM, SYNC);
    /// ```
    pub const fn with_value_names(mut self, names: &'a [&'a str]) -> Self {
        self.value_names = names;
        self
    }
    /// Show values on another scale: the parameter's range maps linearly onto
    /// `minimum..=maximum` for display and typed text, while the processor,
    /// state and automation keep the plain values. A 0 to 1 knob declared with
    /// `with_display_range(0.0, 10.0)` shows 0.5 as `5.00`, and typing `7`
    /// sets 0.7.
    ///
    /// Both bounds are finite and different (`minimum` may exceed `maximum`
    /// to reverse the scale). Not for the bypass parameter or parameters with
    /// [`with_value_names`](Self::with_value_names). Checked by
    /// [`Product::resolve`].
    pub const fn with_display_range(mut self, minimum: f32, maximum: f32) -> Self {
        self.display_range = Some((minimum, maximum));
        self
    }
    /// The processor may change this parameter itself, besides the host and
    /// the editor: for example a run button that a sequencer stops. The
    /// processor reports the new value with an output event (see
    /// [`set_parameter`](crate::set_parameter)); every export writes it to
    /// the parameter cache, so state and the editor follow, and reports it to
    /// the host as a complete edit gesture ([decision 0312]). Not allowed on
    /// the bypass parameter.
    ///
    /// [decision 0312]: https://github.com/mo0kid/ravet/blob/main/docs/decisions/0312-processor-parameter-output.md
    pub const fn processor_editable(mut self) -> Self {
        self.processor_editable = true;
        self
    }
    pub fn key(&self) -> &'a str {
        self.key
    }
    pub fn name(&self) -> &'a str {
        self.name
    }
    pub fn unit(&self) -> &'a str {
        self.unit
    }
    pub fn range(&self) -> ParameterRange {
        self.range
    }
    pub fn default(&self) -> f32 {
        self.default
    }
    pub fn role(&self) -> ParameterRole {
        self.role
    }
    pub fn is_automatable(&self) -> bool {
        self.automatable
    }
    pub fn is_hidden(&self) -> bool {
        self.hidden
    }
    pub fn is_read_only(&self) -> bool {
        self.read_only
    }
    /// The names of the parameter's values, lowest first; empty when the
    /// values show as numbers. See [`Parameter::with_value_names`].
    pub fn value_names(&self) -> &'a [&'a str] {
        self.value_names
    }
    /// The display range, if any. See [`Parameter::with_display_range`].
    pub fn display_range(&self) -> Option<(f32, f32)> {
        self.display_range
    }
    /// Whether the value names or display range are valid for this parameter.
    fn value_labels_are_valid(&self) -> bool {
        let range = self.range;
        let names = self.value_names;
        if !names.is_empty() {
            let integral = range.intervals().is_some_and(|steps| {
                range.minimum().fract() == 0.0
                    && range.maximum() - range.minimum() == f32::from(steps)
                    && usize::from(steps) + 1 == names.len()
            });
            if !integral
                || names.len() > MAXIMUM_VALUE_NAMES
                || self.role == ParameterRole::Bypass
                || self.display_range.is_some()
            {
                return false;
            }
            for (index, name) in names.iter().enumerate() {
                if name.trim().is_empty()
                    || name.len() > MAXIMUM_VALUE_NAME_BYTES
                    || name.chars().any(char::is_control)
                    || names[..index]
                        .iter()
                        .any(|other| other.to_lowercase() == name.to_lowercase())
                {
                    return false;
                }
            }
        }
        if let Some((minimum, maximum)) = self.display_range
            && (!minimum.is_finite()
                || !maximum.is_finite()
                || minimum == maximum
                || self.role == ParameterRole::Bypass)
        {
            return false;
        }
        true
    }
    /// Whether the processor may change this parameter
    /// ([`processor_editable`](Self::processor_editable)).
    pub fn is_processor_editable(&self) -> bool {
        self.processor_editable
    }
    /// Whether the processor may set this parameter's value: read-only and
    /// processor-editable parameters.
    pub fn is_processor_output(&self) -> bool {
        self.read_only || self.processor_editable
    }
    /// The explicit ID, if one was supplied.
    pub fn explicit_id(&self) -> Option<ParameterId> {
        self.id
    }
    /// The host ID: explicit, or derived from the key.
    pub fn id(&self) -> ParameterId {
        self.id.unwrap_or_else(|| derive_parameter_id(self.key))
    }
}

/// Derive a parameter ID from its key: 32-bit FNV-1a with the top bit cleared,
/// so every format can represent it. This derivation never changes.
pub fn derive_parameter_id(key: &str) -> ParameterId {
    let mut hash: u32 = 0x811c_9dc5;
    for byte in key.bytes() {
        hash ^= u32::from(byte);
        hash = hash.wrapping_mul(0x0100_0193);
    }
    ParameterId(hash & 0x7fff_ffff)
}

/// Format and version of the saved state, see [`crate::state`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StateFormat {
    /// Eight bytes identifying the product's state; never reused by another product.
    pub tag: [u8; 8],
    /// Current product state version, starting at 1. Increase it when the
    /// meaning of saved values or extra data changes.
    pub version: u32,
}

/// Everything formats need to describe one plug-in.
///
/// Build it with [`Product::new`] and the `with_*` methods, usually as a
/// `const`, then call [`Product::resolve`] to validate it.
#[derive(Clone, Copy, Debug)]
pub struct Product<'a> {
    name: &'a str,
    vendor: &'a str,
    version: &'a str,
    plugin_id: &'a str,
    url: &'a str,
    category: Category,
    layouts: &'a [AudioLayout],
    auxiliary_buses: &'a [AuxiliaryBus<'a>],
    notes: NotePorts,
    note_model: NoteModel,
    raw_midi: bool,
    sysex: bool,
    mpe: MpeZones,
    precision: Precision,
    parameters: &'a [Parameter<'a>],
    state: StateFormat,
    identities: IdentityOverrides<'a>,
    editor: Option<Editor<'a>>,
    editor_assets: &'a [EditorAsset<'a>],
    automation: AutomationPolicy,
    bypass: BypassPolicy,
    maximum_latency: u32,
    presets: &'a [crate::Preset<'a>],
}

/// Most bytes in an [`AuxiliaryBus`] name.
pub const MAXIMUM_BUS_NAME_BYTES: usize = 64;

/// An audio bus in addition to the main bus, such as a sidechain input or an
/// extra output of a multi-output instrument.
///
/// A bus may have inputs, outputs or both (at most 64 channels each, at least
/// one channel in total). An input-only bus is a **sidechain**: formats that
/// distinguish sidechains (LV2, AAX) mark it as one. The processor receives
/// every auxiliary bus in declaration order in [`ProcessBlock::auxiliary`],
/// prepared with the same layouts through
/// [`ProcessConfig::with_auxiliary_buses`]. A bus the host leaves disconnected
/// or inactive carries silence, and its outputs are discarded.
///
/// [`ProcessBlock::auxiliary`]: ravet_foundation::ProcessBlock::auxiliary
/// [`ProcessConfig::with_auxiliary_buses`]: ravet_foundation::ProcessConfig::with_auxiliary_buses
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AuxiliaryBus<'a> {
    /// Shown by hosts: nonblank, at most [`MAXIMUM_BUS_NAME_BYTES`], no
    /// control characters, unique among the product's auxiliary buses.
    pub name: &'a str,
    pub inputs: usize,
    pub outputs: usize,
}

impl<'a> AuxiliaryBus<'a> {
    pub const fn new(name: &'a str, inputs: usize, outputs: usize) -> Self {
        Self {
            name,
            inputs,
            outputs,
        }
    }
    /// An input-only sidechain bus.
    pub const fn sidechain(name: &'a str, channels: usize) -> Self {
        Self::new(name, channels, 0)
    }
    /// An output-only bus, for example an extra instrument output.
    pub const fn output(name: &'a str, channels: usize) -> Self {
        Self::new(name, 0, channels)
    }
    /// Whether the bus is input-only.
    pub const fn is_sidechain(&self) -> bool {
        self.inputs > 0 && self.outputs == 0
    }
    /// The bus's channel counts as a processor layout; `None` when invalid.
    pub fn layout(&self) -> Option<AudioLayout> {
        AudioLayout::new(self.inputs, self.outputs).ok()
    }
}

/// A web editor: one HTML page and its size in logical pixels.
///
/// RAVET injects its editor client into the page, which talks to the plug-in
/// through the [editor protocol](crate::editor). The page is limited to 1 MiB.
///
/// Build it with [`Editor::new`] and the builder methods, or as a literal
/// ending in `..Editor::new(html, width, height)` (fields may be added).
///
/// ```
/// use ravet_plugin::Editor;
/// // Resizable from 818 x 393 to four times 1227 x 589, keeping the page's
/// // width-to-height ratio.
/// const EDITOR: Editor = Editor::new("<p>editor</p>", 1227, 589)
///     .resizable()
///     .with_minimum_size(818, 393)
///     .keeping_aspect_ratio();
/// assert_eq!(EDITOR.minimum(), (818, 393));
/// assert_eq!(EDITOR.maximum(), (4908, 2356));
/// assert_eq!(EDITOR.constrain(2000, 2000), (2000, 960));
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Editor<'a> {
    pub html: &'a str,
    /// The size the editor opens at.
    pub width: u32,
    pub height: u32,
    /// Hosts may resize the editor, from [`minimum_size`](Self::minimum_size)
    /// up to [`MAXIMUM_EDITOR_SCALE`] times its size in each direction.
    pub resizable: bool,
    /// The smallest size of a resizable editor, at least 64 in each direction
    /// and at most `width` x `height`; `None` (the default) is `width` x
    /// `height`. Only for resizable editors.
    pub minimum_size: Option<(u32, u32)>,
    /// Keep the `width` to `height` ratio when the host resizes the editor:
    /// sizes are fitted inside the host's proposal (see [`Editor::constrain`]),
    /// so the page never letterboxes. Off by default; no effect on editors
    /// that are not resizable.
    pub keep_aspect_ratio: bool,
}

/// Largest size of a resizable editor, as a multiple of its declared size.
pub const MAXIMUM_EDITOR_SCALE: u32 = 4;

impl<'a> Editor<'a> {
    /// A fixed-size editor of `width` x `height` logical pixels.
    pub const fn new(html: &'a str, width: u32, height: u32) -> Self {
        Self {
            html,
            width,
            height,
            resizable: false,
            minimum_size: None,
            keep_aspect_ratio: false,
        }
    }
    /// Let hosts resize the editor.
    pub const fn resizable(mut self) -> Self {
        self.resizable = true;
        self
    }
    /// The smallest size of a resizable editor; see [`Editor::minimum_size`].
    pub const fn with_minimum_size(mut self, width: u32, height: u32) -> Self {
        self.minimum_size = Some((width, height));
        self
    }
    /// Keep the declared width-to-height ratio when resized; see
    /// [`Editor::keep_aspect_ratio`].
    pub const fn keeping_aspect_ratio(mut self) -> Self {
        self.keep_aspect_ratio = true;
        self
    }
    /// The smallest accepted size: the declared size unless resizable.
    pub fn minimum(&self) -> (u32, u32) {
        match (self.resizable, self.minimum_size) {
            (true, Some(size)) => size,
            _ => (self.width, self.height),
        }
    }
    /// The largest accepted size: [`MAXIMUM_EDITOR_SCALE`] times the declared
    /// size when resizable, otherwise the declared size.
    pub fn maximum(&self) -> (u32, u32) {
        if self.resizable {
            (
                self.width.saturating_mul(MAXIMUM_EDITOR_SCALE),
                self.height.saturating_mul(MAXIMUM_EDITOR_SCALE),
            )
        } else {
            (self.width, self.height)
        }
    }
    /// Whether the editor accepts `width` x `height`: between
    /// [`minimum`](Self::minimum) and [`maximum`](Self::maximum) in each
    /// direction. Hosts that impose a size ignore the aspect ratio, so it is
    /// not required here.
    pub fn accepts(&self, width: u32, height: u32) -> bool {
        let (minimum, maximum) = (self.minimum(), self.maximum());
        (minimum.0..=maximum.0).contains(&width) && (minimum.1..=maximum.1).contains(&height)
    }
    /// The size the editor takes for a host's proposal: the declared size when
    /// not resizable; otherwise each direction clamped to the
    /// [`minimum`](Self::minimum) and [`maximum`](Self::maximum). With
    /// [`keep_aspect_ratio`](Self::keep_aspect_ratio), the result is the
    /// widest size inside the proposal whose height is the declared ratio's
    /// (rounded half up), then clamped to the range, so it may exceed a
    /// proposal below the minimum. Constraining a result returns it unchanged.
    ///
    /// Every format adapter applies this rule; the native table's C header
    /// implements the same as `ravet_plugin_editor_constrain`.
    pub fn constrain(&self, width: u32, height: u32) -> (u32, u32) {
        if !self.resizable || self.width == 0 || self.height == 0 {
            return (self.width, self.height);
        }
        let (minimum, maximum) = (self.minimum(), self.maximum());
        if !self.keep_aspect_ratio {
            return (
                width.clamp(minimum.0, maximum.0),
                height.clamp(minimum.1, maximum.1),
            );
        }
        let (w, h) = (u64::from(self.width), u64::from(self.height));
        // Height for a width, rounded half up.
        let height_of = |x: u64| (2 * x * h + w) / (2 * w);
        // Widest width whose height is at most `y`.
        let widest = |y: u64| (w * (2 * y + 1) - 1) / (2 * h);
        let lower = u64::from(minimum.0).max(if minimum.1 == 0 {
            0
        } else {
            widest(u64::from(minimum.1) - 1) + 1
        });
        let upper = u64::from(maximum.0).min(widest(u64::from(maximum.1)));
        let chosen = u64::from(width)
            .min(widest(u64::from(height)))
            .clamp(lower, upper.max(lower));
        (chosen as u32, height_of(chosen) as u32)
    }
}

/// Largest accepted editor page.
pub const MAXIMUM_EDITOR_HTML_BYTES: usize = 1 << 20;

/// A file the editor page loads by relative URL, embedded in the binary, for
/// example `EditorAsset::new("img/knob.png", include_bytes!("../editor/img/knob.png"))`.
///
/// With assets, the editor page is served from a local asset origin together
/// with them, so images, fonts, scripts and styles need not be inlined into the
/// 1 MiB page or sent through 64 KiB editor messages. Requests are answered from
/// memory: no file system or network access is involved.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EditorAsset<'a> {
    /// Relative path: ASCII letters, digits and `._-/`, at most 512 bytes, no
    /// `.`, `..` or empty segment, no leading or trailing `/`. `index.html` is
    /// reserved for the page.
    pub path: &'a str,
    /// Content type such as `image/png`; empty infers it from the extension.
    pub mime: &'a str,
    pub data: &'a [u8],
}

impl<'a> EditorAsset<'a> {
    /// An asset whose content type follows from its extension.
    pub const fn new(path: &'a str, data: &'a [u8]) -> Self {
        Self {
            path,
            mime: "",
            data,
        }
    }
    fn is_valid(&self) -> bool {
        let path = self.path;
        !path.is_empty()
            && path.len() <= 512
            && path != "index.html"
            && path
                .split('/')
                .all(|segment| !segment.is_empty() && segment != "." && segment != "..")
            && path
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-' | b'/'))
            && self.mime.len() <= 127
            && self.mime.bytes().all(|b| (0x20..=0x7e).contains(&b))
            && self.data.len() <= MAXIMUM_EDITOR_ASSET_BYTES
    }
}

/// Most editor assets per product.
pub const MAXIMUM_EDITOR_ASSETS: usize = 4096;
/// Largest single editor asset (64 MiB).
pub const MAXIMUM_EDITOR_ASSET_BYTES: usize = 64 << 20;
/// Largest total size of a product's editor assets (256 MiB).
pub const MAXIMUM_EDITOR_ASSETS_TOTAL_BYTES: usize = 256 << 20;

impl<'a> Product<'a> {
    /// A product with a stereo layout (stereo output only for instruments), f32
    /// processing, no notes and no parameters.
    ///
    /// `version` has three numeric components. `plugin_id` is a reverse-domain
    /// identity such as `com.example.delay`; format identities derive from it.
    pub const fn new(
        name: &'a str,
        vendor: &'a str,
        version: &'a str,
        plugin_id: &'a str,
        category: Category,
        state: StateFormat,
    ) -> Self {
        Self {
            name,
            vendor,
            version,
            plugin_id,
            url: "",
            category,
            layouts: match category {
                Category::Instrument => &[AudioLayout::STEREO_INSTRUMENT],
                _ => &[AudioLayout::STEREO],
            },
            auxiliary_buses: &[],
            notes: NotePorts {
                input: matches!(category, Category::Instrument | Category::MidiEffect),
                output: matches!(category, Category::MidiEffect),
            },
            note_model: NoteModel::Midi1,
            raw_midi: false,
            sysex: false,
            mpe: MpeZones::NONE,
            precision: Precision::F32,
            parameters: &[],
            state,
            identities: IdentityOverrides::NONE,
            editor: None,
            editor_assets: &[],
            automation: AutomationPolicy::SampleAccurate,
            bypass: BypassPolicy::Processor,
            maximum_latency: 0,
            presets: &[],
        }
    }
    /// Supported main-bus layouts, preferred first. Hosts may choose any of them.
    pub const fn with_layouts(mut self, layouts: &'a [AudioLayout]) -> Self {
        self.layouts = layouts;
        self
    }
    /// Audio buses beyond the main bus, in the order the processor receives
    /// them (at most [`MAXIMUM_AUXILIARY_BUSES`], with at most
    /// [`MAXIMUM_TOTAL_CHANNELS`] per direction including the main bus); see
    /// [`AuxiliaryBus`]. Every main layout uses the same auxiliary buses.
    ///
    /// [`MAXIMUM_AUXILIARY_BUSES`]: ravet_foundation::MAXIMUM_AUXILIARY_BUSES
    /// [`MAXIMUM_TOTAL_CHANNELS`]: ravet_foundation::MAXIMUM_TOTAL_CHANNELS
    pub const fn with_auxiliary_buses(mut self, buses: &'a [AuxiliaryBus<'a>]) -> Self {
        self.auxiliary_buses = buses;
        self
    }
    pub const fn with_notes(mut self, notes: NotePorts) -> Self {
        self.notes = notes;
        self
    }
    /// The events the processor receives on its note input and sends on its
    /// note output; see [`NoteModel`]. [`NoteModel::Midi1`] by default.
    pub const fn with_note_model(mut self, model: NoteModel) -> Self {
        self.note_model = model;
        self
    }
    /// Also deliver the host's original MIDI 1 and UMP messages, before the
    /// events converted from them and at the same frame offset. Changes
    /// nothing with [`NoteModel::Midi1`].
    pub const fn with_raw_midi(mut self, raw: bool) -> Self {
        self.raw_midi = raw;
        self
    }
    /// Carry MIDI System Exclusive messages on the note ports, in both
    /// directions the product declares. Off by default: hosts' SysEx is then
    /// dropped.
    ///
    /// SysEx travels as MIDI 2.0 SysEx7 packets ([`EventData::Ump`], message
    /// type 3, group 0), whatever the [`NoteModel`]: one packet per six payload
    /// bytes, without the `F0` and `F7` framing, in order and at the frame
    /// offset where the message arrived. Reassemble them with
    /// [`SysExAssembler`]; send them by splitting a message into
    /// [`UmpSysExChunk`]s. Each format's adapter converts between these
    /// packets and its own SysEx form. A message counts one event per packet
    /// against the block's event limit; a message that does not fit is
    /// dropped whole.
    ///
    /// [`EventData::Ump`]: ravet_foundation::EventData::Ump
    /// [`SysExAssembler`]: ravet_foundation::SysExAssembler
    /// [`UmpSysExChunk`]: ravet_foundation::UmpSysExChunk
    pub const fn with_sysex(mut self, sysex: bool) -> Self {
        self.sysex = sysex;
        self
    }
    /// The MPE zones and bend ranges the product expects; see [`MpeZones`].
    /// [`MpeZones::NONE`] by default.
    pub const fn with_mpe(mut self, zones: MpeZones) -> Self {
        self.mpe = zones;
        self
    }
    pub const fn with_precision(mut self, precision: Precision) -> Self {
        self.precision = precision;
        self
    }
    pub const fn with_parameters(mut self, parameters: &'a [Parameter<'a>]) -> Self {
        self.parameters = parameters;
        self
    }
    pub const fn with_url(mut self, url: &'a str) -> Self {
        self.url = url;
        self
    }
    /// Give the product a web editor.
    pub const fn with_editor(mut self, editor: Editor<'a>) -> Self {
        self.editor = Some(editor);
        self
    }
    /// Files the editor page loads by relative URL; see [`EditorAsset`].
    /// Requires [`Product::with_editor`].
    pub const fn with_editor_assets(mut self, assets: &'a [EditorAsset<'a>]) -> Self {
        self.editor_assets = assets;
        self
    }
    /// Keep format identities from an earlier product instead of deriving them.
    pub const fn with_identities(mut self, identities: IdentityOverrides<'a>) -> Self {
        self.identities = identities;
        self
    }
    /// How parameter changes reach the processor within a block; see
    /// [`AutomationPolicy`]. The default is sample-accurate.
    pub const fn with_automation(mut self, automation: AutomationPolicy) -> Self {
        self.automation = automation;
        self
    }
    /// How the host bypass parameter is applied; see [`BypassPolicy`]. The
    /// default passes it to the processor. Other policies require a
    /// [`Parameter::bypass`] parameter.
    pub const fn with_bypass(mut self, bypass: BypassPolicy) -> Self {
        self.bypass = bypass;
        self
    }
    /// The most latency, in samples, the processor can report while active
    /// (at most [`MAXIMUM_BYPASS_LATENCY`]). Bypass policies other than
    /// [`BypassPolicy::Processor`] size their latency-compensating dry delay
    /// for the larger of this and the latency reported after `prepare`;
    /// declare it when parameters or state can raise the latency after
    /// preparation. Unused with [`BypassPolicy::Processor`]. The default is 0.
    ///
    /// [`MAXIMUM_BYPASS_LATENCY`]: crate::policy::MAXIMUM_BYPASS_LATENCY
    pub const fn with_maximum_latency(mut self, samples: u32) -> Self {
        self.maximum_latency = samples;
        self
    }
    /// Factory presets, in the order hosts list them (at most
    /// [`MAXIMUM_PRESETS`](crate::preset::MAXIMUM_PRESETS)); see
    /// [`Preset`](crate::Preset). None by default.
    pub const fn with_presets(mut self, presets: &'a [crate::Preset<'a>]) -> Self {
        self.presets = presets;
        self
    }
    pub fn name(&self) -> &'a str {
        self.name
    }
    pub fn vendor(&self) -> &'a str {
        self.vendor
    }
    pub fn version(&self) -> &'a str {
        self.version
    }
    pub fn plugin_id(&self) -> &'a str {
        self.plugin_id
    }
    pub fn url(&self) -> &'a str {
        self.url
    }
    pub fn category(&self) -> Category {
        self.category
    }
    pub fn layouts(&self) -> &'a [AudioLayout] {
        self.layouts
    }
    pub fn auxiliary_buses(&self) -> &'a [AuxiliaryBus<'a>] {
        self.auxiliary_buses
    }
    /// The auxiliary buses' layouts, in order, for
    /// [`ProcessConfig::with_auxiliary_buses`](ravet_foundation::ProcessConfig::with_auxiliary_buses).
    /// Invalid buses are skipped; [`Product::resolve`] rejects them.
    pub fn auxiliary_layouts(&self) -> Vec<AudioLayout> {
        self.auxiliary_buses
            .iter()
            .filter_map(AuxiliaryBus::layout)
            .collect()
    }
    pub fn notes(&self) -> NotePorts {
        self.notes
    }
    pub const fn precision(&self) -> Precision {
        self.precision
    }
    pub const fn note_model(&self) -> NoteModel {
        self.note_model
    }
    pub const fn raw_midi(&self) -> bool {
        self.raw_midi
    }
    /// Whether the note ports carry SysEx; see [`Product::with_sysex`].
    pub const fn sysex(&self) -> bool {
        self.sysex
    }
    pub const fn mpe(&self) -> MpeZones {
        self.mpe
    }
    pub fn parameters(&self) -> &'a [Parameter<'a>] {
        self.parameters
    }
    pub fn state_format(&self) -> StateFormat {
        self.state
    }
    pub fn identity_overrides(&self) -> IdentityOverrides<'a> {
        self.identities
    }
    pub fn editor(&self) -> Option<Editor<'a>> {
        self.editor
    }
    pub fn editor_assets(&self) -> &'a [EditorAsset<'a>] {
        self.editor_assets
    }
    pub fn automation(&self) -> AutomationPolicy {
        self.automation
    }
    pub fn bypass_policy(&self) -> BypassPolicy {
        self.bypass
    }
    /// The factory presets; see [`Product::with_presets`].
    pub fn presets(&self) -> &'a [crate::Preset<'a>] {
        self.presets
    }
    /// The declared maximum latency; see [`Product::with_maximum_latency`].
    pub fn maximum_latency(&self) -> u32 {
        self.maximum_latency
    }

    /// Validate the description and resolve parameter IDs and format identities.
    /// Allocates; call on a control thread.
    pub fn resolve(&self) -> Result<ResolvedProduct<'a>, ProductError> {
        for (field, text) in [("name", self.name), ("vendor", self.vendor)] {
            if text.trim().is_empty() || text.len() > 128 || text.chars().any(char::is_control) {
                return Err(ProductError::InvalidText(field));
            }
        }
        if self.url.len() > 1024 || self.url.chars().any(char::is_control) {
            return Err(ProductError::InvalidText("url"));
        }
        if !valid_version(self.version) {
            return Err(ProductError::InvalidVersion);
        }
        if !valid_plugin_id(self.plugin_id) {
            return Err(ProductError::InvalidPluginId);
        }
        if self.state.version == 0 {
            return Err(ProductError::InvalidStateFormat);
        }
        if let Some(editor) = self.editor
            && (editor.html.is_empty()
                || editor.html.len() > MAXIMUM_EDITOR_HTML_BYTES
                || !(64..=4096).contains(&editor.width)
                || !(64..=4096).contains(&editor.height)
                || editor.minimum_size.is_some_and(|(width, height)| {
                    !editor.resizable
                        || !(64..=editor.width).contains(&width)
                        || !(64..=editor.height).contains(&height)
                }))
        {
            return Err(ProductError::InvalidEditor);
        }
        if !self.editor_assets.is_empty() && self.editor.is_none()
            || self.editor_assets.len() > MAXIMUM_EDITOR_ASSETS
        {
            return Err(ProductError::InvalidEditorAsset(0));
        }
        let mut total = 0_usize;
        for (index, asset) in self.editor_assets.iter().enumerate() {
            total = total.saturating_add(asset.data.len());
            if !asset.is_valid()
                || total > MAXIMUM_EDITOR_ASSETS_TOTAL_BYTES
                || self.editor_assets[..index]
                    .iter()
                    .any(|other| other.path == asset.path)
            {
                return Err(ProductError::InvalidEditorAsset(index));
            }
        }
        if self.layouts.is_empty() {
            return Err(ProductError::NoLayouts);
        }
        for (index, layout) in self.layouts.iter().enumerate() {
            if self.layouts[..index].contains(layout) {
                return Err(ProductError::DuplicateLayout(*layout));
            }
            if self.category == Category::Effect && layout.input_channels() == 0 {
                return Err(ProductError::EffectWithoutInput);
            }
        }
        if self.auxiliary_buses.len() > ravet_foundation::MAXIMUM_AUXILIARY_BUSES {
            return Err(ProductError::TooManyAuxiliaryBuses);
        }
        for (index, bus) in self.auxiliary_buses.iter().enumerate() {
            if bus.layout().is_none()
                || bus.name.trim().is_empty()
                || bus.name.len() > MAXIMUM_BUS_NAME_BYTES
                || bus.name.chars().any(char::is_control)
                || self.auxiliary_buses[..index]
                    .iter()
                    .any(|other| other.name == bus.name)
            {
                return Err(ProductError::InvalidAuxiliaryBus(index));
            }
        }
        let (inputs, outputs) = self
            .auxiliary_buses
            .iter()
            .fold((0, 0), |(i, o), bus| (i + bus.inputs, o + bus.outputs));
        if self.layouts.iter().any(|layout| {
            layout.input_channels() + inputs > ravet_foundation::MAXIMUM_TOTAL_CHANNELS
                || layout.output_channels() + outputs > ravet_foundation::MAXIMUM_TOTAL_CHANNELS
        }) {
            return Err(ProductError::TooManyAuxiliaryBuses);
        }
        if self.parameters.len() > MAXIMUM_PARAMETERS {
            return Err(ProductError::TooManyParameters);
        }
        let mut ids = Vec::with_capacity(self.parameters.len());
        let mut bypass = None;
        for (index, parameter) in self.parameters.iter().enumerate() {
            if !valid_key(parameter.key) {
                return Err(ProductError::InvalidKey(index));
            }
            if parameter.name.trim().is_empty()
                || parameter.name.len() > 128
                || parameter.name.chars().any(char::is_control)
                || parameter.unit.len() > 32
                || parameter.unit.chars().any(char::is_control)
            {
                return Err(ProductError::InvalidParameterText(index));
            }
            if parameter.range.canonicalize(parameter.default) != Some(parameter.default) {
                return Err(ProductError::InvalidDefault(index));
            }
            if !parameter.value_labels_are_valid() {
                return Err(ProductError::InvalidValueLabels(index));
            }
            if self.parameters[..index]
                .iter()
                .any(|p| p.key == parameter.key)
            {
                return Err(ProductError::DuplicateKey(index));
            }
            let id = parameter.id();
            if id.0 == u32::MAX {
                return Err(ProductError::InvalidId(index));
            }
            if let Some(other) = ids.iter().position(|existing| *existing == id) {
                return Err(ProductError::DuplicateId {
                    first: other,
                    second: index,
                });
            }
            if parameter.role == ParameterRole::Bypass {
                let range = parameter.range;
                if bypass.is_some()
                    || range.minimum() != 0.0
                    || range.maximum() != 1.0
                    || range.intervals() != Some(1)
                    || parameter.read_only
                    || parameter.processor_editable
                {
                    return Err(ProductError::InvalidBypass(index));
                }
                bypass = Some(index);
            }
            ids.push(id);
        }
        match self.bypass {
            BypassPolicy::Processor => {}
            _ if bypass.is_none() => return Err(ProductError::BypassPolicyWithoutParameter),
            BypassPolicy::Crossfade { milliseconds }
                if !(milliseconds.is_finite()
                    && milliseconds > 0.0
                    && milliseconds <= crate::policy::MAXIMUM_CROSSFADE_MS) =>
            {
                return Err(ProductError::InvalidBypassPolicy);
            }
            _ if self.maximum_latency > crate::policy::MAXIMUM_BYPASS_LATENCY => {
                return Err(ProductError::InvalidBypassPolicy);
            }
            _ => {}
        }
        if self.note_model != NoteModel::Midi1 && !self.notes.input && !self.notes.output {
            return Err(ProductError::InvalidNoteModel);
        }
        if !self.mpe.is_valid() {
            return Err(ProductError::InvalidMpeZones);
        }
        if self.sysex && !self.notes.input && !self.notes.output {
            return Err(ProductError::SysExWithoutNotes);
        }
        crate::preset::validate(self.presets, self.parameters, self.state)
            .map_err(ProductError::InvalidPreset)?;
        let identities = Identities::resolve(self)?;
        Ok(ResolvedProduct {
            product: *self,
            ids,
            bypass,
            identities,
        })
    }
}

/// A validated product with resolved parameter IDs and format identities.
#[derive(Clone, Debug)]
pub struct ResolvedProduct<'a> {
    product: Product<'a>,
    ids: Vec<ParameterId>,
    bypass: Option<usize>,
    identities: Identities,
}

impl<'a> ResolvedProduct<'a> {
    pub fn product(&self) -> &Product<'a> {
        &self.product
    }
    /// Host IDs in declaration order.
    pub fn parameter_ids(&self) -> &[ParameterId] {
        &self.ids
    }
    /// Declaration index of a host ID.
    pub fn parameter_index(&self, id: ParameterId) -> Option<usize> {
        self.ids.iter().position(|candidate| *candidate == id)
    }
    /// Declaration index of a parameter key.
    pub fn parameter_index_by_key(&self, key: &str) -> Option<usize> {
        self.product.parameters.iter().position(|p| p.key == key)
    }
    /// Declaration index of the bypass parameter, if the product has one.
    pub fn bypass_index(&self) -> Option<usize> {
        self.bypass
    }
    /// Default physical values in declaration order.
    pub fn defaults(&self) -> Vec<f32> {
        self.product.parameters.iter().map(|p| p.default).collect()
    }
    pub fn identities(&self) -> &Identities {
        &self.identities
    }
    /// The state envelope of factory preset `index`, which every format
    /// loads like saved state; `None` for an unknown index. Allocates.
    pub fn preset_state(&self, index: usize) -> Option<Vec<u8>> {
        let preset = self.product.presets.get(index)?;
        crate::preset::encode(self, preset).ok()
    }
    /// The index of the factory preset named `name`.
    pub fn preset_index(&self, name: &str) -> Option<usize> {
        self.product
            .presets
            .iter()
            .position(|preset| preset.name == name)
    }
}

/// Reasons a product description is rejected. Indices refer to declaration order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProductError {
    InvalidText(&'static str),
    InvalidVersion,
    InvalidPluginId,
    InvalidStateFormat,
    NoLayouts,
    DuplicateLayout(AudioLayout),
    EffectWithoutInput,
    TooManyParameters,
    InvalidKey(usize),
    InvalidParameterText(usize),
    InvalidDefault(usize),
    DuplicateKey(usize),
    InvalidId(usize),
    /// Two parameters share a host ID; give one an explicit ID.
    DuplicateId {
        first: usize,
        second: usize,
    },
    InvalidBypass(usize),
    /// A parameter's [value names](Parameter::with_value_names) or
    /// [display range](Parameter::with_display_range) are invalid for it.
    InvalidValueLabels(usize),
    InvalidIdentity(&'static str),
    /// The editor page is empty or over 1 MiB, its size is outside 64 to 4096,
    /// or its minimum size is below 64, above its size or declared for an
    /// editor that is not resizable.
    InvalidEditor,
    /// An editor asset has an invalid path or content type, repeats a path or
    /// exceeds the size limits; or there are assets without an editor, or more
    /// than [`MAXIMUM_EDITOR_ASSETS`] (both reported at index 0).
    InvalidEditorAsset(usize),
    /// A bypass policy other than [`BypassPolicy::Processor`] needs a
    /// [`Parameter::bypass`] parameter.
    BypassPolicyWithoutParameter,
    /// More than [`MAXIMUM_AUXILIARY_BUSES`](ravet_foundation::MAXIMUM_AUXILIARY_BUSES)
    /// auxiliary buses, or more than
    /// [`MAXIMUM_TOTAL_CHANNELS`](ravet_foundation::MAXIMUM_TOTAL_CHANNELS) channels
    /// in a direction across a main layout and the auxiliary buses.
    TooManyAuxiliaryBuses,
    /// An auxiliary bus has no channels or more than 64 in a direction, or an
    /// invalid or repeated name.
    InvalidAuxiliaryBus(usize),
    /// A crossfade time is not finite or outside 0 (exclusive) to 1000 ms, or
    /// a bypass policy other than [`BypassPolicy::Processor`] is combined with
    /// a declared maximum latency above
    /// [`MAXIMUM_BYPASS_LATENCY`](crate::policy::MAXIMUM_BYPASS_LATENCY).
    InvalidBypassPolicy,
    /// [`NoteModel::Expressive`] or [`NoteModel::Midi2`] without a note input or output.
    InvalidNoteModel,
    /// The MPE zones overlap or a bend range is above 96 semitones; see [`MpeZones::is_valid`].
    InvalidMpeZones,
    /// [`Product::with_sysex`] without a note input or output.
    SysExWithoutNotes,
    /// A factory preset has an invalid or repeated name, an invalid category
    /// or tag, an unknown, repeated or read-only parameter key, a value outside
    /// its parameter's range, or an envelope that is not this product's state.
    /// More than [`MAXIMUM_PRESETS`](crate::preset::MAXIMUM_PRESETS) presets
    /// are reported at that index.
    InvalidPreset(usize),
}
impl core::fmt::Display for ProductError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(f, "product error: {self:?}")
    }
}
impl std::error::Error for ProductError {}

fn valid_version(version: &str) -> bool {
    let parts: Vec<_> = version.split('.').collect();
    parts.len() == 3
        && parts.iter().all(|part| {
            !part.is_empty()
                && part.len() <= 9
                && part.bytes().all(|c| c.is_ascii_digit())
                && (part.len() == 1 || !part.starts_with('0'))
        })
}

pub(crate) fn valid_plugin_id(id: &str) -> bool {
    let parts: Vec<_> = id.split('.').collect();
    id.len() <= 255
        && parts.len() >= 2
        && parts.iter().all(|part| {
            !part.is_empty()
                && part
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || c == b'-' || c == b'_')
        })
}

fn valid_key(key: &str) -> bool {
    let mut bytes = key.bytes();
    key.len() <= MAXIMUM_KEY_BYTES
        && bytes
            .next()
            .is_some_and(|c| c.is_ascii_alphabetic() || c == b'_')
        && bytes.all(|c| c.is_ascii_alphanumeric() || c == b'_')
}
