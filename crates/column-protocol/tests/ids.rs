//! Номера пакетов совпадают с отчетом `reports/packets.json` ванильного сервера.

use std::collections::BTreeSet;

use column_protocol::ids::ALL;

#[test]
fn packet_ids_match_vanilla_report() {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../reference/vanilla-data/reports/packets.json"
    );
    let Ok(text) = std::fs::read_to_string(path) else {
        eprintln!("отчет packets.json не найден, тест пропущен");
        return;
    };
    let report: serde_json::Value = serde_json::from_str(&text).unwrap();
    let mut expected = BTreeSet::new();
    for (state, directions) in report.as_object().unwrap() {
        for (direction, packets) in directions.as_object().unwrap() {
            for (name, v) in packets.as_object().unwrap() {
                let id = v["protocol_id"].as_i64().unwrap() as i32;
                expected.insert((state.clone(), direction.clone(), name.clone(), id));
            }
        }
    }
    let ours: BTreeSet<_> = ALL
        .iter()
        .map(|&(s, d, n, id)| (s.to_string(), d.to_string(), n.to_string(), id))
        .collect();
    assert_eq!(ours, expected);
}
