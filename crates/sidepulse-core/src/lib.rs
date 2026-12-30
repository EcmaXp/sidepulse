//! Platform-independent SidePulse event and status model.
//!
//! This crate is intentionally free of GUI and operating-system APIs. During
//! migration it is exercised by `sidepulse-next`; the Python release remains
//! the installed implementation until the delivery gates are met.

mod audit;
mod hook;
mod model;
mod origin;
mod protocol;
mod python_json;
mod relay;
mod session;
mod setup;
mod sleep;
mod text;

mod names;
mod program_snapshot;
mod program_state;
mod program_update;

pub use names::{collapsed, display_name, project_name, truncate_text};
pub use program_state::{Ack, Moment, PendingApproval, ProgramState};
pub use program_update::{
    Context, MAX_BYTES, State, Status, StatusError, StatusResult, Update, hook_scope,
    is_herdr_scope, is_integrated_session, is_t3_link, validate_context, validate_status,
    validate_update,
};

pub use setup::{DiagnosticFormat, DiagnosticsStatus, HookSetupStatus, ProviderHookStatus};

pub use text::{casefolded, python_lines, python_round, python_time};

pub use audit::{AUDIT_COLUMNS, export_status_audit, status_audit_record};
pub use hook::{
    JunieSession, Producer, SessionFacts, canonical_event_name, event_of_line, hook_line,
    hook_report, is_truthy, mode_of_event, normalize_antigravity_payload, normalize_cursor_payload,
    parse_hook_line, route_provider, status_of_event,
};
pub use model::{AgentMode, AgentStatus, AggregateStatus, HookEvent, MonitorSnapshot};
pub use origin::{
    AgentOrigin, ProcessInfo, detect_origin, is_junie_process, jetbrains_bundle,
    origin_from_environment, origin_from_processes, origin_from_terminal_environment,
    origin_label_from_payload, provider_label,
};
pub use protocol::{
    AgentAnimationState, AgentListSettingsPatch, AnimationChoice, BatterySettingsPatch,
    ChargerBaseline, ClientRequest, DeviceInfo, HISTORY_TIMEFRAMES, HistoryPoint, PROTOCOL_VERSION,
    RequestKind, ServerMessage, ServerPayload, SleepSettingsPatch, VirtualDisplayFrame,
    VirtualDisplaySettingsPatch,
};
pub use python_json::python_json;
pub use relay::{RelayEvent, parse_relay_message};
pub use session::{
    SessionAction, SessionOpenOption, SessionTarget, TerminalSessionHints,
    normalized_session_origin, preferred_session_action, saved_session_action,
    session_open_options,
};
pub use sleep::{
    AwakePolicy, BatteryPower, MacSleepSnapshot, PowerControlStatus, PowerSnapshot, SleepInputs,
    SleepPlan, battery_safeguard_active, parse_ioreg_bool, parse_pmset_assertions, plan_sleep,
};

mod animation;
pub use animation::*;

mod lid;
pub use lid::{LidOutputAction, LidOutputPolicy};

pub use sleep::AwakeActivity;

pub use relay::{RelaySettings, RelaySettingsPatch};

mod delivery;
pub use delivery::*;
