//! PCEP Protocol Layer — minimal implementation of RFC 5440 message types.
//!
//! This module handles wire-level encoding/decoding of PCEP Common Header
//! and the subset of PCEP messages we need: Open, Keepalive, PCReq, PCRep,
//! PCErr, and Close.
//!
//! All integers are network byte order (big-endian) as per RFC 5440 §6.1.

use serde::Serialize;
use std::io;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

// ---------------------------------------------------------------------------
// Common header — RFC 5440 §6.1
// ---------------------------------------------------------------------------

/// PCEP version field in the common header.
pub const PCEP_VERSION: u8 = 1;

/// Message type codes — RFC 5440 §6.2 IANA registry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum MsgType {
    Open = 1,
    Keepalive = 2,
    PcReq = 3,
    PcRep = 4,
    Notification = 5,
    Error = 6,
    Close = 7,
    PcRpt = 10,
    PcInitiate = 12,
}

impl MsgType {
    pub fn from_u8(v: u8) -> Option<Self> {
        match v {
            1 => Some(Self::Open),
            2 => Some(Self::Keepalive),
            3 => Some(Self::PcReq),
            4 => Some(Self::PcRep),
            5 => Some(Self::Notification),
            6 => Some(Self::Error),
            7 => Some(Self::Close),
            10 => Some(Self::PcRpt),
            12 => Some(Self::PcInitiate),
            _ => None,
        }
    }
}

/// Fixed-size 4-byte common header.
///
/// ```text
///  0                   1                   2                   3
///  0 1 2 3 4 5 6 7 8 9 0 1 2 3 4 5 6 7 8 9 0 1 2 3 4 5 6 7 8 9 0 1
/// +-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+
/// | Ver | Flags  | Message-Type  | Message-Length                |
/// +-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+
/// ```
#[derive(Debug, Clone, Copy)]
pub struct CommonHeader {
    pub msg_type: MsgType,
    /// Total message length including this 4-byte header.
    pub length: u16,
}

impl CommonHeader {
    pub const SIZE: usize = 4;

    pub fn new(msg_type: MsgType, body_len: usize) -> Self {
        Self {
            msg_type,
            length: (Self::SIZE + body_len) as u16,
        }
    }

    pub fn encode(self) -> [u8; Self::SIZE] {
        let mut buf = [0u8; Self::SIZE];
        // Ver=1 in bits 7-5 of byte 0, flags=0 in bits 4-0.
        buf[0] = PCEP_VERSION << 5;
        buf[1] = self.msg_type as u8;
        buf[2..4].copy_from_slice(&self.length.to_be_bytes());
        buf
    }

    pub fn decode(buf: &[u8]) -> io::Result<Self> {
        if buf.len() < Self::SIZE {
            return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "header too short"));
        }
        let ver = (buf[0] >> 5) & 0x07;
        if ver != PCEP_VERSION {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("unsupported PCEP version {ver}"),
            ));
        }
        let msg_type = MsgType::from_u8(buf[1]).ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                format!("unknown message type {}", buf[1]),
            )
        })?;
        let length = u16::from_be_bytes([buf[2], buf[3]]);
        Ok(Self { msg_type, length })
    }
}

// ---------------------------------------------------------------------------
// Object headers — RFC 5440 §6.3
// ---------------------------------------------------------------------------

/// Object class numbers used in the PCEP common object header.
pub mod obj_class {
    pub const OPEN: u8 = 1;
    pub const RP: u8 = 2; // Request Parameters
    pub const ENDPOINTS: u8 = 4;
    pub const BANDWIDTH: u8 = 5;
    pub const ERO: u8 = 7;
    pub const ERROR: u8 = 12;
}

