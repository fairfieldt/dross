//! Message IDs, TLV IDs, masks and enum values. Qualcomm's `location_service_v02.h` (IDL 2.52) is the
//! authority; libqmi is used only where that header has no entry. `source.rs` names the symbol behind
//! each value and `tools/check-source.py` compares both against the pinned sources.

/// QMI service number of LOC on QRTR.
pub const SERVICE: u32 = 16;
/// Low byte of the QRTR instance field: the QMI major version.
pub const VERSION: u8 = 2;

pub mod msg {
    pub const REG_EVENTS: u16 = 0x0021;
    pub const START: u16 = 0x0022;
    pub const STOP: u16 = 0x0023;
    pub const POSITION_REPORT: u16 = 0x0024;
    pub const SV_INFO: u16 = 0x0025;
    pub const NMEA: u16 = 0x0026;
    pub const TIME_REQUEST: u16 = 0x0028;
    pub const ORBIT_REQUEST: u16 = 0x0029;
    pub const POSITION_REQUEST: u16 = 0x002A;
    pub const ENGINE_STATE: u16 = 0x002B;
    pub const FIX_SESSION_STATE: u16 = 0x002C;
    pub const GET_SERVICE_REVISION: u16 = 0x0032;
    pub const INJECT_PREDICTED_ORBITS: u16 = 0x0035;
    pub const GET_PREDICTED_ORBITS_SOURCE: u16 = 0x0036;
    pub const GET_PREDICTED_ORBITS_VALIDITY: u16 = 0x0037;
    pub const INJECT_UTC_TIME: u16 = 0x0038;
    pub const INJECT_POSITION: u16 = 0x0039;
    pub const SET_ENGINE_LOCK: u16 = 0x003A;
    pub const GET_ENGINE_LOCK: u16 = 0x003B;
    pub const SET_NMEA_TYPES: u16 = 0x003E;
    pub const GET_NMEA_TYPES: u16 = 0x003F;
    pub const DELETE_ASSIST_DATA: u16 = 0x0044;
    pub const GET_REGISTERED_EVENTS: u16 = 0x0049;
    pub const SET_OPERATION_MODE: u16 = 0x004A;
    pub const GET_OPERATION_MODE: u16 = 0x004B;
    pub const INJECT_XTRA_DATA: u16 = 0x00A7;

    /// Requests from 0x0032 up answer twice: a response, then an indication with the same ID.
    /// Only the IDs this crate sends; an unknown ID is never taken for an answer.
    pub fn two_stage(id: u16) -> bool {
        matches!(
            id,
            GET_SERVICE_REVISION
                | INJECT_PREDICTED_ORBITS
                | GET_PREDICTED_ORBITS_SOURCE
                | GET_PREDICTED_ORBITS_VALIDITY
                | INJECT_UTC_TIME
                | INJECT_POSITION
                | SET_ENGINE_LOCK
                | GET_ENGINE_LOCK
                | SET_NMEA_TYPES
                | GET_NMEA_TYPES
                | DELETE_ASSIST_DATA
                | GET_REGISTERED_EVENTS
                | SET_OPERATION_MODE
                | GET_OPERATION_MODE
                | INJECT_XTRA_DATA
        )
    }
}

/// TLV IDs, grouped by message.
pub mod tlv {
    /// Common QMI result in every response.
    pub const RESULT: u8 = 0x02;
    /// `u32` status in every two-stage answer indication.
    pub const STATUS: u8 = 0x01;
    /// The value TLV of Get Engine Lock / NMEA Types / Registered Events / Operation Mode indications.
    pub const GET_VALUE: u8 = 0x10;
    pub const REVISION: u8 = 0x02;

    pub const EVENT_MASK: u8 = 0x01;

    pub const START_SESSION: u8 = 0x01;
    pub const START_RECURRENCE: u8 = 0x10;
    pub const START_ACCURACY: u8 = 0x11;
    pub const START_INTERMEDIATE: u8 = 0x12;
    pub const START_INTERVAL: u8 = 0x13;
    pub const STOP_SESSION: u8 = 0x01;

