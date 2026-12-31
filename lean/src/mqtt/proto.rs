//! The few MQTT 3.1.1 packets Home Assistant needs, read and written by hand (no MQTT crate):
//! CONNECT with a last will, CONNACK, PUBLISH (QoS 0 both ways, QoS 1 acknowledged when a broker
//! sends one), SUBSCRIBE / SUBACK, UNSUBSCRIBE, PINGREQ / PINGRESP and DISCONNECT.

/// The largest packet this client reads; a broker sending more is cut off.
pub const MAX_PACKET: usize = 256 * 1024;

#[derive(Debug, Clone, PartialEq)]
pub enum Packet {
    ConnAck { code: u8 },
    Publish { topic: String, payload: Vec<u8>, qos: u8, id: Option<u16>, retain: bool },
    PubAck { id: u16 },
    SubAck { id: u16, codes: Vec<u8> },
    PingResp,
    Other(u8),
}

pub struct Will<'a> {
    pub topic: &'a str,
    pub payload: &'a [u8],
    pub retain: bool,
}

fn put_len(out: &mut Vec<u8>, mut n: usize) {
    loop {
        let mut b = (n % 128) as u8;
        n /= 128;
        if n > 0 {
            b |= 0x80;
        }
        out.push(b);
        if n == 0 {
            break;
        }
    }
}

fn put_str(out: &mut Vec<u8>, s: &[u8]) {
    out.extend_from_slice(&(s.len().min(u16::MAX as usize) as u16).to_be_bytes());
    out.extend_from_slice(&s[..s.len().min(u16::MAX as usize)]);
}

fn packet(first: u8, body: Vec<u8>) -> Vec<u8> {
    let mut out = vec![first];
    put_len(&mut out, body.len());
    out.extend(body);
    out
}

pub fn connect(client_id: &str, user: Option<&str>, password: Option<&str>, keep_alive_s: u16, will: Option<&Will>) -> Vec<u8> {
    let mut b = Vec::new();
    put_str(&mut b, b"MQTT");
    b.push(4); // 3.1.1
    let mut flags = 0x02; // clean session
    if let Some(w) = will {
        flags |= 0x04;
        if w.retain {
            flags |= 0x20;
        }
    }
    if user.is_some() {
        flags |= 0x80;
        if password.is_some() {
            flags |= 0x40;
        }
    }
    b.push(flags);
    b.extend_from_slice(&keep_alive_s.to_be_bytes());
    put_str(&mut b, client_id.as_bytes());
    if let Some(w) = will {
        put_str(&mut b, w.topic.as_bytes());
        put_str(&mut b, w.payload);
    }
    if let Some(u) = user {
        put_str(&mut b, u.as_bytes());
        if let Some(p) = password {
            put_str(&mut b, p.as_bytes());
        }
    }
    packet(0x10, b)
}

/// A QoS 0 PUBLISH.
pub fn publish(topic: &str, payload: &[u8], retain: bool) -> Vec<u8> {
    let mut b = Vec::new();
    put_str(&mut b, topic.as_bytes());
    b.extend_from_slice(payload);
    packet(0x30 | u8::from(retain), b)
}

pub fn puback(id: u16) -> Vec<u8> {
    packet(0x40, id.to_be_bytes().to_vec())
}

/// SUBSCRIBE to each filter at QoS 0.
pub fn subscribe(id: u16, filters: &[&str]) -> Vec<u8> {
    let mut b = id.to_be_bytes().to_vec();
    for f in filters {
        put_str(&mut b, f.as_bytes());
        b.push(0);
    }
    packet(0x82, b)
}

pub fn unsubscribe(id: u16, filters: &[&str]) -> Vec<u8> {
    let mut b = id.to_be_bytes().to_vec();
    for f in filters {
        put_str(&mut b, f.as_bytes());
    }
    packet(0xA2, b)
}

pub fn pingreq() -> Vec<u8> {
    vec![0xC0, 0]
}

pub fn disconnect() -> Vec<u8> {
    vec![0xE0, 0]
}