/// 4-byte PCEP object header.
///
/// ```text
///  0                   1                   2                   3
///  0 1 2 3 4 5 6 7 8 9 0 1 2 3 4 5 6 7 8 9 0 1 2 3 4 5 6 7 8 9 0 1
/// +-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+
/// | Object-Class  | OT | P |I|   Reserved        | Object Length  |
/// +-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+
/// ```
#[derive(Debug, Clone)]
pub struct ObjectHeader {
    pub class: u8,
    /// Object-Type (high 4 bits) + flags (low 4 bits, we keep it simple).
    pub ot: u8,
    /// 0 means "process" (don't ignore), 1 means "ignore".
    pub p_flag: bool,
    pub i_flag: bool,
    pub length: u16,
}

impl ObjectHeader {
    pub const SIZE: usize = 4;

    pub fn new(class: u8, ot: u8, body_len: usize) -> Self {
        Self {
            class,
            ot,
            p_flag: false,
            i_flag: false,
            length: (Self::SIZE + body_len) as u16,
        }
    }

    pub fn encode(&self) -> [u8; Self::SIZE] {
        let mut buf = [0u8; Self::SIZE];
        // byte 0: Object-Class
        buf[0] = self.class;
        // byte 1: OT(4 bits high) | P(1) | I(1) | Reserved(2 bits low)
        buf[1] = (self.ot << 4) | ((self.p_flag as u8) << 3) | ((self.i_flag as u8) << 2);
        // bytes 2-3: Object-Length (big-endian u16)
        buf[2..4].copy_from_slice(&self.length.to_be_bytes());
        buf
    }

    pub fn decode(buf: &[u8]) -> io::Result<Self> {
        if buf.len() < Self::SIZE {
            return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "obj header too short"));
        }
        let class = buf[0];
        let ot = buf[1] >> 4;
        let p_flag = (buf[1] >> 3) & 1 == 1;
        let i_flag = (buf[1] >> 2) & 1 == 1;
        let length = u16::from_be_bytes([buf[2], buf[3]]);
        Ok(Self { class, ot, p_flag, i_flag, length })
    }
}

// ===========================================================================
// OPEN object — RFC 5440 §7.2
// ===========================================================================

/// Body of the OPEN object (after the 4-byte object header).
///
/// ```text
///  0                   1                   2                   3
///  0 1 2 3 4 5 6 7 8 9 0 1 2 3 4 5 6 7 8 9 0 1 2 3 4 5 6 7 8 9 0 1
/// +-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+
/// |  Version  |   Flags       | Keepalive      | DeadTimer       |
/// +-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+
/// |                         Session-ID                           |
/// +-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+
/// ```
#[derive(Debug, Clone)]
pub struct OpenObject {
    pub keepalive: u8,
    pub dead_timer: u8,
    pub session_id: u32,
}

impl OpenObject {
    pub const BODY_SIZE: usize = 8;

    pub fn new(keepalive: u8, dead_timer: u8, session_id: u32) -> Self {
        Self { keepalive, dead_timer, session_id }
    }

    pub fn encode_body(&self) -> [u8; Self::BODY_SIZE] {
        let mut buf = [0u8; Self::BODY_SIZE];
        buf[0] = PCEP_VERSION; // version in high nibble
        buf[2] = self.keepalive;
        buf[3] = self.dead_timer;
        buf[4..8].copy_from_slice(&self.session_id.to_be_bytes());
        buf
    }

    pub fn decode_body(buf: &[u8]) -> io::Result<Self> {
        if buf.len() < Self::BODY_SIZE {
            return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "open body too short"));
        }
        let keepalive = buf[2];
        let dead_timer = buf[3];
        let session_id = u32::from_be_bytes([buf[4], buf[5], buf[6], buf[7]]);
        Ok(Self { keepalive, dead_timer, session_id })
    }

    /// Full encoding: object header + body.
    pub fn encode(&self) -> Vec<u8> {
        let hdr = ObjectHeader::new(obj_class::OPEN, 1 /* OT=1 */, Self::BODY_SIZE);
        let mut out = Vec::with_capacity(ObjectHeader::SIZE + Self::BODY_SIZE);
        out.extend_from_slice(&hdr.encode());
        out.extend_from_slice(&self.encode_body());
        out
    }
}

// ===========================================================================
// ENDPOINTS object — RFC 5440 §7.4  (IPv4, OT=1)
// ===========================================================================