    pub const POS_STATUS: u8 = 0x01;
    pub const POS_SESSION: u8 = 0x02;
    pub const POS_LATITUDE: u8 = 0x10;
    pub const POS_LONGITUDE: u8 = 0x11;
    pub const POS_HOR_UNC: u8 = 0x12;
    pub const POS_SPEED: u8 = 0x18;
    pub const POS_ALT_ELLIPSOID: u8 = 0x1A;
    pub const POS_ALT_MSL: u8 = 0x1B;
    pub const POS_VERT_UNC: u8 = 0x1C;
    pub const POS_HEADING: u8 = 0x20;
    pub const POS_TECHNOLOGY: u8 = 0x23;
    pub const POS_DOP: u8 = 0x24;
    pub const POS_UTC: u8 = 0x25;
    pub const POS_LEAP_SECONDS: u8 = 0x26;
    pub const POS_GPS_TIME: u8 = 0x27;
    /// Not in IDL 2.52; libqmi's "Satellites Used".
    pub const POS_SATS_USED: u8 = 0x2C;

    pub const SV_ALTITUDE_ASSUMED: u8 = 0x01;
    pub const SV_LIST: u8 = 0x10;
    pub const NMEA_STRING: u8 = 0x01;
    pub const TIME_SERVERS: u8 = 0x10;
    pub const ORBIT_SIZES: u8 = 0x01;
    pub const ORBIT_SERVERS: u8 = 0x10;
    pub const POSREQ_LATITUDE: u8 = 0x01;
    pub const POSREQ_LONGITUDE: u8 = 0x02;
    pub const POSREQ_UNC: u8 = 0x03;
    pub const POSREQ_UTC: u8 = 0x04;
    pub const ENGINE_STATE: u8 = 0x01;
    pub const FIX_STATE: u8 = 0x01;
    pub const FIX_SESSION: u8 = 0x10;

    pub const ORBIT_TOTAL_SIZE: u8 = 0x01;
    pub const ORBIT_TOTAL_PARTS: u8 = 0x02;
    pub const ORBIT_PART_NUMBER: u8 = 0x03;
    pub const ORBIT_PART_DATA: u8 = 0x04;
    pub const ORBIT_FORMAT: u8 = 0x10;
    /// Part number in the Inject Predicted Orbits / Inject XTRA indications.
    pub const ORBIT_IND_PART: u8 = 0x10;
    pub const SOURCE_SIZES: u8 = 0x10;
    pub const SOURCE_SERVERS: u8 = 0x11;
    pub const VALIDITY: u8 = 0x10;

    pub const UTC_TIME: u8 = 0x01;
    pub const UTC_UNC: u8 = 0x02;

    pub const INJ_LATITUDE: u8 = 0x10;
    pub const INJ_LONGITUDE: u8 = 0x11;
    pub const INJ_HOR_UNC: u8 = 0x12;
    pub const INJ_HOR_CONFIDENCE: u8 = 0x13;
    pub const INJ_UTC: u8 = 0x1B;
    pub const INJ_SOURCE: u8 = 0x1D;

    pub const LOCK_TYPE: u8 = 0x01;
    pub const NMEA_TYPES: u8 = 0x01;
    pub const DELETE_ALL: u8 = 0x01;
    pub const OPERATION_MODE: u8 = 0x01;
}

pub mod event {
    pub const POSITION_REPORT: u64 = 0x1;
    pub const SV_INFO: u64 = 0x2;
    pub const NMEA: u64 = 0x4;
    pub const TIME_REQUEST: u64 = 0x10;
    pub const ORBIT_REQUEST: u64 = 0x20;
    pub const POSITION_REQUEST: u64 = 0x40;
    pub const ENGINE_STATE: u64 = 0x80;
    pub const FIX_SESSION_STATE: u64 = 0x100;
    /// Plan 4.2 step 3: 0x1F7.
    pub const SESSION: u64 = POSITION_REPORT
        | SV_INFO
        | NMEA
        | TIME_REQUEST
        | ORBIT_REQUEST
        | POSITION_REQUEST
        | ENGINE_STATE
        | FIX_SESSION_STATE;
}

pub mod nmea_mask {
    pub const GGA: u32 = 0x1;
    pub const RMC: u32 = 0x2;
    pub const GSV: u32 = 0x4;
    pub const GSA: u32 = 0x8;
    pub const VTG: u32 = 0x10;
    pub const GLGSV: u32 = 0x80;
    pub const GNGSA: u32 = 0x100;
    pub const GAGSV: u32 = 0x800;
    pub const GAGSA: u32 = 0x1000;
    pub const PQGSA: u32 = 0x8000;
    pub const PQGSV: u32 = 0x10000;
    /// Newer than IDL 2.52; values from libqmi.
    pub const GNGGA: u32 = 0x80000;
    pub const GNRMC: u32 = 0x100000;
    pub const GBGSV: u32 = 0x2000000;
    /// Plan 4.2 step 2: added to whatever the modem already has.
    pub const SESSION: u32 =
        GGA | RMC | GSV | GSA | GLGSV | GNGSA | GAGSV | GAGSA | PQGSA | PQGSV | GNGGA | GNRMC | GBGSV;
}