/// One packet from the front of `buf`: Ok(Some((packet, bytes used))), Ok(None) while it is
/// incomplete, Err for one that is malformed or larger than MAX_PACKET.
pub fn read(buf: &[u8]) -> Result<Option<(Packet, usize)>, String> {
    if buf.is_empty() {
        return Ok(None);
    }
    let first = buf[0];
    let (mut len, mut mult, mut i) = (0usize, 1usize, 1usize);
    loop {
        let Some(&b) = buf.get(i) else { return Ok(None) };
        len += (b & 0x7F) as usize * mult;
        i += 1;
        if b & 0x80 == 0 {
            break;
        }
        mult *= 128;
        if i > 4 {
            return Err("a packet length the broker sent is malformed".into());
        }
    }
    if len > MAX_PACKET {
        return Err(format!("the broker sent a packet of {len} bytes, more than this client reads"));
    }
    let Some(body) = buf.get(i..i + len) else { return Ok(None) };
    let id_at = |k: usize| body.get(k..k + 2).map(|x| u16::from_be_bytes([x[0], x[1]])).ok_or_else(|| "a packet the broker sent is too short".to_string());
    let p = match first >> 4 {
        2 => Packet::ConnAck { code: *body.get(1).ok_or("a CONNACK without its code")? },
        3 => {
            let qos = (first >> 1) & 3;
            let tl = id_at(0)? as usize;
            let topic = body.get(2..2 + tl).ok_or("a PUBLISH shorter than its topic")?;
            let topic = String::from_utf8(topic.to_vec()).map_err(|_| "a PUBLISH topic that is not UTF-8")?;
            let mut at = 2 + tl;
            let id = if qos > 0 {
                let id = id_at(at)?;
                at += 2;
                Some(id)
            } else {
                None
            };
            Packet::Publish { topic, payload: body[at..].to_vec(), qos, id, retain: first & 1 == 1 }
        }
        4 => Packet::PubAck { id: id_at(0)? },
        9 => Packet::SubAck { id: id_at(0)?, codes: body.get(2..).unwrap_or(&[]).to_vec() },
        13 => Packet::PingResp,
        t => Packet::Other(t),
    };
    Ok(Some((p, i + len)))
}

/// What a CONNACK's refusal code means.
pub fn refusal(code: u8) -> &'static str {
    match code {
        1 => "the broker does not speak MQTT 3.1.1",
        2 => "the broker refused the client id",
        3 => "the broker is unavailable",
        4 => "the broker refused the user name or password",
        5 => "the broker refused: not authorized",
        _ => "the broker refused the connection",
    }
}

/// Whether `topic` matches a subscription `filter` (`+` one level, `#` the rest).
pub fn matches(filter: &str, topic: &str) -> bool {
    let mut f = filter.split('/');
    let mut t = topic.split('/');
    loop {
        match (f.next(), t.next()) {
            (Some("#"), _) => return true,
            (Some("+"), Some(_)) => {}
            (Some(a), Some(b)) if a == b => {}
            (None, None) => return true,
            _ => return false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lengths_round_trip_at_every_size() {
        for n in [0usize, 1, 127, 128, 16_383, 16_384, 200_000] {
            let p = publish("a/b", &vec![7u8; n], true);
            let (got, used) = read(&p).unwrap().unwrap();
            assert_eq!(used, p.len());
            assert_eq!(got, Packet::Publish { topic: "a/b".into(), payload: vec![7u8; n], qos: 0, id: None, retain: true });
            assert_eq!(read(&p[..p.len() - 1]).unwrap(), None, "incomplete");
        }
    }

    #[test]
    fn connect_carries_the_will_and_sign_in() {
        let c = connect("sm-1", Some("ha"), Some("pw"), 60, Some(&Will { topic: "x/status", payload: b"offline", retain: true }));
        assert_eq!(c[0], 0x10);
        let body = &c[2..];
        assert_eq!(&body[..7], b"\x00\x04MQTT\x04");
        assert_eq!(body[7], 0x02 | 0x04 | 0x20 | 0x80 | 0x40);
        assert_eq!(&body[8..10], &60u16.to_be_bytes());
        let rest = &body[10..];
        assert_eq!(rest, [&b"\x00\x04sm-1"[..], b"\x00\x08x/status", b"\x00\x07offline", b"\x00\x02ha", b"\x00\x02pw"].concat().as_slice());
        let anon = connect("sm-1", None, None, 30, None);
        assert_eq!(anon[2 + 7], 0x02);
    }

    #[test]
    fn broker_packets_are_read() {
        assert_eq!(read(&[0x20, 2, 0, 5]).unwrap().unwrap(), (Packet::ConnAck { code: 5 }, 4));
        assert_eq!(read(&[0x90, 3, 0, 9, 0]).unwrap().unwrap(), (Packet::SubAck { id: 9, codes: vec![0] }, 5));
        assert_eq!(read(&[0xD0, 0]).unwrap().unwrap(), (Packet::PingResp, 2));
        let q1 = [0x32, 8, 0, 3, b'a', b'/', b'b', 0, 42, b'X'];
        assert_eq!(read(&q1).unwrap().unwrap().0, Packet::Publish { topic: "a/b".into(), payload: b"X".to_vec(), qos: 1, id: Some(42), retain: false });
        assert!(read(&[0x30, 0xFF, 0xFF, 0xFF, 0xFF, 0x7F]).is_err(), "a length over four bytes");
        assert!(read(&[0x30, 0x80, 0x80, 0x80, 0x01]).is_err(), "more than MAX_PACKET");
    }

    #[test]
    fn filters_match_as_mqtt_does() {
        assert!(matches("sm/+/+/set", "sm/server/pause/set"));
        assert!(!matches("sm/+/+/set", "sm/server/pause/state"));
        assert!(!matches("sm/+/+/set", "sm/server/set"));
        assert!(matches("homeassistant/status", "homeassistant/status"));
        assert!(matches("a/#", "a/b/c"));
    }
}