/// IPv4 source/destination endpoints.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
pub struct Ipv4Addr(u32);

impl Ipv4Addr {
    pub fn new(a: u8, b: u8, c: u8, d: u8) -> Self {
        Self(u32::from_be_bytes([a, b, c, d]))
    }

    pub fn from_u32(v: u32) -> Self {
        Self(v)
    }

    pub fn as_u32(&self) -> u32 {
        self.0
    }
}

impl std::fmt::Display for Ipv4Addr {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let b = self.0.to_be_bytes();
        write!(f, "{}.{}.{}.{}", b[0], b[1], b[2], b[3])
    }
}

impl std::str::FromStr for Ipv4Addr {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let parts: Vec<&str> = s.split('.').collect();
        if parts.len() != 4 {
            return Err(format!("invalid IPv4 address '{s}'"));
        }
        let mut bytes = [0u8; 4];
        for (i, p) in parts.iter().enumerate() {
            bytes[i] = p.parse().map_err(|e| format!("invalid octet '{p}': {e}"))?;
        }
        Ok(Self::new(bytes[0], bytes[1], bytes[2], bytes[3]))
    }
}

#[derive(Debug, Clone, Copy)]
pub struct EndpointsObject {
    pub src: Ipv4Addr,
    pub dst: Ipv4Addr,
}

impl EndpointsObject {
    pub const BODY_SIZE: usize = 8;

    pub fn encode(&self) -> Vec<u8> {
        let hdr = ObjectHeader::new(obj_class::ENDPOINTS, 1 /* OT=1 IPv4 */, Self::BODY_SIZE);
        let mut out = Vec::with_capacity(ObjectHeader::SIZE + Self::BODY_SIZE);
        out.extend_from_slice(&hdr.encode());
        out.extend_from_slice(&self.src.as_u32().to_be_bytes());
        out.extend_from_slice(&self.dst.as_u32().to_be_bytes());
        out
    }

    pub fn decode_body(buf: &[u8]) -> io::Result<Self> {
        if buf.len() < Self::BODY_SIZE {
            return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "endpoints body too short"));
        }
        let src = Ipv4Addr::from_u32(u32::from_be_bytes([buf[0], buf[1], buf[2], buf[3]]));
        let dst = Ipv4Addr::from_u32(u32::from_be_bytes([buf[4], buf[5], buf[6], buf[7]]));
        Ok(Self { src, dst })
    }
}

// ===========================================================================
// RP (Request Parameters) object — RFC 5440 §7.3
// ===========================================================================

/// Minimal RP object: just the request-ID.  Body is 8 bytes.
///
/// ```text
///  0                   1                   2                   3
///  0 1 2 3 4 5 6 7 8 9 0 1 2 3 4 5 6 7 8 9 0 1 2 3 4 5 6 7 8 9 0 1
/// +-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+
/// |  Flags    |O|B|R| Pri  |  Reserved                          |
/// +-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+
/// |                         Request-ID                           |
/// +-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+
/// ```
#[derive(Debug, Clone, Copy)]
pub struct RpObject {
    pub request_id: u32,
    pub priority: u8,
}

impl RpObject {
    pub const BODY_SIZE: usize = 8;

    pub fn new(request_id: u32) -> Self {
        Self { request_id, priority: 7 }
    }

    pub fn encode(&self) -> Vec<u8> {
        let hdr = ObjectHeader::new(obj_class::RP, 1 /* OT=1 */, Self::BODY_SIZE);
        let mut out = Vec::with_capacity(ObjectHeader::SIZE + Self::BODY_SIZE);
        out.extend_from_slice(&hdr.encode());
        // 4 bytes flags+priority, then 4 bytes request-ID
        out.push(self.priority & 0x0F);
        out.push(0);
        out.push(0);
        out.push(0);
        out.extend_from_slice(&self.request_id.to_be_bytes());
        out
    }