/// Answer-indication status (`qmiLocStatusEnumT_v02`).
pub mod status {
    pub const SUCCESS: u32 = 0;
    pub const GENERAL_FAILURE: u32 = 1;
    pub const UNSUPPORTED: u32 = 2;
    pub const INVALID_PARAMETER: u32 = 3;
    pub const ENGINE_BUSY: u32 = 4;
    pub const PHONE_OFFLINE: u32 = 5;
    pub const TIMEOUT: u32 = 6;
}

/// Position-report session status (`qmiLocSessionStatusEnumT_v02`). Engine locked is 7, not libqmi's 6.
pub mod session_status {
    pub const SUCCESS: u32 = 0;
    pub const IN_PROGRESS: u32 = 1;
    pub const GENERAL_FAILURE: u32 = 2;
    pub const TIMEOUT: u32 = 3;
    pub const USER_END: u32 = 4;
    pub const BAD_PARAMETER: u32 = 5;
    pub const PHONE_OFFLINE: u32 = 6;
    pub const ENGINE_LOCKED: u32 = 7;
}

pub mod engine_state {
    pub const ON: u32 = 1;
    pub const OFF: u32 = 2;
}
/// Indication 0x002C is the fix session state (libqmi calls it "fix recurrence type").
pub mod fix_session {
    pub const STARTED: u32 = 1;
    pub const FINISHED: u32 = 2;
}
pub mod lock {
    pub const NONE: u32 = 1;
    pub const MI: u32 = 2;
    pub const MT: u32 = 3;
    pub const ALL: u32 = 4;
}
pub mod operation_mode {
    pub const DEFAULT: u32 = 1;
    pub const MSB: u32 = 2;
    pub const MSA: u32 = 3;
    pub const STANDALONE: u32 = 4;
}
pub mod recurrence {
    pub const PERIODIC: u32 = 1;
    pub const SINGLE: u32 = 2;
}
pub mod accuracy {
    pub const LOW: u32 = 1;
    pub const MEDIUM: u32 = 2;
    pub const HIGH: u32 = 3;
}
pub mod intermediate {
    pub const ON: u32 = 1;
    pub const OFF: u32 = 2;
}
pub mod orbit_format {
    pub const XTRA: u32 = 0;
}
pub mod position_source {
    pub const OTHER: u32 = 6;
}
pub mod technology {
    pub const SATELLITE: u32 = 0x1;
}

/// Satellite system. BeiDou 6 and QZSS 7 exist only in Qualcomm's header.
pub mod sv_system {
    pub const GPS: u32 = 1;
    pub const GALILEO: u32 = 2;
    pub const SBAS: u32 = 3;
    pub const COMPASS: u32 = 4;
    pub const GLONASS: u32 = 5;
    pub const BDS: u32 = 6;
    pub const QZSS: u32 = 7;
}
/// Satellite processing status: 1/2/3 in Qualcomm's header, not libqmi's 0/1/2.
pub mod sv_status {
    pub const IDLE: u32 = 1;
    pub const SEARCH: u32 = 2;
    pub const TRACK: u32 = 3;
}
pub mod sv_valid {
    pub const SYSTEM: u32 = 0x01;
    pub const ID: u32 = 0x02;
    pub const HEALTH: u32 = 0x04;
    pub const STATUS: u32 = 0x08;
    pub const INFO: u32 = 0x10;
    pub const ELEVATION: u32 = 0x20;
    pub const AZIMUTH: u32 = 0x40;
    pub const SNR: u32 = 0x80;
}
/// A bitmask in Qualcomm's header; libqmi models it as an enum.
pub mod sv_info {
    pub const EPHEMERIS: u8 = 0x01;
    pub const ALMANAC: u8 = 0x02;
}

/// Array bounds from the IDL.
pub mod limits {
    pub const SV_LIST: usize = 80;
    pub const NMEA_STRING: usize = 200;
    pub const SERVER_URL: usize = 255;
    pub const TIME_SERVERS: usize = 3;
    pub const ORBIT_SERVERS: usize = 3;
    pub const ORBIT_PART: usize = 1024;
    /// One satellite record: u32 + u32 + u16 + u8 + u32 + u8 + f32 + f32 + f32.
    pub const SV_RECORD: usize = 28;
}
