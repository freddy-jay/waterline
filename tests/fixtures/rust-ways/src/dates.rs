use serde::Serializer;

pub fn serialize<S: Serializer>(day: &u32, s: S) -> Result<S::Ok, S::Error> {
    s.serialize_str(&format!("day {day}"))
}