    pub fn decode_body(buf: &[u8]) -> io::Result<Self> {
        if buf.len() < Self::BODY_SIZE {
            return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "rp body too short"));
        }
        let priority = buf[0] & 0x0F;
        let request_id = u32::from_be_bytes([buf[4], buf[5], buf[6], buf[7]]);
        Ok(Self { request_id, priority })
    }
}

// ===========================================================================
// BANDWIDTH object — RFC 5440 §7.7
// ===========================================================================

/// 4-byte bandwidth field (IEEE 754 float, big-endian).
#[derive(Debug, Clone, Copy)]
pub struct BandwidthObject {
    pub bandwidth: f32,
}

impl BandwidthObject {
    pub const BODY_SIZE: usize = 4;

    pub fn encode(&self) -> Vec<u8> {
        let hdr = ObjectHeader::new(obj_class::BANDWIDTH, 1, Self::BODY_SIZE);
        let mut out = Vec::with_capacity(ObjectHeader::SIZE + Self::BODY_SIZE);
        out.extend_from_slice(&hdr.encode());
        out.extend_from_slice(&self.bandwidth.to_be_bytes());
        out
    }

    pub fn decode_body(buf: &[u8]) -> io::Result<Self> {
        if buf.len() < Self::BODY_SIZE {
            return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "bw body too short"));
        }
        let bandwidth = f32::from_be_bytes([buf[0], buf[1], buf[2], buf[3]]);
        Ok(Self { bandwidth })
    }
}

// ===========================================================================
// ERO (Explicit Route Object) — RFC 5440 §7.9
// ===========================================================================

/// A single ERO subobject: an IPv4 address hop.
#[derive(Debug, Clone, Copy, Serialize)]
pub struct EroHop {
    pub addr: Ipv4Addr,
    pub loose: bool,
}

/// ERO object containing a list of IPv4 hops.
#[derive(Debug, Clone, Serialize)]
pub struct EroObject {
    pub hops: Vec<EroHop>,
}

impl EroObject {
    pub fn encode(&self) -> Vec<u8> {
        let body_len = self.hops.len() * 8; // each hop: 8 bytes (1 type + 1 len + 4 addr + 1 prefix + 1 reserved... actually let's use 8)
        let hdr = ObjectHeader::new(obj_class::ERO, 1, body_len);
        let mut out = Vec::with_capacity(ObjectHeader::SIZE + body_len);
        out.extend_from_slice(&hdr.encode());
        for hop in &self.hops {
            // Subobject type = 1 (IPv4), length = 8
            out.push(1u8); // type
            out.push(8u8); // length of this subobject including type+length
            // 1 byte: L bit + prefix length
            let l_bit: u8 = if hop.loose { 0x80 } else { 0x00 };
            out.push(l_bit); // L flag in high bit, reserved in rest
            out.push(32); // prefix length = 32 for a /32 IPv4 address
            out.extend_from_slice(&hop.addr.as_u32().to_be_bytes());
            // pad to 8 bytes: 1+1+1+1+4 = 8 bytes, already correct
        }
        out
    }

    pub fn decode_body(buf: &[u8]) -> io::Result<Self> {
        let mut hops = Vec::new();
        let mut i = 0;
        while i + 2 <= buf.len() {
            let stype = buf[i];
            let slen = buf[i + 1] as usize;
            if slen < 8 || i + slen > buf.len() {
                break;
            }
            if stype == 1 {
                // IPv4 subobject
                let l_bit = (buf[i + 2] & 0x80) != 0;
                let addr_bytes = [buf[i + 4], buf[i + 5], buf[i + 6], buf[i + 7]];
                let addr = Ipv4Addr::from_u32(u32::from_be_bytes(addr_bytes));
                hops.push(EroHop { addr, loose: l_bit });
            }
            i += slen;
        }
        Ok(Self { hops })
    }
}

// ===========================================================================
// ERROR object — RFC 5440 §7.15
// ===========================================================================

#[derive(Debug, Clone, Copy)]
pub struct PcepErrorObject {
    pub error_type: u8,
    pub error_value: u8,
}

