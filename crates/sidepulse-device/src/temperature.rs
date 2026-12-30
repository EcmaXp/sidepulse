use sidepulse_core::python_round;

pub fn decode(data_type: [u8; 4], data: &[u8]) -> Option<f64> {
    let value = match (&data_type, data) {
        (b"flt ", &[a, b, c, d]) => f64::from(f32::from_le_bytes([a, b, c, d])),
        (b"sp78", &[a, b]) => f64::from(i16::from_be_bytes([a, b])) / 256.0,
        _ => return None,
    };
    (value > 0.0 && value < 130.0).then(|| python_round(value, 1))
}