impl PcepErrorObject {
    pub const BODY_SIZE: usize = 4;

    pub fn encode(&self) -> Vec<u8> {
        let hdr = ObjectHeader::new(obj_class::ERROR, 1, Self::BODY_SIZE);
        let mut out = Vec::with_capacity(ObjectHeader::SIZE + Self::BODY_SIZE);
        out.extend_from_slice(&hdr.encode());
        // 2 bytes: Error-Type (high 4 bits) + reserved; then Error-Value
        // Simplified: byte 0 = error-type, byte 1 = reserved, byte 2 = error-value, byte 3 = reserved
        out.push(self.error_type);
        out.push(0);
        out.push(self.error_value);
        out.push(0);
        out
    }

    pub fn decode_body(buf: &[u8]) -> io::Result<Self> {
        if buf.len() < Self::BODY_SIZE {
            return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "error body too short"));
        }
        Ok(Self {
            error_type: buf[0],
            error_value: buf[2],
        })
    }
}

// ===========================================================================
// High-level PCEP message types
// ===========================================================================

/// A decoded PCEP message — the union of all message types we support.
#[derive(Debug, Clone)]
pub enum PcepMessage {
    /// Open message: carries one OPEN object.
    Open {
        open: OpenObject,
    },
    /// Keepalive message: empty body.
    Keepalive,
    /// Path Computation Request: RP + Endpoints + optional Bandwidth.
    PcReq {
        request_id: u32,
        priority: u8,
        src: Ipv4Addr,
        dst: Ipv4Addr,
        bandwidth: Option<f32>,
    },
    /// Path Computation Reply: RP + ERO (or NO-PATH).
    PcRep {
        request_id: u32,
        ero: Option<EroObject>,
    },
    /// Error message.
    Error {
        error: PcepErrorObject,
    },
    /// Close message.
    Close,
}

impl PcepMessage {
    // -- Encoding ----------------------------------------------------------

    pub fn encode(&self) -> Vec<u8> {
        match self {
            PcepMessage::Open { open } => {
                let body = open.encode();
                let hdr = CommonHeader::new(MsgType::Open, body.len());
                let mut out = Vec::with_capacity(CommonHeader::SIZE + body.len());
                out.extend_from_slice(&hdr.encode());
                out.extend_from_slice(&body);
                out
            }
            PcepMessage::Keepalive => {
                let hdr = CommonHeader::new(MsgType::Keepalive, 0);
                hdr.encode().to_vec()
            }
            PcepMessage::PcReq {
                request_id,
                priority,
                src,
                dst,
                bandwidth,
            } => {
                let rp = RpObject { request_id: *request_id, priority: *priority };
                let ep = EndpointsObject { src: *src, dst: *dst };
                let mut body = Vec::new();
                body.extend_from_slice(&rp.encode());
                body.extend_from_slice(&ep.encode());
                if let Some(bw) = bandwidth {
                    let bw_obj = BandwidthObject { bandwidth: *bw };
                    body.extend_from_slice(&bw_obj.encode());
                }
                let hdr = CommonHeader::new(MsgType::PcReq, body.len());
                let mut out = Vec::with_capacity(CommonHeader::SIZE + body.len());
                out.extend_from_slice(&hdr.encode());
                out.extend_from_slice(&body);
                out
            }
            PcepMessage::PcRep { request_id, ero } => {
                let rp = RpObject::new(*request_id);
                let mut body = Vec::new();
                body.extend_from_slice(&rp.encode());
                if let Some(ero) = ero {
                    body.extend_from_slice(&ero.encode());
                }
                let hdr = CommonHeader::new(MsgType::PcRep, body.len());
                let mut out = Vec::with_capacity(CommonHeader::SIZE + body.len());
                out.extend_from_slice(&hdr.encode());
                out.extend_from_slice(&body);
                out
            }
            PcepMessage::Error { error } => {
                let body = error.encode();
                let hdr = CommonHeader::new(MsgType::Error, body.len());
                let mut out = Vec::with_capacity(CommonHeader::SIZE + body.len());
                out.extend_from_slice(&hdr.encode());
                out.extend_from_slice(&body);
                out
            }
            PcepMessage::Close => {
                let hdr = CommonHeader::new(MsgType::Close, 0);
                hdr.encode().to_vec()
            }
        }
    }

    // -- Decoding ---------------------------------------------------------

    pub fn decode(bytes: &[u8]) -> io::Result<Self> {
        if bytes.len() < CommonHeader::SIZE {
            return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "msg too short"));
        }
        let hdr = CommonHeader::decode(bytes)?;
        let body = &bytes[CommonHeader::SIZE..hdr.length as usize];
        match hdr.msg_type {
            MsgType::Open => {
                // Expect one OPEN object.
                if body.len() < ObjectHeader::SIZE {
                    return Err(io::Error::new(io::ErrorKind::InvalidData, "open: no object"));
                }
                let _obj_hdr = ObjectHeader::decode(body)?;
                let obj_body = &body[ObjectHeader::SIZE..ObjectHeader::SIZE + OpenObject::BODY_SIZE];
                let open = OpenObject::decode_body(obj_body)?;
                Ok(Self::Open { open })
            }
            MsgType::Keepalive => Ok(Self::Keepalive),
            MsgType::PcReq => Self::decode_pcreq(body),
            MsgType::PcRep => Self::decode_pcrep(body),
            MsgType::Error => {
                if body.len() < ObjectHeader::SIZE + PcepErrorObject::BODY_SIZE {
                    return Err(io::Error::new(io::ErrorKind::InvalidData, "error: too short"));
                }
                let _obj_hdr = ObjectHeader::decode(body)?;
                let err = PcepErrorObject::decode_body(&body[ObjectHeader::SIZE..])?;
                Ok(Self::Error { error: err })
            }
            MsgType::Close => Ok(Self::Close),
            _ => Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("unsupported message type {:?}", hdr.msg_type),
            )),
        }
    }

    fn decode_pcreq(body: &[u8]) -> io::Result<Self> {
        let mut request_id = 0u32;
        let mut priority = 7u8;
        let mut src = Ipv4Addr::new(0, 0, 0, 0);
        let mut dst = Ipv4Addr::new(0, 0, 0, 0);
        let mut bandwidth = None;

        let mut i = 0;
        while i + ObjectHeader::SIZE <= body.len() {
            let obj_hdr = ObjectHeader::decode(&body[i..])?;
            let obj_len = obj_hdr.length as usize;
            if i + obj_len > body.len() {
                break;
            }
            let obj_body = &body[i + ObjectHeader::SIZE..i + obj_len];
            match obj_hdr.class {
                obj_class::RP => {
                    let rp = RpObject::decode_body(obj_body)?;
                    request_id = rp.request_id;
                    priority = rp.priority;
                }
                obj_class::ENDPOINTS => {
                    let ep = EndpointsObject::decode_body(obj_body)?;
                    src = ep.src;
                    dst = ep.dst;
                }
                obj_class::BANDWIDTH => {
                    let bw = BandwidthObject::decode_body(obj_body)?;
                    bandwidth = Some(bw.bandwidth);
                }
                _ => {}
            }
            i += obj_len;
        }
        Ok(Self::PcReq {
            request_id,
            priority,
            src,
            dst,
            bandwidth,
        })
    }

    fn decode_pcrep(body: &[u8]) -> io::Result<Self> {
        let mut request_id = 0u32;
        let mut ero = None;

        let mut i = 0;
        while i + ObjectHeader::SIZE <= body.len() {
            let obj_hdr = ObjectHeader::decode(&body[i..])?;
            let obj_len = obj_hdr.length as usize;
            if i + obj_len > body.len() {
                break;
            }
            let obj_body = &body[i + ObjectHeader::SIZE..i + obj_len];
            match obj_hdr.class {
                obj_class::RP => {
                    let rp = RpObject::decode_body(obj_body)?;
                    request_id = rp.request_id;
                }
                obj_class::ERO => {
                    ero = Some(EroObject::decode_body(obj_body)?);
                }
                _ => {}
            }
            i += obj_len;
        }
        Ok(Self::PcRep { request_id, ero })
    }
}

// ---------------------------------------------------------------------------
// Async read/write helpers for tokio TcpStream
// ---------------------------------------------------------------------------

/// Read one complete PCEP message from an async stream.
pub async fn read_message<S: AsyncReadExt + Unpin>(stream: &mut S) -> io::Result<PcepMessage> {
    // Read the 4-byte common header.
    let mut hdr_buf = [0u8; CommonHeader::SIZE];
    stream.read_exact(&mut hdr_buf).await?;
    let hdr = CommonHeader::decode(&hdr_buf)?;
    let body_len = (hdr.length as usize).saturating_sub(CommonHeader::SIZE);
    let mut body_buf = vec![0u8; body_len];
    if body_len > 0 {
        stream.read_exact(&mut body_buf).await?;
    }
    let mut full = Vec::with_capacity(CommonHeader::SIZE + body_len);
    full.extend_from_slice(&hdr_buf);
    full.extend_from_slice(&body_buf);
    PcepMessage::decode(&full)
}

/// Write one PCEP message to an async stream.
pub async fn write_message<S: AsyncWriteExt + Unpin>(
    stream: &mut S,
    msg: &PcepMessage,
) -> io::Result<()> {
    let bytes = msg.encode();
    stream.write_all(&bytes).await?;
    stream.flush().await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_open_roundtrip() {
        let open = OpenObject::new(30, 120, 0xABCDEF);
        let msg = PcepMessage::Open { open: open.clone() };
        let bytes = msg.encode();
        let decoded = PcepMessage::decode(&bytes).unwrap();
        match decoded {
            PcepMessage::Open { open: d } => {
                assert_eq!(d.keepalive, 30);
                assert_eq!(d.dead_timer, 120);
                assert_eq!(d.session_id, 0xABCDEF);
            }
            _ => panic!("expected Open"),
        }
    }

    #[test]
    fn test_pcreq_roundtrip() {
        let msg = PcepMessage::PcReq {
            request_id: 42,
            priority: 7,
            src: Ipv4Addr::new(10, 0, 0, 1),
            dst: Ipv4Addr::new(10, 0, 0, 9),
            bandwidth: Some(1000.0),
        };
        let bytes = msg.encode();
        let decoded = PcepMessage::decode(&bytes).unwrap();
        match decoded {
            PcepMessage::PcReq { request_id, src, dst, bandwidth, .. } => {
                assert_eq!(request_id, 42);
                assert_eq!(src, Ipv4Addr::new(10, 0, 0, 1));
                assert_eq!(dst, Ipv4Addr::new(10, 0, 0, 9));
                assert_eq!(bandwidth, Some(1000.0));
            }
            _ => panic!("expected PcReq"),
        }
    }

    #[test]
    fn test_pcrep_roundtrip() {
        let ero = EroObject {
            hops: vec![
                EroHop { addr: Ipv4Addr::new(10, 0, 0, 1), loose: false },
                EroHop { addr: Ipv4Addr::new(10, 0, 1, 1), loose: true },
                EroHop { addr: Ipv4Addr::new(10, 0, 0, 9), loose: false },
            ],
        };
        let msg = PcepMessage::PcRep { request_id: 7, ero: Some(ero) };
        let bytes = msg.encode();
        let decoded = PcepMessage::decode(&bytes).unwrap();
        match decoded {
            PcepMessage::PcRep { request_id, ero } => {
                assert_eq!(request_id, 7);
                assert_eq!(ero.unwrap().hops.len(), 3);
            }
            _ => panic!("expected PcRep"),
        }
    }

    #[test]
    fn test_keepalive() {
        let bytes = PcepMessage::Keepalive.encode();
        assert_eq!(bytes.len(), 4); // just the common header
        let decoded = PcepMessage::decode(&bytes).unwrap();
        assert!(matches!(decoded, PcepMessage::Keepalive));
    }
}
